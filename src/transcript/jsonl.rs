//! Append-only JSONL. An unterminated line is never committed.
use super::*;
mod prefix;
use serde_json::Value;
use std::cell::OnceCell;

// Shared only for the lifetime of a physical line. Neither projection may
// mutate the decoded tree or inherit the other's replay decisions.
pub(super) struct Line<'a> {
    raw: &'a [u8],
    pub oversized: bool,
    value: OnceCell<Result<Value, Diagnostic>>,
    #[cfg(feature = "transcript-codex")]
    pub expected: Option<&'a String>,
    #[cfg(feature = "transcript-codex")]
    pub envelope: OnceCell<Result<codex::Record<'a>, Diagnostic>>,
}
impl<'a> Line<'a> {
    pub fn new(raw: &'a [u8], _expected: Option<&'a String>) -> Self {
        Self {
            raw,
            oversized: false,
            value: OnceCell::new(),
            #[cfg(feature = "transcript-codex")]
            expected: _expected,
            #[cfg(feature = "transcript-codex")]
            envelope: OnceCell::new(),
        }
    }
    pub fn physical(raw: &'a [u8], oversized: bool, source: &'a Source) -> Self {
        Self {
            oversized,
            ..Self::new(raw, source.expected.as_ref())
        }
    }
    pub fn annotate(&self, event: &mut Event) {
        if event.kind == Kind::Diagnostic(Diagnostic::Oversized) {
            prefix::annotate(event, self.raw)
        }
    }
    pub fn raw(&self) -> &'a [u8] {
        self.raw
    }
    pub fn value(&self, bytes: &[u8]) -> Result<&Value, Diagnostic> {
        self.value
            .get_or_init(|| {
                if dense(bytes) {
                    return Err(Diagnostic::Oversized);
                }
                crate::checked_json::parse(bytes).ok_or(Diagnostic::Malformed)
            })
            .as_ref()
            .map_err(|d| *d)
    }
}

use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct State {
    offset: u64,
    stamp: Option<(u64, std::time::SystemTime)>,
    skipping: Option<u64>,
    anchor: [u8; 32],
}

// Hash disjoint ranges. Short prefixes are covered once, even where
// the head and tail windows would overlap. Never hash unconsumed bytes.
pub(super) fn anchor(file: &mut fs::File, end: u64, full: bool) -> Result<[u8; 32], Error> {
    const WINDOW: u64 = 4096;
    let mut hash = Sha256::new();
    let mut buf = [0; WINDOW as usize];
    let head = if full { end } else { end.min(WINDOW) };
    for (start, stop) in [(0, head), (head.max(end.saturating_sub(WINDOW)), end)] {
        if start == stop {
            continue;
        }
        file.seek(SeekFrom::Start(start)).map_err(|_| Error::Io)?;
        let mut left = stop - start;
        while left > 0 {
            let n = left.min(WINDOW) as usize;
            file.read_exact(&mut buf[..n]).map_err(|_| Error::Reset)?;
            hash.update(&buf[..n]);
            left -= n as u64;
        }
    }
    Ok(hash.finalize().into())
}

// 0.5.0 hashed both 512-byte windows including their overlap. Its
// serialized cursor has no algorithm tag. Only upgrade an unchanged
// observation or one whose legacy windows cover every committed byte.
// Never carry the weaker digest into a newly returned bookmark.
pub(super) fn verify_anchor(
    file: &mut fs::File,
    end: u64,
    full: bool,
    saved: [u8; 32],
    unchanged: bool,
) -> Result<[u8; 32], Error> {
    let current = anchor(file, end, full)?;
    if current == saved {
        return Ok(current);
    }
    if full || (!unchanged && end > 1024) {
        return Err(Error::Reset);
    }
    let mut legacy = Sha256::new();
    let mut buf = [0; 512];
    let n = end.min(512) as usize;
    for start in [0, end.saturating_sub(512)] {
        file.seek(SeekFrom::Start(start)).map_err(|_| Error::Io)?;
        file.read_exact(&mut buf[..n]).map_err(|_| Error::Reset)?;
        legacy.update(&buf[..n]);
    }
    if <[u8; 32]>::from(legacy.finalize()) != saved {
        return Err(Error::Reset);
    }
    Ok(current)
}

pub(super) fn open(source: &Source) -> Result<(fs::File, fs::Metadata), Error> {
    let mut options = fs::OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options
        .read(true)
        .open(&source.path)
        .map_err(|_| Error::Io)?;
    let meta = file.metadata().map_err(|_| Error::Io)?;
    Ok((file, meta))
}

