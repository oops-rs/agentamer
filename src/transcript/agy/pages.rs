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
    let mut db = open(source)?;
    let tx = db.transaction().map_err(sql)?;
    let id = identity(&tx)?;
    if source.expected.as_ref().is_some_and(|s| s != &id.0) {
        return Err(Error::SessionMismatch);
    }
    let mut batch = Batch::default();
    // A gap is represented by the last index to its left. Before-edges
    // also retain the first row on the right to catch edits to that page.
    let left = if cursor.version == 0 {
        if reverse { i64::MAX } else { -1 }
    } else {
        let state = cursor.agy.as_ref().ok_or(Error::InvalidCursor)?;
        if state.identity != id || cursor.session.as_ref() != Some(&id.0) {
            return Err(Error::Reset);
        }
        verify(&tx, STEPS, &state.tail, limits, &mut batch)?;
        if state.before {
            state
                .tail
                .0
                .iter()
                .rev()
                .nth(1)
                .ok_or(Error::InvalidCursor)?
                .0
        } else {
            state.tail.high()
        }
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
    let mut low = None;
    let mut high = None;
    let mut penultimate = None;
    while let Some(row) = next(&mut rows, limits, &mut batch)? {
        if low.is_some() && batch.bytes_read - start > limits.bytes as u64 {
            break;
        }
        let mark = (row.idx, row.digest);
        let decoded = row.decode(&id.0, source, true);
        let [first, second] = decoded.blocks;
        let primary = ContentRecord::new(decoded.first, first);
        let extra = decoded.second.map(|e| ContentRecord::new(e, second));
        if reverse {
            low = Some(mark);
            if high.is_some() {
                penultimate.get_or_insert(mark);
            } else {
                high = Some(mark);
            }
            if let Some(record) = extra {
                records.push_front(record);
            }
            records.push_front(primary);
        } else {
            low.get_or_insert(mark);
            penultimate = high.replace(mark);
            records.push_back(primary);
            records.extend(extra);
        }
    }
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
            [high.map_or(left, |m| m.0)],
            |r| r.get(0),
        )
        .map_err(sql)?;
    let (next, earlier) = if let (Some(first), Some(last)) = (low, high) {
        let mut prior = tx
            .prepare(&format!("{STEPS} WHERE idx<?1 ORDER BY idx DESC LIMIT 1"))
            .map_err(sql)?;
        let mut rows = prior
            .query([first.0, limits.record_bytes as i64])
            .map_err(sql)?;
        let prev = next(&mut rows, limits, &mut batch)?.map(|row| (row.idx, row.digest));
        let earlier = prev.map(|p| edge(Tail([p, first].into()), true));
        let mut tail = Tail::default();
        tail.0.extend(penultimate.or(prev));
        tail.0.push_back(last);
        (edge(tail, false), earlier)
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
