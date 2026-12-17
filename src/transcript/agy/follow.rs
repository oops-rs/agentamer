//! Follow one agy database forward. Pending steps and the last W steps are
//! reread by index and returned again when their row changes. Every other
//! consumed step adds only its shape to a running sum, checked against
//! changed rows or a full scan of SQLite record headers.
mod live;
use super::pages::{pending, project};
use super::*;

// Pending steps are normally one or two in-flight rows. Older ones beyond
// this count or the byte budget are summed instead.
const TRACKED: usize = 256;
// Forces the first poll after joining to return the tracked steps.
const STALE: [u8; 16] = [0; 16];

/// Continuation for [`ContentReader::poll_agy`](crate::transcript::ContentReader::poll_agy).
/// Start with `Default` to read from the first step, or join after a step
/// with [`ContentReader::agy_follow`](crate::transcript::ContentReader::agy_follow).
/// Opaque, like `ContentCursor`. Keep it private and bound to its source.
/// A live continuation can retain a read-only connection and page cache,
/// never an open transaction. Serialization omits this acceleration state.
/// Clones share this cache. In WAL mode its shared lock can defer checkpoint
/// on close and sidecar removal, block journal-mode changes and retain a
/// deleted file or prevent rename/deletion. Budget for three file handles,
/// shared memory and about 2 MiB of SQLite page cache per active database.
/// A WAL rebuild can temporarily request up to 2,592 4 KiB cache pages.
/// Call [`release_cache`](Self::release_cache) when a watcher goes idle.
/// After release, restart or WAL rollover, validation can scan all prior step shapes.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct AgyFollow {
    binding: Option<[u8; 32]>,
    identity: Option<(String, String)>,
    high: Option<i64>,
    // Ascending indexes and row digests of pending and recent steps.
    tracked: Vec<(i64, [u8; 16])>,
    settled: Sum,
    #[serde(skip)]
    live: live::Live,
}

impl AgyFollow {
    /// Highest step index consumed so far.
    pub fn step(&self) -> Option<u64> {
        self.high.and_then(|idx| u64::try_from(idx).ok())
    }
    /// Release the idle connection and validation cache shared by all
    /// clones of this continuation. The checkpoint remains usable. A poll
    /// already in progress owns its connection until it fails or returns a
    /// new continuation with a separate cache.
    pub fn release_cache(&self) {
        drop(self.live.take());
    }