pub(super) struct Progress {
    pub offset: u64,
    pub skipping: Option<u64>,
    pub bytes_read: u64,
    pub pending: bool,
    pub more: bool,
}

// The only reread is the bounded prefix of an oversized record whose
// beginning fell in another page. Never store payload fragments in cursors.
pub(super) fn read_prefix(
    file: &mut fs::File,
    position: u64,
    size: u64,
    data: &mut Vec<u8>,
) -> Result<(), Error> {
    data.resize(size.min(prefix::BUDGET as u64) as usize, 0);
    file.seek(SeekFrom::Start(position))
        .map_err(|_| Error::Io)?;
    file.read_exact(data).map_err(|_| Error::Reset)
}

// Only newline-terminated records are passed to emit. Oversized records
// supply their prefix for best-effort tool identity, never for projection.
pub(super) fn scan(
    file: &mut fs::File,
    meta: &fs::Metadata,
    offset: u64,
    skipping: Option<u64>,
    limits: Limits,
    mut emit: impl FnMut(u64, u64, &[u8], bool) -> Result<bool, Error>,
) -> Result<Progress, Error> {
    let mut progress = Progress {
        offset,
        skipping,
        bytes_read: 0,
        pending: false,
        more: false,
    };
    file.seek(SeekFrom::Start(offset)).map_err(|_| Error::Io)?;
    let available = meta.len() - offset;
    let budget = available.min(limits.bytes as u64);
    let mut reader = BufReader::with_capacity(32768, file.take(budget));
    let mut line = Vec::new();
    let mut pending = false;
    for _ in 0..limits.records {
        if progress.bytes_read >= budget {
            break;
        }
        line.clear();
        let start = progress.offset;
        let complete = loop {
            let buf = reader.fill_buf().map_err(|_| Error::Io)?;
            if buf.is_empty() {
                break false;
            }
            let newline = memchr::memchr(b'\n', buf);
            let len = newline.unwrap_or(buf.len());
            if progress.skipping.is_none() && line.len() + len > limits.record_bytes {
                progress.skipping = Some(start);
                line.truncate(prefix::BUDGET);
            }
            if progress.skipping.is_none() {
                line.extend_from_slice(&buf[..len]);
            } else if progress.skipping == Some(start) && line.len() < prefix::BUDGET {
                line.extend_from_slice(&buf[..len.min(prefix::BUDGET - line.len())]);
            }
            let consumed = len + usize::from(newline.is_some());
            reader.consume(consumed);
            progress.bytes_read += consumed as u64;
            if newline.is_some() {
                break true;
            }
        };
        if !complete {
            if progress.skipping.is_some() {
                progress.offset = offset + progress.bytes_read;
            } else if budget == available {
                pending = true;
            } else if start == offset {
                return Err(Error::InvalidLimits);
            }
            break;
        }
        progress.offset = offset + progress.bytes_read;

        let position = progress.skipping.unwrap_or(start);
        let size = progress.offset - position - 1;
        let oversized = progress.skipping.take().is_some();
        if position < offset {
            // Restore the underlying position past any unread buffered data.
            let end = offset + budget - reader.get_ref().limit();
            let file = reader.get_mut().get_mut();
            read_prefix(file, position, size, &mut line)?;
            file.seek(SeekFrom::Start(end)).map_err(|_| Error::Io)?;
        }
        if !emit(position, size, &line, oversized)? {
            break;
        }
    }
    progress.pending = pending || progress.skipping.is_some();
    progress.more = !pending && progress.offset < meta.len();
    Ok(progress)
}

pub(super) fn prepare(source: &Source, cursor: &mut Cursor) -> Result<(), Error> {
    match source.runtime {
        #[cfg(feature = "transcript-codex")]
        Runtime::Codex => cursor.codex = Some(active(cursor.codex.take(), cursor.version)?),
        #[cfg(feature = "transcript-claude")]
        Runtime::Claude => cursor.claude = Some(active(cursor.claude.take(), cursor.version)?),
        _ => return Err(Error::Unsupported),
    }
    Ok(())
}

