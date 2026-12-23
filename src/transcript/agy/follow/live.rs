//! Optional, single-use accelerator. SQLite still reads and interprets all
//! records. WAL frames tell us which keys need checking, never their values.
use super::*;
use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

// Bound auxiliary memory, even for unexpectedly large databases.
pub(super) const MAX: usize = 262_144;
const MAX_FRAMES: u32 = 4096;

#[derive(Default, Clone)]
pub(super) struct Live(Arc<Mutex<Option<Cache>>>);

impl Live {
    pub(super) fn take(&self) -> Option<Cache> {
        self.0.lock().ok()?.take()
    }
    pub(super) fn save(cache: Cache) -> Self {
        Self(Arc::new(Mutex::new(Some(cache))))
    }
}

#[derive(Default)]
pub(super) struct Cache {
    pub db: Option<Connection>,
    pub files: Option<Files>,
    pub version: Option<i64>,
    pub stamp: Option<Stamp>,
    pub tree: Option<Tree>,
    pub attempted: bool,
    shapes: HashMap<i64, Sum>,
}

impl Cache {
    pub fn remember(&mut self, row: &Seen) {
        if self.shapes.len() < MAX {
            let mut sum = Sum::default();
            sum.add(row);
            self.shapes.insert(row.idx, sum);
        }
    }
    pub fn matches(&self, row: &Seen) -> bool {
        let mut sum = Sum::default();
        sum.add(row);
        self.shapes.get(&row.idx) == Some(&sum)
    }
    pub fn complete(&self, state: &AgyFollow) -> bool {
        self.shapes.len() as u64 == state.settled.0
    }
}

pub(super) fn version(db: &Connection) -> Option<i64> {
    db.query_row("PRAGMA data_version", [], |r| r.get(0)).ok()
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub(super) struct Stamp {
    header: [u8; 32],
    frames: u32,
}

fn wal(source: &Source) -> Option<fs::File> {
    let mut path = source.path.as_os_str().to_owned();
    path.push("-wal");
    if !fs::symlink_metadata(&path).ok()?.is_file() {
        return None;
    }
    fs::File::open(path).ok()
}

// data_version only describes changes seen by SQLite. Do not reuse
// cached pages after a main-file rewrite or a change of WAL epoch.
#[derive(PartialEq, Eq)]
pub(super) struct Files {
    size: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    changed: (i64, i64),
    wal: Option<[u8; 32]>,
}

pub(super) fn files(source: &Source) -> Option<Files> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt;
    let meta = fs::metadata(&source.path).ok()?;
    let header = wal(source).and_then(|mut file| {
        let mut bytes = [0; 32];
        file.read_exact(&mut bytes).ok()?;
        Some(bytes)
    });
    Some(Files {
        size: meta.len(),
        modified: meta.modified().ok()?,
        #[cfg(unix)]
        changed: (meta.ctime(), meta.ctime_nsec()),
        wal: header,
    })
}

fn word(buf: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(buf.get(at..at + 4)?.try_into().ok()?))
}

