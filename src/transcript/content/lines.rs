//! JSONL page edges are byte offsets. Bookmarks never contain tail fragments.
use super::*;
use std::io::{Read, Seek, SeekFrom};
use std::time::SystemTime;

#[derive(Clone, Copy, Serialize, Deserialize)]
enum Cut {
    Boundary,
    // Oversized forward record, known start but no newline yet.
    Forward(u64),
    // Backscroll inside an oversized terminated record, known end.
    Reverse(u64),
    // Still locating the start of the unfinished record at the original EOF.
    Tail(u64),
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct JsonState {
    offset: u64,
    cut: Cut,
    anchor: [u8; 32],
    length: u64,
    modified: Option<SystemTime>,
    child: bool,
}

#[derive(Default)]
struct Identity {
    blocks: usize,
    // Poll-local only. Forward history and idle edges often coincide
    // with the boundary already checked against this file.
    verified: Option<(u64, [u8; 32])>,
    // A pinned Claude root applies only from its own physical line.
    root: Option<u64>,
    session: Option<String>,
    child: bool,
    reasoning: Reasoning,
}

impl Identity {
    fn project(
        &mut self,
        source: &Source,
        position: u64,
        line: &jsonl::Line<'_>,
        size: u64,
        out: &mut Vec<ContentRecord>,
    ) -> Result<(), Error> {
        #[cfg(feature = "transcript-claude")]
        if source.runtime == Runtime::Claude && source.expected.is_some() {
            if self.root.is_some_and(|start| position < start) {
                return Ok(());
            }
            if self.session.is_none() {
                if !claude::confirm_root(source, line, &mut self.session)? {
                    return Ok(());
                }
                self.root = Some(position);
            }
        }
        let base = Event {
            runtime: source.runtime,
            position,
            session_id: if position != 0 && source.runtime == Runtime::Codex {
                self.session.clone()
            } else {
                None
            },
            sidechain: self.child,
            ..Event::default()
        };
        let begin = out.len();
        let result = if !line.oversized {
            match source.runtime {
                #[cfg(feature = "transcript-codex")]
                Runtime::Codex => codex::project(
                    line,
                    base.clone(),
                    out,
                    self.reasoning != Reasoning::Off,
                    self.reasoning == Reasoning::Summaries,
                ),
                #[cfg(feature = "transcript-claude")]
                Runtime::Claude => claude::project(
                    line,
                    base.clone(),
                    out,
                    self.reasoning != Reasoning::Off,
                    self.reasoning == Reasoning::Summaries,
                ),
                _ => return Err(Error::Unsupported),
            }
        } else {
            Err(Diagnostic::Oversized)
        };
        if let Err(reason) = result {
            out.truncate(begin);
            out.push(ContentRecord::new(
                Event {
                    kind: Kind::Diagnostic(reason),
                    session_id: None,
                    bytes: Some(size),
                    ..base
                },
                vec![],
            ));
        }
        for (index, record) in out[begin..].iter_mut().enumerate() {
            self.blocks += record.blocks.len();
            let e = &mut record.event;
            line.annotate(e);
            e.position = position;
            e.index = index as u32;
            if source.runtime == Runtime::Codex || !e.sidechain {
                if let Some(id) = &e.session_id {
                    if source.expected.as_ref().is_some_and(|s| s != id) {
                        return Err(Error::SessionMismatch);
                    }
                    if self.session.as_ref().is_some_and(|s| s != id) {
                        return Err(Error::Reset);
                    }
                    self.session.get_or_insert_with(|| id.clone());
                }
                if source.runtime == Runtime::Codex
                    && matches!(e.kind, Kind::SessionStarted | Kind::SessionResumed)
                {
                    self.child = e.sidechain;
                }
            }
            if source.expected.is_some()
                && self.session.is_none()
                && !matches!(e.kind, Kind::Diagnostic(_))
            {
                return Err(Error::SessionMismatch);
            }
        }
        if source.runtime == Runtime::Codex && self.session.is_none() {
            self.session.clone_from(&source.expected);
        }
        Ok(())
    }

