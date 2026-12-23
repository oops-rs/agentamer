use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::transcript) struct ContentState {
    identity: Identity,
    tail: Tail,
    before: bool,
}

// A full window alone cannot see an insertion just before its first
// mark. Extended edges also bind the adjacent gap with an index-only seek.
// A short window already observes the start of the table in verify().
fn predecessor(db: &Connection, tail: &Tail, width: usize) -> Result<Option<i64>, Error> {
    if width == 2 || tail.0.len() < width {
        return Ok(None);
    }
    let first = tail.0.front().ok_or(Error::InvalidCursor)?;
    db.query_row(
        "SELECT max(idx) FROM steps WHERE idx<?1",
        [first.0],
        |row| row.get(0),
    )
    .map_err(sql)
}

// Keep the three 0.3.0 fields, including for positional Serde formats.
// Only extended windows can carry an extra leading index. Its empty
// digest cannot stand for a checked payload. Strip it before rolling.
const INDEX_ONLY: [u8; 16] = [0; 16];

type Identity = (String, String);

fn check_edge(
    tx: &Connection,
    source: &Source,
    cursor: &ContentCursor,
    limits: Limits,
    batch: &mut Batch,
) -> Result<(Identity, Tail), Error> {
    let id = identity(tx, source)?;
    if source.expected.as_ref().is_some_and(|s| s != &id.0) {
        return Err(Error::SessionMismatch);
    }
    if cursor.version == 0 {
        return Ok((id, Tail::default()));
    }
    let (mut tail, before) = saved_edge(tx, cursor, &id, source.step_window)?;
    verify(tx, STEPS, &tail, source.step_window, limits, batch)?;
    if before {
        // Forward replay will return the first row on the right.
        tail.0.pop_back();
        if tail.0.is_empty() {
            return Err(Error::InvalidCursor);
        }
    }
    Ok((id, tail))
}

// Check the content-specific gap and return just the marks to verify.
// The joint merge already verified the metadata marks in this snapshot.
pub(super) fn saved_edge(
    tx: &Connection,
    cursor: &ContentCursor,
    id: &Identity,
    width: usize,
) -> Result<(Tail, bool), Error> {
    let state = cursor.agy.as_ref().ok_or(Error::InvalidCursor)?;
    if state.identity != *id || cursor.session.as_ref() != Some(&id.0) {
        return Err(Error::Reset);
    }
    let mut tail = state.tail.clone();
    let gap = if width > 2 && tail.0.len() == width + 1 {
        tail.0.pop_front()
    } else {
        None
    };
    if tail.0.len() > width {
        return Err(Error::InvalidCursor);
    }
    if gap != predecessor(tx, &tail, width)?.map(|idx| (idx, INDEX_ONLY)) {
        return Err(Error::Reset);
    }
    Ok((tail, state.before))
}

pub(super) fn pending(status: i64) -> Option<bool> {
    match status {
        1 | 2 | 8 | 9 | 11 => Some(true),
        3..=7 | 12 => Some(false),
        _ => None,
    }
}

// One step becomes its event and any result or interruption, in that order.
pub(super) fn project(
    row: &Record,
    session: &str,
    source: &Source,
) -> (ContentRecord, Option<ContentRecord>) {
    let decoded = row.decode(session, source, true);
    let [first, second] = decoded.blocks;
    let record = |mut event: Event, blocks| {
        event.sidechain = source.parent.is_some();
        let mut item = ContentRecord::new(event, blocks);
        item.agy_step_pending = pending(row.status);
        item
    };
    let primary = record(decoded.first, first);
    (primary, decoded.second.map(|e| record(e, second)))
}

pub(in crate::transcript) fn verify_steps(
    source: &Source,
    cursor: &ContentCursor,
    limits: Limits,
) -> Result<u64, Error> {
    let state = cursor.agy.as_ref().ok_or(Error::InvalidCursor)?;
    if cursor.version == 0 || state.before || state.tail.0.is_empty() {
        return Err(Error::InvalidCursor);
    }
    let mut db = open(source, limits)?;
    let tx = db.transaction().map_err(sql)?;
    let mut batch = Batch::default();
    check_edge(&tx, source, cursor, limits, &mut batch)?;
    Ok(batch.bytes_read)
}