pub(super) fn project(
    source: &Source,
    cursor: &mut Cursor,
    out: &mut Vec<Event>,
    position: u64,
    size: u64,
    line: &Line<'_>,
) -> Result<bool, Error> {
    #[cfg(feature = "transcript-claude")]
    if source.runtime == Runtime::Claude
        && !claude::confirm_root(source, line, &mut cursor.session)?
    {
        return Ok(true);
    }
    let base = Event {
        runtime: source.runtime,
        position,
        session_id: cursor.session.clone(),
        ..Default::default()
    };

    let before = out.len();
    let result = if !line.oversized {
        match source.runtime {
            #[cfg(feature = "transcript-codex")]
            Runtime::Codex => codex::parse(
                line,
                cursor.codex.as_mut().ok_or(Error::InvalidCursor)?,
                base.clone(),
                out,
                source.key.as_ref(),
            ),
            #[cfg(feature = "transcript-claude")]
            Runtime::Claude => claude::parse(
                line,
                cursor.claude.as_mut().ok_or(Error::InvalidCursor)?,
                base.clone(),
                out,
                source.key.as_ref(),
            ),
            _ => return Err(Error::Unsupported),
        }
    } else {
        Err(Diagnostic::Oversized)
    };
    if let Err(reason) = result {
        out.truncate(before);
        out.push(Event {
            kind: Kind::Diagnostic(reason),
            bytes: Some(size),
            ..base
        });
    }
    for (index, event) in out[before..].iter_mut().enumerate() {
        line.annotate(event);
        event.index = index as u32;
        cursor.identify(source, event)?;
    }
    // A page may consist entirely of filtered foreign rows. Its continuation
    // still belongs to the caller's scope.
    if source.runtime == Runtime::Codex && cursor.session.is_none() {
        cursor.session.clone_from(&source.expected);
    }
    Ok(out.len() < 65536)
}

#[cfg(feature = "transcript-content")]
impl State {
    pub fn matches_edge(&self, offset: u64, skipping: Option<u64>, anchor: [u8; 32]) -> bool {
        (self.offset, self.skipping, self.anchor) == (offset, skipping, anchor)
    }
    pub fn from_edge(
        offset: u64,
        skipping: Option<u64>,
        anchor: [u8; 32],
        meta: &fs::Metadata,
    ) -> Self {
        Self {
            offset,
            skipping,
            anchor,
            stamp: meta.modified().ok().map(|t| (meta.len(), t)),
        }
    }
}

pub(super) fn poll(source: &Source, limits: Limits, batch: &mut Batch) -> Result<(), Error> {
    let (mut file, meta) = open(source)?;
    let cursor = &mut batch.next;
    if Some(source.binding(&meta)?) != cursor.binding {
        return Err(Error::Reset);
    }
    let mut state = active(cursor.jsonl.take(), cursor.version)?;
    prepare(source, cursor)?;
    let offset = state.offset;
    if state.skipping.is_some_and(|start| start > offset) {
        return Err(Error::InvalidCursor);
    }
    let stamp = meta.modified().ok().map(|t| (meta.len(), t));
    if offset > 0 && state.stamp.is_some_and(|(len, _)| len == meta.len()) && state.stamp != stamp {
        return Err(Error::Reset);
    }
    if meta.len() < offset
        || state
            .stamp
            .is_some_and(|(len, _)| meta.len() < len && offset > 0)
    {
        return Err(Error::Reset);
    }
    if offset > 0 {
        state.anchor = verify_anchor(
            &mut file,
            offset,
            source.full_prefix,
            state.anchor,
            stamp.is_some() && state.stamp == stamp,
        )?;
    }
    state.stamp = stamp;
    let progress = scan(
        &mut file,
        &meta,
        offset,
        state.skipping,
        limits,
        |position, size, payload, oversized| {
            let line = Line::physical(payload, oversized, source);
            project(source, cursor, &mut batch.events, position, size, &line)
        },
    )?;
    state.offset = progress.offset;
    state.skipping = progress.skipping;
    batch.bytes_read = progress.bytes_read;
    batch.pending = progress.pending;
    batch.more = progress.more;
    if state.offset != offset {
        let after = file.metadata().map_err(|_| Error::Io)?;
        if after.len() < meta.len()
            || (after.len() == meta.len() && meta.modified().ok() != after.modified().ok())
        {
            return Err(Error::Reset);
        }
        state.anchor = anchor(&mut file, state.offset, source.full_prefix)?;
    }
    cursor.jsonl = Some(state);
    Ok(())
}

// Bound tree amplification from arrays of tiny values before building a Value.
pub(super) fn dense(line: &[u8]) -> bool {
    if line.len() < 262144 {
        return false;
    }
    let (mut quoted, mut escaped, mut nodes) = (false, false, 0);
    for &b in line {
        if escaped {
            escaped = false;
            continue;
        }
        match b {
            b'\\' if quoted => escaped = true,
            b'"' => quoted = !quoted,
            b',' | b'[' | b'{' if !quoted => {
                nodes += 1;
                if nodes > 262144 {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}