// Run on a separate read-only connection immediately before and after
// establishing the snapshot. NOOP reports the committed frame count without
// checkpointing. File length alone includes rolled-back and preallocated frames.
pub(super) fn stamp(probe: &Connection, source: &Source) -> Option<Stamp> {
    if rusqlite::version_number() < 3_051_000 {
        return None;
    }
    let mut file = wal(source)?;
    let mut header = [0; 32];
    file.read_exact(&mut header).ok()?;
    let (busy, frames): (bool, u32) = probe
        .query_row("PRAGMA main.wal_checkpoint(NOOP)", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .ok()?;
    let mut check = [0; 32];
    file.rewind().ok()?;
    file.read_exact(&mut check).ok()?;
    if check != header {
        return None;
    }
    (!busy && frames > 0 && word(&header, 8)? == 4096).then_some(Stamp { header, frames })
}

impl Stamp {
    fn delta(self, source: &Source, old: Stamp) -> Option<HashMap<u32, Box<[u8; 4096]>>> {
        if old.header != self.header || self.frames.checked_sub(old.frames)? > MAX_FRAMES {
            return None;
        }
        let mut file = wal(source)?;
        file.seek(SeekFrom::Start(32 + u64::from(old.frames) * 4120))
            .ok()?;
        let mut pages = HashMap::new();
        for frame in old.frames..self.frames {
            let mut head = [0; 24];
            file.read_exact(&mut head).ok()?;
            if head[8..16] != self.header[16..24]
                || (frame + 1 == self.frames && word(&head, 4)? == 0)
            {
                return None;
            }
            let mut page = Box::new([0; 4096]);
            file.read_exact(&mut *page).ok()?;
            pages.insert(word(&head, 0)?, page);
        }
        Some(pages)
    }
}

enum Node {
    // Step indexes in the leaf, so a rewrite can be compared by key.
    Leaf(Vec<i64>),
    Branch(Vec<u32>),
}

pub(super) struct Tree {
    nodes: HashMap<u32, Node>,
    schema: i64,
    usable: u64,
    // Each chain is keyed by SQLite rowid, not the mutable leaf or cell slot.
    chains: HashMap<i64, Vec<u32>>,
    owners: HashMap<u32, i64>,
    exact_usable: bool,
}

fn schema(tx: &Connection) -> Option<i64> {
    tx.query_row("PRAGMA schema_version", [], |r| r.get(0)).ok()
}

impl Tree {
    // Exclude overflow pages. The shape scan reads SQLite record headers.
    pub fn pages(&self) -> usize {
        self.nodes.len()
    }

    // dbstat paths order the tree by key, including each cell’s overflow chain.
    // Steps above `high` are unread: only their indexes are needed here.
    pub fn load(
        tx: &Connection,
        cache: &Cache,
        tracked: &[(i64, [u8; 16])],
        high: Option<i64>,
    ) -> Option<Self> {
        // INTEGER PRIMARY KEY DESC can have a separate index. Only an
        // actual rowid alias permits interpreting cell keys as step indexes.
        let alias: bool = tx
            .query_row(
                "SELECT NOT EXISTS(SELECT 1 FROM pragma_index_list('steps') WHERE origin='pk')
             AND NOT EXISTS(SELECT 1 FROM pragma_table_xinfo('steps') WHERE hidden<>0)",
                [],
                |r| r.get(0),
            )
            .ok()?;
        if !alias {
            return None;
        }
        // dbstat lists cells in key order without naming them. Match each
        // cell's rank to the consumed and unread keys.
        let mut keys: Vec<i64> = cache
            .shapes
            .keys()
            .copied()
            .chain(tracked.iter().map(|t| t.0))
            .collect();
        {
            let mut unread = tx
                .prepare("SELECT idx FROM steps WHERE idx>?1 LIMIT ?2")
                .ok()?;
            let mut rows = unread.query([high.unwrap_or(-1), MAX as i64 + 1]).ok()?;
            while let Some(row) = rows.next().ok()? {
                keys.push(row.get(0).ok()?);
            }
        }
        if keys.len() > MAX + TRACKED {
            return None;
        }
        keys.sort_unstable();
        let mut query = tx
            .prepare(
                "SELECT pageno,pagetype,ncell,path,payload+unused
             FROM dbstat('main') WHERE name='steps' ORDER BY path",
            )
            .ok()?;
        let mut usable = 4096 - 255;
        let mut chains = HashMap::<i64, Vec<u32>>::new();
        let mut owners = HashMap::new();
        let mut leaf_start = 0usize;
        let mut leaf_path = String::new();
        let mut data = query.query([]).ok()?;
        let mut nodes = HashMap::new();
        let mut parents = Vec::new();
        let mut rows = 0usize;
        while let Some(row) = data.next().ok()? {
            if nodes.len() + owners.len() >= MAX {
                return None;
            }
            let id = row.get(0).ok()?;
            let kind = row.get_ref(1).ok()?.as_str().ok()?;
            let n: u32 = row.get(2).ok()?;
            let bytes = u64::from(row.get::<_, u32>(4).ok()?);
            let path = row.get_ref(3).ok()?.as_str().ok()?;
            if kind == "overflow" {
                // dbstat appends <cell hex>+<chain ordinal hex> to the
                // leaf path.
                let (slot, ordinal) = path.strip_prefix(&leaf_path)?.split_once('+')?;
                let rank = leaf_start.checked_add(usize::from_str_radix(slot, 16).ok()?)?;
                if rank >= rows {
                    return None;
                }
                let key = *keys.get(rank)?;
                let chain = chains.entry(key).or_default();
                if chain.len() != usize::from_str_radix(ordinal, 16).ok()?
                    || owners.insert(id, key).is_some()
                {
                    return None;
                }
                chain.push(id);
                usable = bytes + 4;
                continue;
            }
            let depth = path.matches('/').count().checked_sub(1)?;
            parents.truncate(depth);
            if parents.len() != depth {
                return None;
            }
            if let Some(parent) = parents.last() {
                let Node::Branch(children) = nodes.get_mut(parent)? else {
                    return None;
                };
                children.push(id);
            }
            let node = match kind {
                "leaf" => {
                    // A lower bound including the leaf header, cell pointers
                    // and at least one byte each for length and rowid.
                    leaf_start = rows;
                    leaf_path.clear();
                    leaf_path.push_str(path);
                    if owners.is_empty() {
                        usable = usable.max(bytes + 8 + 4 * u64::from(n));
                    }
                    rows = rows.checked_add(n as usize)?;
                    Node::Leaf(keys.get(leaf_start..rows)?.to_vec())
                }
                "internal" => {
                    parents.push(id);
                    Node::Branch(Vec::new())
                }
                _ => return None,
            };
            nodes.insert(id, node);
        }
        if !(3841..=4096).contains(&usable) || keys.len() != rows {
            return None;
        }
        (!nodes.is_empty()).then_some(Self {
            usable,
            exact_usable: !owners.is_empty() || usable == 4096,
            owners,
            chains,
            nodes,
            schema: schema(tx)?,
        })
    }

    // Resolve all affected chains as a set. SQLite may reuse a freed page
    // for a different row (or a new leaf) in the very same commit.
    fn update_chains(
        &mut self,
        pages: &HashMap<u32, Box<[u8; 4096]>>,
        mut roots: HashMap<i64, u32>,
        keys: &mut Vec<i64>,
    ) -> Option<()> {
        for id in pages.keys() {
            if let Some(&key) = self.owners.get(id)
                && let std::collections::hash_map::Entry::Vacant(slot) = roots.entry(key)
            {
                // The leaf is unchanged, but a trailing column such as
                // step_format can be edited entirely in overflow storage.
                slot.insert(*self.chains.get(&key)?.first()?);
                keys.push(key);
            }
        }
        let mut old_links = HashMap::new();
        for key in roots.keys() {
            if let Some(chain) = self.chains.remove(key) {
                let mut next = 0;
                for id in chain.into_iter().rev() {
                    if self.owners.remove(&id) != Some(*key) {
                        return None;
                    }
                    old_links.insert(id, next);
                    next = id;
                }
            }
        }
        for (key, mut id) in roots {
            if id == 0 {
                continue;
            }
            let mut chain = Vec::new();
            while id != 0 {
                if self.nodes.contains_key(&id)
                    || self.owners.len() + self.nodes.len() >= MAX
                    || self.owners.insert(id, key).is_some()
                {
                    return None;
                }
                chain.push(id);
                id = match pages.get(&id) {
                    Some(page) => word(&**page, 0)?,
                    None => *old_links.get(&id)?,
                };
            }
            self.chains.insert(key, chain);
        }
        Some(())
    }

    // Steps above the consumed edge may exist and change freely. Every
    // consumed key must stay in the rewritten leaves. Every old child must still
    // be reachable in its original position. Splits that redistribute old
    // children, missing links and DDL take the scan.
    pub fn changed(
        &mut self,
        tx: &Connection,
        source: &Source,
        old: Stamp,
        new: Stamp,
        state: &AgyFollow,
    ) -> Option<Vec<i64>> {
        let high = state.high?;
        if schema(tx)? != self.schema {
            return None;
        }
        let pages = new.delta(source, old)?;
        let mut todo: Vec<_> = pages
            .keys()
            .copied()
            .filter(|id| self.nodes.contains_key(id))
            .collect();
        let mut keys = Vec::new();
        let mut added = HashSet::new();
        let mut consumed = 0usize;
        let mut roots = HashMap::new();
        while let Some(id) = todo.pop() {
            let page = &**pages.get(&id)?;
            let old = self.nodes.remove(&id);
            let n = u16_at(page, 3)?;
            let node = match (page[0], old) {
                (5, Some(Node::Branch(mut children))) => {
                    for i in 0..=n {
                        let child = if i == n {
                            word(page, 8)?
                        } else {
                            word(page, u16_at(page, 12 + 2 * i)?)?
                        };
                        if let Some(prev) = children.get(i) {
                            if *prev != child {
                                return None;
                            }
                        } else {
                            if self.nodes.contains_key(&child)
                                || !added.insert(child)
                                || child == id
                            {
                                return None;
                            }
                            todo.push(child);
                            children.push(child);
                        }
                    }
                    if children.len() != n + 1 {
                        return None;
                    }
                    Node::Branch(children)
                }
                (13, previous @ (Some(Node::Leaf(_)) | None)) => {
                    if let Some(Node::Leaf(old)) = previous {
                        consumed += old.iter().filter(|&&k| k <= high).count();
                    }
                    let mut leaf = Vec::with_capacity(n);
                    for i in 0..n {
                        let mut offset = u16_at(page, 8 + 2 * i)?;
                        let size = varint(page, &mut offset)?;
                        let key = i64::try_from(varint(page, &mut offset)?).ok()?;
                        keys.push(key);
                        leaf.push(key);
                        // step_format can live on an overflow page. Follow
                        // newly written chains only when usable is exact.
                        if size > self.usable - 35 {
                            if !self.exact_usable {
                                return None;
                            }
                            let min = (self.usable - 12) * 32 / 255 - 23;
                            let local = min + (size - min) % (self.usable - 4);
                            let local = if local > self.usable - 35 { min } else { local };
                            let first = word(page, offset + local as usize)?;
                            if first == 0 {
                                return None;
                            }
                            roots.insert(key, first);
                        } else if self.chains.contains_key(&key) {
                            roots.insert(key, 0);
                        }
                        if keys.len() > MAX {
                            return None;
                        }
                    }
                    Node::Leaf(leaf)
                }
                _ => return None,
            };
            self.nodes.insert(id, node);
            if self.nodes.len() > MAX {
                return None;
            }
        }
        if keys.iter().filter(|&&k| k <= high).count() != consumed {
            return None;
        }
        self.update_chains(&pages, roots, &mut keys)?;
        if self.nodes.len() + self.owners.len() > MAX {
            return None;
        }
        keys.retain(|&k| k <= high);
        Some(keys)
    }
}

fn u16_at(buf: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_be_bytes(buf.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn varint(buf: &[u8], at: &mut usize) -> Option<u64> {
    let mut n = 0;
    for i in 0..9 {
        let byte = *buf.get(*at)?;
        *at += 1;
        if i == 8 {
            return Some(n << 8 | u64::from(byte));
        }
        n = n << 7 | u64::from(byte & 127);
        if byte < 128 {
            return Some(n);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pending_overflow_chains_follow_cell_ownership() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("overflow.db");
        let db = Connection::open(&path).unwrap();
        db.execute_batch(include_str!("../../../../tests/agy_schema.sql"))
            .unwrap();
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA wal_autocheckpoint=0;
             WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<199)
             INSERT INTO steps(idx,step_type,status,step_format,step_payload)
             SELECT 3*i,15,CASE WHEN i<180 THEN 3 ELSE 1 END,0,
                    zeroblob(CASE WHEN i<180 THEN 3912 ELSE 9000 END) FROM n;",
        )
        .unwrap();
        let source = Source::agy_database(path);
        let probe = open(&source, Limits::default()).unwrap();
        let mut cache = Cache::default();
        for i in 0..180 {
            cache.shapes.insert(3 * i, Sum::default());
        }
        let mut state = AgyFollow {
            high: Some(597),
            tracked: (180..200).map(|i| (3 * i, [0; 16])).collect(),
            ..Default::default()
        };
        state.settled.0 = 180;
        let mut tree = Tree::load(&db, &cache, &state.tracked, state.high).unwrap();
        assert_eq!(tree.owners.len(), 40);
        let mut old = stamp(&probe, &source).unwrap();
        let mut scans = 0;
        for size in [13000, 6000, 9000, 13000, 6000] {
            for key in (180..200).map(|i| i * 3) {
                db.execute(
                    "UPDATE steps SET step_payload=zeroblob(?1) WHERE idx=?2",
                    [size, key],
                )
                .unwrap();
                let new = stamp(&probe, &source).unwrap();
                let fresh = Tree::load(&db, &cache, &state.tracked, state.high).unwrap();
                match tree.changed(&db, &source, old, new, &state) {
                    Some(keys) => {
                        assert!(keys.contains(&key));
                        assert_eq!(tree.chains, fresh.chains);
                        assert_eq!(tree.owners, fresh.owners);
                    }
                    None => {
                        scans += 1;
                        tree = fresh;
                    }
                }
                old = new;
            }
        }
        assert!(scans < 25, "{scans} full scans in 100 polls");
        // The trailing format can change without rewriting the cell.
        db.execute_batch("UPDATE steps SET step_format=3 WHERE idx=570")
            .unwrap();
        let new = stamp(&probe, &source).unwrap();
        assert!(
            tree.changed(&db, &source, old, new, &state)
                .unwrap()
                .contains(&570)
        );
    }

    #[test]
    fn wal_append_and_historical_update() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("test.db");
        let w = Connection::open(&path).unwrap();
        w.execute_batch(include_str!("../../../../tests/agy_schema.sql"))
            .unwrap();
        w.execute_batch(
            "PRAGMA journal_mode=WAL;
             PRAGMA wal_autocheckpoint=0;
             WITH RECURSIVE n(i) AS (VALUES(0) UNION ALL SELECT i+1 FROM n WHERE i<1999)
             INSERT INTO steps(idx,step_type,status,step_format,step_payload)
             SELECT i,15,3,0,zeroblob(3912) FROM n;",
        )
        .unwrap();
        let s = Source::agy_database(path);
        let probe = open(&s, Limits::default()).unwrap();
        let mut db = open(&s, Limits::default()).unwrap();
        let first = stamp(&probe, &s).expect("WAL marker");
        let mut tree = Tree::load(&db, &Cache::default(), &[], None).expect("tree");
        let mut state = AgyFollow {
            high: Some(1999),
            ..Default::default()
        };
        state.settled.0 = 2000;
        w.execute_batch(
            "INSERT INTO steps(idx,step_type,status,step_format,step_payload)
             VALUES(2000,15,3,0,zeroblob(3912));",
        )
        .unwrap();
        let second = stamp(&probe, &s).unwrap();
        let tx = db.transaction().unwrap();
        assert!(tree.changed(&tx, &s, first, second, &state).is_some());
        tx.rollback().unwrap();
        state.high = Some(2000);
        state.settled.0 += 1;
        w.execute_batch("update steps set status=5 where idx=123")
            .unwrap();
        let third = stamp(&probe, &s).unwrap();
        assert_eq!(
            tree.changed(&db, &s, second, third, &state),
            Some(vec![123])
        );
        // Unread steps no longer force a scan. A consumed deletion does.
        state.high = Some(1000);
        w.execute_batch("INSERT INTO steps(idx,step_type,status) VALUES(2001,15,3)")
            .unwrap();
        let fourth = stamp(&probe, &s).unwrap();
        assert_eq!(tree.changed(&db, &s, third, fourth, &state), Some(vec![]));
        w.execute_batch(
            "DELETE FROM steps WHERE idx=123;
             INSERT INTO steps(idx,step_type,status) VALUES(2002,15,3)",
        )
        .unwrap();
        let fifth = stamp(&probe, &s).unwrap();
        assert_eq!(tree.changed(&db, &s, fourth, fifth, &state), None);
    }
}