    fn edge(
        &self,
        source: &Source,
        file: &mut fs::File,
        meta: &fs::Metadata,
        offset: u64,
        cut: Cut,
    ) -> Result<ContentCursor, Error> {
        let anchor = match self.verified {
            Some((at, digest)) if at == offset => digest,
            _ => jsonl::anchor(file, offset, source.full_prefix)?,
        };
        Ok(ContentCursor {
            session: if self.root.is_some_and(|start| offset <= start) {
                None
            } else {
                self.session.clone()
            },
            json: Some(JsonState {
                offset,
                cut,
                anchor,
                length: meta.len(),
                modified: meta.modified().ok(),
                child: self.child,
            }),
            ..ContentCursor::default()
        })
    }
}

type Edge = (u64, Cut);

// Read from the right in fixed chunks. Decode a line in place if possible,
// otherwise join only that line, never an entire page of large tool output.
struct Backward<'a> {
    identity: &'a mut Identity,
    source: &'a Source,
    limits: Limits,
    page: &'a mut ContentPage,
}
impl Backward<'_> {
    fn scan(
        &mut self,
        file: &mut fs::File,
        edge: u64,
        cut: Cut,
        tail_only: bool,
    ) -> Result<(Option<Edge>, Edge), Error> {
        let (mut end, mut following) = match cut {
            Cut::Boundary => (None, edge),
            Cut::Reverse(e) if e > edge => (Some(e), e),
            Cut::Tail(e) if e > edge => (None, e),
            _ => return Err(Error::InvalidCursor),
        };
        let floor = edge.saturating_sub(self.limits.bytes as u64);
        let mut chunk = vec![0; self.limits.bytes.min(32768)];
        let mut joined = Vec::new();
        let mut prefix = Vec::new();
        let mut right = edge;
        let mut count = 0;
        'read: loop {
            let size = if right == edge {
                8192.min(chunk.len())
            } else {
                chunk.len()
            };
            let left = floor.max(right.saturating_sub(size as u64));
            let buf = &mut chunk[..(right - left) as usize];
            file.seek(SeekFrom::Start(left)).map_err(|_| Error::Io)?;
            file.read_exact(buf).map_err(|_| Error::Reset)?;
            self.page.bytes_read += buf.len() as u64;
            let mut high = buf.len();
            loop {
                let newline = memchr::memrchr(b'\n', &buf[..high]);
                let low = newline.map_or(0, |i| i + 1);
                let pos = left + low as u64;
                let fragment = &buf[low..high];
                if newline.is_none() && left > 0 {
                    if let Some(stop) = end
                        && stop <= edge
                        && stop - pos - 1 <= self.limits.record_bytes as u64
                    {
                        joined.extend(fragment.iter().rev().copied());
                    }
                    break;
                }
                if let Some(stop) = end {
                    let size = stop - pos - 1;
                    let line = if size > self.limits.record_bytes as u64 || stop > edge {
                        None
                    } else if joined.is_empty() {
                        Some(fragment)
                    } else {
                        joined.extend(fragment.iter().rev().copied());
                        joined.reverse();
                        Some(joined.as_slice())
                    };
                    let records = &mut self.page.records;
                    let first = records.len();
                    let line = match line {
                        Some(raw) => jsonl::Line::physical(raw, false, self.source),
                        None => {
                            jsonl::read_prefix(file, pos, size, &mut prefix)?;
                            jsonl::Line::physical(&prefix, true, self.source)
                        }
                    };
                    self.identity
                        .project(self.source, pos, &line, size, records)?;
                    // Each group is kept whole, including multi-block results.
                    records[first..].reverse();
                    joined.clear();
                    count += 1;
                } else {
                    self.page.pending = pos < following;
                    following = pos;
                }
                end = Some(pos);
                if tail_only
                    || count == self.limits.records
                    || self.page.records.len() >= 65536
                    || self.identity.blocks >= PAGE_BLOCKS
                {
                    break 'read;
                }
                let Some(i) = newline else { break 'read };
                high = i;
            }
            if left == floor {
                break;
            }
            right = left;
        }
        self.page.records.reverse();
        let Some(start) = end else {
            // Still within the unterminated tail. The forward cursor must
            // locate its beginning too, so a later newline cannot lose it.
            let tail = (floor, Cut::Tail(following));
            self.page.pending = true;
            return Ok((Some(tail), tail));
        };
        let prior = if start == 0 {
            None
        } else if count == 0 && !self.page.pending {
            if start - floor <= self.limits.record_bytes as u64 + 1 {
                return Err(Error::InvalidLimits);
            }
            Some((floor, Cut::Reverse(start)))
        } else {
            Some((start, Cut::Boundary))
        };
        Ok((prior, (following, Cut::Boundary)))
    }
}

