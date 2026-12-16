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
    session: Option<String>,
    child: bool,
}

impl Identity {
    fn project(
        &mut self,
        source: &Source,
        position: u64,
        line: Option<&[u8]>,
        size: u64,
        out: &mut Vec<ContentRecord>,
    ) -> Result<(), Error> {
        let base = Event {
            runtime: source.runtime,
            position,
            session_id: self.session.clone(),
            sidechain: self.child,
            ..Event::default()
        };
        let begin = out.len();
        let result = if let Some(line) = line {
            match source.runtime {
                #[cfg(feature = "transcript-codex")]
                Runtime::Codex => codex::project(line, base.clone(), out),
                #[cfg(feature = "transcript-claude")]
                Runtime::Claude => claude::project(line, base.clone(), out),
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
                    bytes: Some(size),
                    ..base
                },
                vec![],
            ));
        }
        for (index, record) in out[begin..].iter_mut().enumerate() {
            let e = &mut record.event;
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
        Ok(())
    }

    fn edge(
        &self,
        file: &mut fs::File,
        meta: &fs::Metadata,
        offset: u64,
        cut: Cut,
    ) -> Result<ContentCursor, Error> {
        let anchor = jsonl::anchor(file, offset)?;
        Ok(ContentCursor {
            session: self.session.clone(),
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

struct Window {
    start: u64,
    data: Vec<u8>,
}

// Grow geometrically from the requested edge. Avoid allocating or reading
// the entire byte budget on short pages, including idle polls.
fn window(
    file: &mut fs::File,
    edge: u64,
    length: u64,
    reverse: bool,
    limits: Limits,
) -> Result<Window, Error> {
    let available = if reverse { edge } else { length - edge };
    let max = available.min(limits.bytes as u64) as usize;
    let mut start = edge;
    let mut data = Vec::new();
    let mut needed = limits.records + usize::from(reverse);
    while data.len() < max {
        let old = data.len();
        let add = old.clamp(8192, 256 * 1024).min(max - old);
        if reverse {
            start -= add as u64;
        }
        file.seek(SeekFrom::Start(if reverse {
            start
        } else {
            edge + old as u64
        }))
        .map_err(|_| Error::Io)?;
        data.resize(old + add, 0);
        let chunk = &mut data[old..];
        file.read_exact(chunk).map_err(|_| Error::Reset)?;
        if reverse {
            chunk.reverse()
        }
        for byte in chunk {
            if *byte == b'\n' {
                needed -= 1;
                if needed == 0 {
                    break;
                }
            }
        }
        if needed == 0 {
            break;
        }
    }
    if reverse {
        data.reverse()
    }
    Ok(Window { data, start })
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
    let bytes = limits.bytes.min(limits.record_bytes.saturating_add(1));
    let first = window(
        file,
        0,
        meta.len(),
        false,
        Limits {
            records: 1,
            bytes,
            ..limits
        },
    )?;
    if let Some(end) = first.data.iter().position(|b| *b == b'\n') {
        identity.project(
            source,
            0,
            Some(&first.data[..end]),
            end as u64,
            &mut Vec::new(),
        )?;
    }
    Ok(first.data.len() as u64)
}

pub(super) fn json_page(
    source: &Source,
    cursor: &ContentCursor,
    limits: Limits,
    reverse: bool,
) -> Result<ContentPage, Error> {
    let (mut file, meta) = jsonl::open(source)?;
    if source.binding(&meta)? != source.check()? {
        return Err(Error::Reset);
    }
    let len = meta.len();
    let mut identity = Identity::default();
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
        if len < saved.length
            || (saved.length == len && saved.modified != meta.modified().ok())
            || jsonl::anchor(&mut file, saved.offset)? != saved.anchor
        {
            return Err(Error::Reset);
        }
        identity.session = cursor.session.clone();
        identity.child = saved.child;
        (saved.offset, saved.cut)
    };
    let locating = matches!(cut, Cut::Tail(_));
    let backwards = reverse || locating;
    let input = window(&mut file, edge, len, backwards, limits)?;
    page.bytes_read += input.data.len() as u64;
    let start = input.start;
    let data = &input.data[..];
    let mut prior = None;
    let mut following = None;
    if backwards {
        let (mut end, mut complete) = match cut {
            Cut::Boundary => (edge, false),
            Cut::Reverse(e) if e > edge && e <= len => (e, true),
            Cut::Tail(e) if e > edge && e <= len => (e, false),
            _ => return Err(Error::InvalidCursor),
        };
        let mut ranges = Vec::new();
        // Enumerate newest first; project oldest first to preserve block order.
        let splits = data
            .iter()
            .enumerate()
            .rev()
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| start + i as u64 + 1)
            .chain((start == 0).then_some(0));
        for pos in splits {
            if !complete {
                if pos < end {
                    page.pending = true
                }
                end = pos;
                complete = true;
                following = Some((pos, Cut::Boundary));
                if !reverse {
                    break;
                }
                continue;
            }
            ranges.push((pos, end));
            end = pos;
            if ranges.len() == limits.records {
                break;
            }
        }
        if !complete {
            // No newline in this bounded window. Either edge can be
            // continued without keeping the incomplete bytes in the cursor.
            let tail = (start, Cut::Tail(end));
            following = Some(tail);
            prior = Some(tail);
            page.pending = true;
        } else {
            if ranges.is_empty() && end > 0 && reverse && !page.pending {
                if end - start <= limits.record_bytes as u64 + 1 {
                    return Err(Error::InvalidLimits);
                }
                prior = Some((start, Cut::Reverse(end)));
            }
            for (pos, stop) in ranges.into_iter().rev() {
                let size = stop - pos - 1;
                let line = if size > limits.record_bytes as u64 || stop > edge {
                    None
                } else {
                    Some(&data[(pos - start) as usize..(stop - start - 1) as usize])
                };
                identity.project(source, pos, line, size, &mut page.records)?;
                if page.records.len() >= 65536 {
                    // Hard cap on expanded blocks. Do not commit a partial page.
                    return Err(Error::InvalidLimits);
                }
            }
            if prior.is_none() && end > 0 {
                prior = Some((end, Cut::Boundary))
            }
            if following.is_none() {
                let Cut::Reverse(e) = cut else {
                    return Err(Error::InvalidCursor);
                };
                following = Some((e, Cut::Boundary));
            }
        }
    } else {
        let mut pos = match cut {
            Cut::Boundary => edge,
            Cut::Forward(s) if s < edge => s,
            _ => return Err(Error::InvalidCursor),
        };
        if pos > 0 {
            prior = Some((pos, Cut::Boundary))
        }
        let mut consumed = 0;
        let mut count = 0;
        for line in data.split_inclusive(|b| *b == b'\n') {
            consumed += line.len();
            let stop = start + consumed as u64;
            if !line.ends_with(b"\n") {
                if stop - pos > limits.record_bytes as u64 {
                    following = Some((stop, Cut::Forward(pos)));
                } else if pos == edge && stop < len {
                    return Err(Error::InvalidLimits);
                }
                page.pending = stop == len;
                break;
            }
            let size = stop - pos - 1;
            let line = (pos >= edge && size <= limits.record_bytes as u64)
                .then(|| &line[..line.len() - 1]);
            identity.project(source, pos, line, size, &mut page.records)?;
            pos = stop;
            count += 1;
            if count == limits.records || page.records.len() >= 65536 {
                break;
            }
        }
        if following.is_none() {
            following = Some(if pos < edge {
                page.pending = true;
                (edge, cut)
            } else {
                (pos, Cut::Boundary)
            });
        }
    }
    let (offset, next_cut) = following.ok_or(Error::InvalidCursor)?;
    page.more = if reverse {
        false
    } else if locating {
        true
    } else {
        offset < len && !page.pending
    };
    page.next = identity.edge(&mut file, &meta, offset, next_cut)?;
    if let Some((offset, mark)) = prior {
        page.earlier = Some(identity.edge(&mut file, &meta, offset, mark)?);
    }
    let after = file.metadata().map_err(|_| Error::Io)?;
    if after.len() < len || (after.len() == len && meta.modified().ok() != after.modified().ok()) {
        return Err(Error::Reset);
    }
    Ok(page)
}
