//! Follow one agy database forward. Pending steps and the last W steps are
//! reread by index and returned again when their row changes. Every other
//! consumed step adds only its shape to a running sum, which each poll
//! recomputes in SQLite without reading blobs.
use super::pages::{pending, project};
use super::*;

// Pending steps are normally one or two in-flight rows.
const TRACKED: usize = 256;
// Forces the first poll after joining to return the tracked steps.
const STALE: [u8; 16] = [0; 16];

/// Continuation for [`ContentReader::poll_agy`](crate::transcript::ContentReader::poll_agy).
/// Start with `Default` to read from the first step, or join after a step
/// with [`ContentReader::agy_follow`](crate::transcript::ContentReader::agy_follow).
/// Opaque, like `ContentCursor`. Keep it private and bound to its source.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct AgyFollow {
    binding: Option<[u8; 32]>,
    identity: Option<(String, String)>,
    high: Option<i64>,
    // Ascending indexes and row digests of pending and recent steps.
    tracked: Vec<(i64, [u8; 16])>,
    settled: Sum,
}

impl AgyFollow {
    /// Highest step index consumed so far.
    pub fn step(&self) -> Option<u64> {
        self.high.map(|idx| idx as u64)
    }
    pub(in crate::transcript) fn bind(&mut self, binding: [u8; 32]) -> Result<(), Error> {
        if self.binding.is_some_and(|b| b != binding) {
            return Err(Error::Reset);
        }
        self.binding = Some(binding);
        Ok(())
    }
}

/// Steps that changed or arrived since an [`AgyFollow`].
#[derive(Default)]
#[non_exhaustive]
pub struct AgyChanges {
    /// Ascending positions. The first `revised` records replace every
    /// earlier record of their steps. The rest are new steps.
    pub records: Vec<ContentRecord>,
    pub revised: usize,
    pub next: AgyFollow,
    /// More new steps remain within the requested bound.
    pub more: bool,
    pub bytes_read: u64,
}

// Order-independent count and sum of step shapes. Detects accidental
// changes. It is not a cryptographic commitment.
#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Sum(u64, [u64; 2]);

impl Sum {
    fn add(&mut self, idx: i64, kind: i64, status: i64, payload: Option<i64>) {
        fn mix(mut z: u64) -> u64 {
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }
        let (mut a, mut b) = (0x9e37_79b9_7f4a_7c15_u64, 0x6a09_e667_f3bc_c909_u64);
        for n in [idx, kind, status, payload.unwrap_or(-1)] {
            a = mix(a ^ n as u64);
            b = mix(b.rotate_left(29).wrapping_add(n as u64));
        }
        self.0 += 1;
        self.1[0] = self.1[0].wrapping_add(a);
        self.1[1] = self.1[1].wrapping_add(b);
    }
}

// The shape is index, type, status and payload length. Metadata and the
// side columns are excluded: agy rewrites whole rows and fills timing,
// usage and credit metadata around completion.
fn shapes(
    tx: &Connection,
    high: i64,
    mut each: impl FnMut(i64, i64, i64, Option<i64>),
) -> Result<(), Error> {
    let mut query = tx
        .prepare("SELECT idx,step_type,status,length(step_payload) FROM steps WHERE idx<=?1 ORDER BY idx")
        .map_err(sql)?;
    let mut rows = query.query([high]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        each(
            row.get(0).map_err(sql)?,
            row.get(1).map_err(sql)?,
            row.get(2).map_err(sql)?,
            row.get(3).map_err(sql)?,
        );
    }
    Ok(())
}

fn root(tx: &Connection, source: &Source) -> Result<Identity, Error> {
    let id = identity(tx)?;
    if source.expected.as_ref().is_some_and(|s| s != &id.0) {
        return Err(Error::SessionMismatch);
    }
    Ok(id)
}

type Identity = (String, String);

pub(in crate::transcript) fn join(
    source: &Source,
    after: Option<u64>,
    limits: Limits,
) -> Result<AgyFollow, Error> {
    let mut db = open(source, limits)?;
    let tx = db.transaction().map_err(sql)?;
    let mut follow = AgyFollow {
        identity: Some(root(&tx, source)?),
        ..AgyFollow::default()
    };
    let Some(after) = after else {
        return Ok(follow);
    };
    let high = i64::try_from(after).map_err(|_| Error::InvalidCursor)?;
    let mut recent = VecDeque::new();
    let mut tracked = Vec::new();
    shapes(&tx, high, |idx, kind, status, payload| {
        recent.push_back((idx, kind, status, payload));
        if recent.len() > source.step_window
            && let Some((idx, kind, status, payload)) = recent.pop_front()
        {
            if pending(status) == Some(false) {
                follow.settled.add(idx, kind, status, payload);
            } else {
                tracked.push((idx, STALE));
            }
        }
    })?;
    tracked.extend(recent.into_iter().map(|row| (row.0, STALE)));
    if tracked.len() > TRACKED {
        return Err(Error::Unsupported);
    }
    follow.tracked = tracked;
    follow.high = Some(high);
    Ok(follow)
}