// Seek from the left for the first identified Claude root. A backward
// traversal cannot use an ID to its right as proof for an anonymous row.
// Limit the extra work to one byte budget, even on an unidentified file.
#[cfg(feature = "transcript-claude")]
fn claude_root(
    file: &mut fs::File,
    source: &Source,
    meta: &fs::Metadata,
    limits: Limits,
    edge: u64,
    identity: &mut Identity,
) -> Result<u64, Error> {
    if source.runtime != Runtime::Claude || source.expected.is_none() || edge == 0 {
        return Ok(0);
    }
    identity.session = None;
    let scan = jsonl::scan(
        file,
        meta,
        0,
        None,
        Limits {
            records: usize::MAX,
            bytes: edge.min(limits.bytes as u64) as usize,
            ..limits
        },
        |position, _, raw, oversized| {
            let line = jsonl::Line::physical(raw, oversized, source);
            if claude::confirm_root(source, &line, &mut identity.session)? {
                identity.root = Some(position);
                return Ok(false);
            }
            Ok(true)
        },
    )?;
    if identity.root.is_none() && scan.more && scan.offset < edge {
        return Err(Error::InvalidLimits);
    }
    Ok(scan.bytes_read)
}

// Only the first complete header can establish inherited thread identity
// on a cold Codex seek. Never walk all preceding turns looking for context.
fn header(
    file: &mut fs::File,
    source: &Source,
    meta: &fs::Metadata,
    limits: Limits,
    identity: &mut Identity,
) -> Result<u64, Error> {
    if source.runtime != Runtime::Codex {
        return Ok(0);
    }
    let first = jsonl::scan(
        file,
        meta,
        0,
        None,
        Limits {
            records: 1,
            bytes: limits.bytes.min(limits.record_bytes + 1),
            ..limits
        },
        |pos, size, line, oversized| {
            let line = jsonl::Line::physical(line, oversized, source);
            // Seeking must never request a content projection.
            let mut cursor = Cursor::default();
            jsonl::prepare(source, &mut cursor)?;
            let mut events = Vec::new();
            jsonl::project(source, &mut cursor, &mut events, pos, size, &line)?;
            identity.session = cursor.session;
            identity.child = events.iter().any(|e| e.sidechain);
            Ok(false)
        },
    )?;
    Ok(first.bytes_read)
}

impl ContentCursor {
    /// Byte offset of the next unread line, only at a complete JSONL boundary.
    /// A default cursor, SQLite edge or partial drain has no such offset.
    pub fn line_boundary(&self) -> Option<u64> {
        let edge = self.json.as_ref()?;
        matches!(edge.cut, Cut::Boundary).then_some(edge.offset)
    }
}

fn last_boundary(file: &mut fs::File, mut end: u64, budget: usize) -> Result<u64, Error> {
    let mut chunk = vec![0; budget.min(8192)];
    while end > 0 {
        let start = end.saturating_sub(chunk.len() as u64);
        file.seek(SeekFrom::Start(start)).map_err(|_| Error::Io)?;
        let data = &mut chunk[..(end - start) as usize];
        file.read_exact(data).map_err(|_| Error::Reset)?;
        if let Some(i) = memchr::memrchr(b'\n', data) {
            return Ok(start + i as u64 + 1);
        }
        end = start;
    }
    Ok(0)
}

pub(super) fn json_at(
    source: &Source,
    offset: Option<u64>,
    limits: Limits,
) -> Result<ContentCursor, Error> {
    let (mut file, meta) = jsonl::open(source)?;
    if source.binding(&meta)? != source.check()? {
        return Err(Error::Reset);
    }
    let offset = match offset {
        Some(n) => n,
        None => last_boundary(&mut file, meta.len(), limits.bytes)?,
    };
    if offset > meta.len() {
        return Err(Error::InvalidCursor);
    }
    let mut identity = Identity::default();
    if offset > 0 {
        let mut last = [0];
        file.seek(SeekFrom::Start(offset - 1))
            .map_err(|_| Error::Io)?;
        file.read_exact(&mut last).map_err(|_| Error::Reset)?;
        if last != *b"\n" {
            return Err(Error::InvalidCursor);
        }
        header(&mut file, source, &meta, limits, &mut identity)?;
        #[cfg(feature = "transcript-claude")]
        claude_root(&mut file, source, &meta, limits, offset, &mut identity)?;
    }
    let cursor = identity.edge(source, &mut file, &meta, offset, Cut::Boundary)?;
    let after = file.metadata().map_err(|_| Error::Io)?;
    if after.len() < meta.len()
        || (after.len() == meta.len() && meta.modified().ok() != after.modified().ok())
    {
        return Err(Error::Reset);
    }
    Ok(cursor)
}

