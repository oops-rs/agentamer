//! Append-only JSONL. An unterminated line is never committed.
use super::*;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

#[derive(Clone, Serialize, Deserialize, Default)]
pub(super) struct State {
    offset: u64,
    stamp: Option<(u64, std::time::SystemTime)>,
    skipping: Option<u64>,
    anchor: [u8; 32],
}

pub(super) fn anchor(file: &mut fs::File, end: u64) -> Result<[u8; 32], Error> {
    let mut hash = Sha256::new();
    let mut buf = [0; 512];
    for start in [0, end.saturating_sub(512)] {
        let n = (end - start).min(512) as usize;
        file.seek(SeekFrom::Start(start)).map_err(|_| Error::Io)?;
        file.read_exact(&mut buf[..n]).map_err(|_| Error::Reset)?;
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().into())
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

// Only newline-terminated records are passed to emit. None denotes an
// oversized record, drained without storing its contents across calls.
pub(super) fn scan(
    file: &mut fs::File,
    meta: &fs::Metadata,
    offset: u64,
    skipping: Option<u64>,
    limits: Limits,
    mut emit: impl FnMut(u64, u64, Option<&[u8]>) -> Result<bool, Error>,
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
            let newline = buf.iter().position(|&b| b == b'\n');
            let len = newline.unwrap_or(buf.len());
            if progress.skipping.is_none() {
                if line.len() + len > limits.record_bytes {
                    progress.skipping = Some(start)
                } else {
                    line.extend_from_slice(&buf[..len]);
                }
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
        let payload = progress
            .skipping
            .take()
            .is_none()
            .then_some(line.as_slice());
        if !emit(position, progress.offset - position - 1, payload)? {
            break;
        }
    }
    progress.pending = pending || progress.skipping.is_some();
    progress.more = !pending && progress.offset < meta.len();
    Ok(progress)
}

pub(super) fn poll(source: &Source, limits: Limits, batch: &mut Batch) -> Result<(), Error> {
    let (mut file, meta) = open(source)?;
    let cursor = &mut batch.next;
    if Some(source.binding(&meta)?) != cursor.binding {
        return Err(Error::Reset);
    }
    let mut state = active(cursor.jsonl.take(), cursor.version)?;
    match source.runtime {
        #[cfg(feature = "transcript-codex")]
        Runtime::Codex => cursor.codex = Some(active(cursor.codex.take(), cursor.version)?),
        #[cfg(feature = "transcript-claude")]
        Runtime::Claude => cursor.claude = Some(active(cursor.claude.take(), cursor.version)?),
        _ => return Err(Error::Unsupported),
    }
    let offset = state.offset;
    if state.skipping.is_some_and(|start| start > offset) {
        return Err(Error::InvalidCursor);
    }
    let stamp = meta.modified().ok().map(|t| (meta.len(), t));
    if offset > 0 && state.stamp.is_some_and(|(len, _)| len == meta.len()) && state.stamp != stamp {
        return Err(Error::Reset);
    }
    state.stamp = stamp;
    if meta.len() < offset || (offset > 0 && anchor(&mut file, offset)? != state.anchor) {
        return Err(Error::Reset);
    }
    let progress = scan(
        &mut file,
        &meta,
        offset,
        state.skipping,
        limits,
        |position, size, payload| {
            let base = Event {
                runtime: source.runtime,
                position,
                session_id: cursor.session.clone(),
                ..Default::default()
            };
            let out = &mut batch.events;
            let before = out.len();
            let result = if let Some(line) = payload {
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
                event.index = index as u32;
                cursor.identify(source, event)?;
            }
            Ok(out.len() < 65536)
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
        state.anchor = anchor(&mut file, state.offset)?;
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