pub(in crate::transcript) fn follow(
    source: &Source,
    state: &AgyFollow,
    through: Option<u64>,
    limits: Limits,
) -> Result<AgyChanges, Error> {
    if state.tracked.len() > TRACKED
        || !state.tracked.windows(2).all(|w| w[0].0 < w[1].0)
        || state.tracked.last().is_some_and(|t| Some(t.0) > state.high)
        || (state.high.is_none() && state.settled != Sum::default())
    {
        return Err(Error::InvalidCursor);
    }
    let right = through.map_or(Ok(i64::MAX), i64::try_from);
    let right = right.map_err(|_| Error::InvalidLimits)?;
    let mut db = open(source, limits)?;
    let tx = db.transaction().map_err(sql)?;
    let id = root(&tx, source)?;
    if state.identity.as_ref().is_some_and(|old| old != &id) {
        return Err(Error::Reset);
    }
    // Every consumed step outside the tracked set must keep its shape.
    if let Some(high) = state.high {
        let mut sum = Sum::default();
        let mut tracked = state.tracked.iter().map(|t| t.0).peekable();
        shapes(&tx, high, |idx, kind, status, payload| {
            while tracked.next_if(|&t| t < idx).is_some() {}
            if tracked.next_if_eq(&idx).is_none() {
                sum.add(idx, kind, status, payload);
            }
        })?;
        if sum != state.settled {
            return Err(Error::Reset);
        }
    }
    let mut batch = Batch::default();
    let mut out = AgyChanges::default();
    let record_bytes = limits.record_bytes as i64;
    let mut rows = Vec::new();
    {
        let mut point = tx.prepare(&format!("{STEPS} WHERE idx=?1")).map_err(sql)?;
        for &(idx, mark) in &state.tracked {
            let mut found = point.query([idx, record_bytes]).map_err(sql)?;
            let row = next(&mut found, limits, &mut batch)?.ok_or(Error::Reset)?;
            if row.mark().1 != mark {
                let (first, second) = project(&row, &id.0, source);
                out.records.push(first);
                out.records.extend(second);
            }
            rows.push(row);
        }
    }
    out.revised = out.records.len();
    let left = state.high.unwrap_or(-1);
    let mut high = state.high;
    {
        let mut query = tx
            .prepare(&format!(
                "{STEPS} WHERE idx>?1 AND idx<=?3 ORDER BY idx LIMIT ?4"
            ))
            .map_err(sql)?;
        let mut found = query
            .query(rusqlite::params![
                left,
                record_bytes,
                right,
                limits.records as i64
            ])
            .map_err(sql)?;
        let start = batch.bytes_read;
        let mut blocks = 0;
        while let Some(row) = next(&mut found, limits, &mut batch)? {
            if high != state.high && batch.bytes_read - start > limits.bytes as u64 {
                break;
            }
            let (first, second) = project(&row, &id.0, source);
            blocks += first.blocks.len() + second.as_ref().map_or(0, |r| r.blocks.len());
            out.records.push(first);
            out.records.extend(second);
            high = Some(row.idx);
            rows.push(row);
            if blocks >= super::super::content::PAGE_BLOCKS {
                break;
            }
        }
    }
    // Rows ascend. Steps at or below the old edge that are not in `rows`
    // are already summed, and none of them is among the last W.
    let mut next = AgyFollow {
        binding: state.binding,
        identity: Some(id),
        high,
        tracked: Vec::new(),
        settled: state.settled,
    };
    let keep = rows.len().saturating_sub(source.step_window);
    for (i, row) in rows.iter().enumerate() {
        if i < keep && pending(row.status) == Some(false) {
            next.settled.add(row.idx, row.kind, row.status, row.payload);
        } else {
            next.tracked.push(row.mark());
        }
    }
    if next.tracked.len() > TRACKED {
        return Err(Error::Unsupported);
    }
    out.more = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM steps WHERE idx>?1 AND idx<=?2)",
            [high.unwrap_or(-1), right],
            |r| r.get(0),
        )
        .map_err(sql)?;
    out.next = next;
    out.bytes_read = batch.bytes_read;
    Ok(out)
}