pub(super) fn json_page(
    source: &Source,
    cursor: &ContentCursor,
    limits: Limits,
    reverse: bool,
    reasoning: Reasoning,
    mut joint: Option<&mut Batch>,
) -> Result<ContentPage, Error> {
    let (mut file, meta) = jsonl::open(source)?;
    if source.binding(&meta)? != source.check()? {
        return Err(Error::Reset);
    }
    let len = meta.len();
    let mut identity = Identity {
        reasoning,
        ..Identity::default()
    };
    let mut page = ContentPage::default();
    let (edge, cut) = if cursor.version == 0 {
        if reverse {
            page.bytes_read += header(&mut file, source, &meta, limits, &mut identity)?;
        }
        (if reverse { len } else { 0 }, Cut::Boundary)
    } else {
        let saved = cursor.json.as_ref().ok_or(Error::InvalidCursor)?;
        if saved.offset > saved.length {
            return Err(Error::InvalidCursor);
        }
        if len < saved.length || (saved.length == len && saved.modified != meta.modified().ok()) {
            return Err(Error::Reset);
        }
        let digest = jsonl::verify_anchor(
            &mut file,
            saved.offset,
            source.full_prefix,
            saved.anchor,
            saved.length == len && saved.modified.is_some(),
        )?;
        identity.verified = Some((saved.offset, digest));
        identity.session = cursor.session.clone();
        identity.child = saved.child;
        (saved.offset, saved.cut)
    };
    if let Some(batch) = joint.as_deref_mut() {
        let next = &mut batch.next;
        jsonl::prepare(source, next)?;
        if next.version != 0 {
            let state = next.jsonl.as_ref().ok_or(Error::InvalidCursor)?;
            let saved = cursor.json.as_ref().ok_or(Error::InvalidCursor)?;
            let skipping = match saved.cut {
                Cut::Boundary => None,
                Cut::Forward(start) => Some(start),
                _ => return Err(Error::InvalidCursor),
            };
            if !state.matches_edge(edge, skipping, saved.anchor) {
                return Err(Error::InvalidCursor);
            }
        }
    }
    #[cfg(feature = "transcript-claude")]
    if reverse {
        page.bytes_read += claude_root(&mut file, source, &meta, limits, edge, &mut identity)?;
    }
    let locating = matches!(cut, Cut::Tail(_));
    let backwards = reverse || locating;
    let (prior, (offset, next_cut)) = if backwards {
        if matches!(cut,Cut::Tail(e)|Cut::Reverse(e) if e>len) {
            return Err(Error::InvalidCursor);
        }
        Backward {
            identity: &mut identity,
            source,
            limits,
            page: &mut page,
        }
        .scan(&mut file, edge, cut, !reverse)?
    } else {
        let skipping = match cut {
            Cut::Boundary => None,
            Cut::Forward(s) if s < edge => Some(s),
            _ => return Err(Error::InvalidCursor),
        };
        let first = skipping.unwrap_or(edge);
        let prior = (first > 0).then_some((first, Cut::Boundary));
        let progress = jsonl::scan(
            &mut file,
            &meta,
            edge,
            skipping,
            limits,
            |pos, size, payload, oversized| {
                let line = jsonl::Line::physical(payload, oversized, source);
                let mut more = true;
                if let Some(batch) = joint.as_deref_mut() {
                    more = jsonl::project(
                        source,
                        &mut batch.next,
                        &mut batch.events,
                        pos,
                        size,
                        &line,
                    )?;
                }
                identity.project(source, pos, &line, size, &mut page.records)?;
                Ok(more && page.records.len() < 65536 && identity.blocks < PAGE_BLOCKS)
            },
        )?;
        page.more = progress.more;
        page.pending = progress.pending;
        page.bytes_read += progress.bytes_read;
        (
            prior,
            (
                progress.offset,
                progress.skipping.map_or(Cut::Boundary, Cut::Forward),
            ),
        )
    };
    if backwards {
        page.more =
            !reverse || (matches!(next_cut, Cut::Boundary) && !page.pending && offset < len);
    }
    page.next = identity.edge(source, &mut file, &meta, offset, next_cut)?;
    if let Some(batch) = joint {
        let saved = page.next.json.as_ref().ok_or(Error::InvalidCursor)?;
        let skipping = if let Cut::Forward(start) = saved.cut {
            Some(start)
        } else {
            None
        };
        batch.next.jsonl = Some(jsonl::State::from_edge(
            offset,
            skipping,
            saved.anchor,
            &meta,
        ));
        batch.more = page.more;
        batch.pending = page.pending;
        batch.bytes_read = page.bytes_read;
    }
    if let Some((offset, mark)) = prior {
        page.earlier = Some(identity.edge(source, &mut file, &meta, offset, mark)?);
    }
    let after = file.metadata().map_err(|_| Error::Io)?;
    if after.len() < len || (after.len() == len && meta.modified().ok() != after.modified().ok()) {
        return Err(Error::Reset);
    }
    Ok(page)
}