    fn fresh(&self) -> bool {
        self.high.is_none()
            && self.identity.is_none()
            && self.tracked.is_empty()
            && self.settled == Sum::default()
    }
    // Only a default follow may lack a binding.
    pub(in crate::transcript) fn check(&self, binding: [u8; 32]) -> Result<(), Error> {
        match self.binding {
            Some(b) if b != binding => Err(Error::Reset),
            None if !self.fresh() => Err(Error::InvalidCursor),
            _ => Ok(()),
        }
    }
    pub(in crate::transcript) fn seal(&mut self, binding: [u8; 32]) {
        self.binding = Some(binding);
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
    fn add(&mut self, row: &Seen) {
        fn mix(mut z: u64) -> u64 {
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }
        let (mut a, mut b) = (0x9e37_79b9_7f4a_7c15_u64, 0x6a09_e667_f3bc_c909_u64);
        for n in [row.idx, row.kind, row.status, row.format, row.payload] {
            a = mix(a ^ n as u64);
            b = mix(b.rotate_left(29).wrapping_add(n as u64));
        }
        self.0 += 1;
        self.1[0] = self.1[0].wrapping_add(a);
        self.1[1] = self.1[1].wrapping_add(b);
    }
}

// What a poll keeps of a row once projected: never its blobs.
struct Seen {
    idx: i64,
    kind: i64,
    status: i64,
    format: i64,
    // Payload length, or -1 for NULL.
    payload: i64,
    // Metadata plus payload length, for the tracked byte budget.
    size: u64,
    mark: [u8; 16],
}

// The shape is index, type, status, format and payload length. Metadata
// and the side columns are excluded: agy rewrites whole rows and fills
// timing, usage and credit metadata around completion.
fn shapes(tx: &Connection, low: i64, high: i64, mut each: impl FnMut(Seen)) -> Result<(), Error> {
    let mut query = tx
        .prepare(
            "SELECT idx,step_type,status,step_format,coalesce(length(step_payload),-1),
             coalesce(length(metadata),0)+coalesce(length(step_payload),0)
             FROM steps WHERE idx>=?1 AND idx<=?2 ORDER BY idx",
        )
        .map_err(sql)?;
    let mut rows = query.query([low, high]).map_err(sql)?;
    while let Some(row) = rows.next().map_err(sql)? {
        each(Seen {
            idx: row.get(0).map_err(sql)?,
            kind: row.get(1).map_err(sql)?,
            status: row.get(2).map_err(sql)?,
            format: row.get(3).map_err(sql)?,
            payload: row.get(4).map_err(sql)?,
            size: row.get::<_, i64>(5).map_err(sql)?.max(0) as u64,
            mark: STALE,
        });
    }
    Ok(())
}

// Keep the last W rows and the newest pending rows within the count and
// byte budgets. Sum everything else, including unknown statuses: status
// is part of the shape, so a later change still returns Reset.
fn settle(
    rows: Vec<Seen>,
    width: usize,
    budget: u64,
    sum: &mut Sum,
    cache: Option<&mut live::Cache>,
) -> Vec<(i64, [u8; 16])> {
    let mut cache = cache;
    let recent = rows.len().saturating_sub(width);
    let (mut count, mut bytes) = (rows.len() - recent, 0u64);
    let mut keep = vec![false; rows.len()];
    for (i, row) in rows.iter().enumerate().rev() {
        keep[i] = i >= recent
            || (pending(row.status) == Some(true)
                && count < TRACKED
                && bytes.saturating_add(row.size) <= budget
                && {
                    count += 1;
                    bytes += row.size;
                    true
                });
    }
    let mut tracked = Vec::new();
    for (row, keep) in rows.into_iter().zip(keep) {
        if keep {
            tracked.push((row.idx, row.mark));
        } else {
            if let Some(c) = cache.as_deref_mut() {
                c.remember(&row);
            }
            sum.add(&row);
        }
    }
    tracked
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
    // Sum settled rows as they stream past the last W. Hold pending ones.
    let mut held = Vec::new();
    let mut recent = VecDeque::new();
    let mut settled = Sum::default();
    shapes(&tx, 0, high, |row| {
        recent.push_back(row);
        if recent.len() > source.step_window
            && let Some(old) = recent.pop_front()
        {
            if pending(old.status) == Some(true) {
                held.push(old);
            } else {
                settled.add(&old);
            }
        }
    })?;
    held.extend(recent);
    follow.tracked = settle(
        held,
        source.step_window,
        limits.bytes as u64,
        &mut settled,
        None,
    );
    follow.settled = settled;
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
        || state.high.is_some_and(|h| h < 0)
        || (state.high.is_none() && state.settled != Sum::default())
        || !state.tracked.windows(2).all(|w| w[0].0 < w[1].0)
        || state.tracked.first().is_some_and(|t| t.0 < 0)
        || state.tracked.last().is_some_and(|t| Some(t.0) > state.high)
    {
        return Err(Error::InvalidCursor);
    }
    let right = through.map_or(i64::MAX, |t| i64::try_from(t).unwrap_or(i64::MAX));
    // Open afresh to enforce all source, sidecar and limit checks. Use the
    // previous connection only for a comparable data_version, never an
    // open transaction between calls. Clones and retries may lose the
    // accelerator and must work identically with a full scan.
    let mut cache = state.live.take().unwrap_or_default();
    // Retain only a size estimate across invalidation, never old evidence.
    let rebuild_pages = cache.tree.as_ref().map(live::Tree::pages);
    let probe = open(source, limits)?;
    let files = live::files(source);
    if files.is_none() || cache.files != files {
        cache = live::Cache::default();
    }
    let mut db = match cache.db.take() {
        Some(db) => db,
        None => open(source, limits)?,
    };
    // Avoid a second SQLite snapshot probe on idle and catch-up calls.
    // A writer racing this preliminary check still changes the version
    // inside the transaction and forces a scan.
    let likely_idle = cache.version.is_some() && cache.version == live::version(&db);
    let before = if likely_idle {
        None
    } else {
        live::stamp(&probe, source)
    };
    let tx = db.transaction().map_err(sql)?;
    let id = root(&tx, source)?;
    if state.identity.as_ref().is_some_and(|old| old != &id) {
        return Err(Error::Reset);
    }
    let version = live::version(&tx);
    let unchanged = version.is_some() && version == cache.version;
    let stamp = if unchanged {
        cache.stamp
    } else {
        before.filter(|s| Some(*s) == live::stamp(&probe, source))
    };
    let mut restore_cache = None;
    if !unchanged {
        let changed = match (cache.stamp, stamp) {
            (Some(old), Some(new)) if old != new && cache.complete(state) => cache
                .tree
                .as_mut()
                .and_then(|tree| tree.changed(&tx, source, old, new, state)),
            _ => None,
        };
        // A fully checkpointed reader can hold a main-file read lock
        // while a writer recycles the WAL. Reject an unstable delta.
        if let Some(keys) = changed.filter(|_| stamp == live::stamp(&probe, source)) {
            // The row count proof excludes deletions. Every rewritten key
            // inside the old edge must also have existed with this shape.
            for idx in keys {
                if state.tracked.binary_search_by_key(&idx, |t| t.0).is_err() {
                    let mut same = false;
                    shapes(&tx, idx, idx, |row| same = cache.matches(&row))?;
                    if !same {
                        return Err(Error::Reset);
                    }
                }
            }
        } else if let Some(high) = state.high {
            // After rollover we must verify the entire prefix. Keep the
            // pages hot for dbstat only when the working set can fit.
            if stamp.is_some()
                && through.is_none()
                && let Some(pages @ 512..=2560) = rebuild_pages
            {
                let previous: Result<i64, _> = tx.query_row("PRAGMA cache_size", [], |r| r.get(0));
                if let Ok(old) = previous
                    && tx
                        .pragma_update(None, "cache_size", pages as i64 + 32)
                        .is_ok()
                {
                    restore_cache = Some(old);
                }
            }
            cache = live::Cache::default();
            let mut sum = Sum::default();
            let mut tracked = state.tracked.iter().map(|t| t.0).peekable();
            shapes(&tx, 0, high, |row| {
                while tracked.next_if(|&t| t < row.idx).is_some() {}
                if tracked.next_if_eq(&row.idx).is_none() {
                    cache.remember(&row);
                    sum.add(&row);
                }
            })?;
            if sum != state.settled {
                return Err(Error::Reset);
            }
        }
    }
    cache.version = version;
    cache.stamp = stamp;
    let mut batch = Batch::default();
    let mut out = AgyChanges::default();
    let record_bytes = limits.record_bytes as i64;
    let seen = |row: &Record| Seen {
        idx: row.idx,
        kind: row.kind,
        status: row.status,
        format: row.format,
        payload: row.payload.unwrap_or(-1),
        size: row.length.unwrap_or_default().max(0) as u64,
        mark: row.mark().1,
    };
    // Keep only what the next state needs. Blobs are dropped per row.
    let mut rows = Vec::with_capacity(state.tracked.len());
    {
        let mut point = tx.prepare(&format!("{STEPS} WHERE idx=?1")).map_err(sql)?;
        for &(idx, mark) in &state.tracked {
            let mut found = point.query([idx, record_bytes]).map_err(sql)?;
            let row = next(&mut found, limits, &mut batch)?.ok_or(Error::Reset)?;
            let row_seen = seen(&row);
            if row_seen.mark != mark {
                let (first, second) = project(&row, &id.0, source);
                out.records.push(first);
                out.records.extend(second);
            }
            rows.push(row_seen);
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
            rows.push(seen(&row));
            if blocks >= super::super::content::PAGE_BLOCKS {
                break;
            }
        }
    }
    // Rows ascend. Steps at or below the old edge that are not in `rows`
    // are already summed, and none of them is among the last W.
    let mut settled = state.settled;
    let tracked = settle(
        rows,
        source.step_window,
        limits.bytes as u64,
        &mut settled,
        Some(&mut cache),
    );
    out.more = tx
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM steps WHERE idx>?1 AND idx<=?2)",
            [high.unwrap_or(-1), right],
            |r| r.get(0),
        )
        .map_err(sql)?;
    if !out.more
        && stamp.is_some()
        && !cache.attempted
        && settled.0 <= live::MAX as u64
        && (right == i64::MAX
            || !tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM steps WHERE idx>?1)",
                    [right],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(sql)?)
    {
        cache.attempted = true;
        cache.tree = live::Tree::load(&tx, &cache, &tracked);
    }
    tx.rollback().map_err(sql)?;
    if let Some(previous) = restore_cache {
        db.pragma_update(None, "cache_size", previous)
            .map_err(sql)?;
    }
    cache.files = files;
    cache.db = Some(db);
    out.next = AgyFollow {
        live: live::Live::save(cache),
        binding: None,
        identity: Some(id),
        high,
        tracked,
        settled,
    };
    out.bytes_read = batch.bytes_read;
    Ok(out)
}
