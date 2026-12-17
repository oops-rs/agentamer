use super::*;

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::transcript) struct ContentState {
    identity: (String, String),
    tail: Tail,
    before: bool,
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
    let id = identity(&tx)?;
    if source.expected.as_ref().is_some_and(|s| s != &id.0) {
        return Err(Error::SessionMismatch);
    }
    let mut batch = Batch::default();
    // A gap is represented by the last index to its left. Before-edges
    // also retain the first row on the right to catch edits to that page.
    let mut previous = Tail::default();
    if cursor.version != 0 {
        let state = cursor.agy.as_ref().ok_or(Error::InvalidCursor)?;
        if state.identity != id || cursor.session.as_ref() != Some(&id.0) {
            return Err(Error::Reset);
        }
        verify(&tx, STEPS, &state.tail, width, limits, &mut batch)?;
        previous = state.tail.clone();
        if state.before {
            // First row on the right will be returned by a forward replay.
            previous.0.pop_back();
            if previous.0.is_empty() {
                return Err(Error::InvalidCursor);
            }
        }
    }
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
        let decoded = row.decode(&id.0, source, true);
        let [first, second] = decoded.blocks;
        blocks += first.len() + second.len();
        let primary = ContentRecord::new(decoded.first, first);
        let extra = decoded.second.map(|e| ContentRecord::new(e, second));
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
    let edge = |tail, before| {
        let mut result = cursor.clone();
        result.session = Some(id.0.clone());
        result.agy = Some(ContentState {
            identity: id.clone(),
            tail,
            before,
        });
        result
    };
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
        let earlier = has_earlier.then(|| edge(previous.clone(), true));
        for mark in marks {
            previous.push(mark, width);
        }
        (edge(previous, false), earlier)
    } else if cursor.version == 0 {
        (edge(Tail::default(), false), None)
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