pub(super) fn edge(
    tx: &Connection,
    cursor: &ContentCursor,
    id: &Identity,
    mut tail: Tail,
    width: usize,
    before: bool,
) -> Result<ContentCursor, Error> {
    if let Some(idx) = predecessor(tx, &tail, width)? {
        tail.0.push_front((idx, INDEX_ONLY));
    }
    let mut result = cursor.clone();
    result.session = Some(id.0.clone());
    result.agy = Some(ContentState {
        identity: id.clone(),
        tail,
        before,
    });
    Ok(result)
}

pub(in crate::transcript) fn content_page(
    source: &Source,
    cursor: &ContentCursor,
    limits: Limits,
    reverse: bool,
) -> Result<ContentPage, Error> {
    let width = source.step_window;
    let mut db = open(source, limits)?;
    let tx = db.transaction().map_err(sql)?;
    let mut batch = Batch::default();
    let (id, mut previous) = check_edge(&tx, source, cursor, limits, &mut batch)?;
    let left = if reverse && cursor.version == 0 {
        i64::MAX
    } else {
        previous.high()
    };
    let range = if reverse {
        "idx<=?1 ORDER BY idx DESC"
    } else {
        "idx>?1 ORDER BY idx"
    };
    let mut query = tx
        .prepare(&format!("{STEPS} WHERE {range} LIMIT ?3"))
        .map_err(sql)?;
    let mut rows = query
        .query([left, limits.record_bytes as i64, limits.records as i64])
        .map_err(sql)?;
    let start = batch.bytes_read;
    let mut records = VecDeque::new();
    // Only the first row and final window enter cursor reconciliation.
    // Keep these candidates in ascending order and hash each survivor once.
    let mut edges = VecDeque::with_capacity(width + 1);
    let mut blocks = 0;
    while let Some(row) = next(&mut rows, limits, &mut batch)? {
        if !edges.is_empty() && batch.bytes_read - start > limits.bytes as u64 {
            break;
        }
        let (primary, extra) = project(&row, &id.0, source);
        blocks += primary.blocks.len() + extra.as_ref().map_or(0, |r| r.blocks.len());
        if edges.len() == width + 1 {
            edges.remove(if reverse { 0 } else { 1 });
        }
        if reverse {
            edges.push_front(row);
            if let Some(record) = extra {
                records.push_front(record);
            }
            records.push_front(primary);
        } else {
            edges.push_back(row);
            records.push_back(primary);
            records.extend(extra);
        }
        if blocks >= super::super::content::PAGE_BLOCKS {
            break;
        }
    }
    let high = edges.back().map_or(left, |row| row.idx);
    let edge = |tail, before| edge(&tx, cursor, &id, tail, width, before);
    let more = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM steps WHERE idx>?1)",
            [high],
            |r| r.get(0),
        )
        .map_err(sql)?;
    let mut marks = edges.into_iter().map(|row| row.mark());
    let (next, earlier) = if let Some(first) = marks.next() {
        // Forward reads already verified the preceding window. Reverse reads
        // need up to width - 1 predecessors even on a one-record page.
        if reverse {
            previous.0.clear();
            let mut prior = tx
                .prepare(&format!("{STEPS} WHERE idx<?1 ORDER BY idx DESC LIMIT ?3"))
                .map_err(sql)?;
            let mut rows = prior
                .query([first.0, limits.record_bytes as i64, (width - 1) as i64])
                .map_err(sql)?;
            while let Some(row) = next(&mut rows, limits, &mut batch)? {
                previous.0.push_front(row.mark());
            }
        }
        let has_earlier = !previous.0.is_empty();
        previous.push(first, width);
        let earlier = has_earlier
            .then(|| edge(previous.clone(), true))
            .transpose()?;
        for mark in marks {
            previous.push(mark, width);
        }
        (edge(previous, false)?, earlier)
    } else if cursor.version == 0 {
        (edge(Tail::default(), false)?, None)
    } else {
        (cursor.clone(), (left >= 0).then(|| cursor.clone()))
    };
    Ok(ContentPage {
        records: records.into(),
        next,
        earlier,
        more,
        pending: false,
        bytes_read: batch.bytes_read,
    })
}
