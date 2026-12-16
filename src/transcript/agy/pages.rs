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
    let verified_left = if cursor.version == 0 {
        None
    } else {
        let state = cursor.agy.as_ref().ok_or(Error::InvalidCursor)?;
        if state.identity != id || cursor.session.as_ref() != Some(&id.0) {
            return Err(Error::Reset);
        }
        verify(&tx, STEPS, &state.tail, limits, &mut batch)?;
        let mark = state
            .tail
            .0
            .iter()
            .rev()
            .nth(usize::from(state.before))
            .copied();
        if state.before && mark.is_none() {
            return Err(Error::InvalidCursor);
        }
        mark
    };
    let left = verified_left.map_or(
        if reverse && cursor.version == 0 {
            i64::MAX
        } else {
            -1
        },
        |m| m.0,
    );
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
    // Only the first and final two rows enter cursor reconciliation.
    // Keep these candidates in ascending order and hash each survivor once.
    let mut edges = VecDeque::with_capacity(3);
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
        if edges.len() == 3 {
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
    let mut marks = edges.into_iter().map(|row| row.mark());
    let low = marks.next();
    let high = marks.next_back().or(low);
    let penultimate = marks.next().or(low.filter(|_| high != low));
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
        // Forward iteration starts strictly after the verified gap. Its
        // predecessor is already known in this same SQLite snapshot.
        let prev = if reverse {
            let mut prior = tx
                .prepare(&format!("{STEPS} WHERE idx<?1 ORDER BY idx DESC LIMIT 1"))
                .map_err(sql)?;
            let mut rows = prior
                .query([first.0, limits.record_bytes as i64])
                .map_err(sql)?;
            next(&mut rows, limits, &mut batch)?.map(|row| row.mark())
        } else {
            verified_left
        };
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
