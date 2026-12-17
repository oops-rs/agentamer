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
    Leaf(u32),
    Branch(Vec<u32>),
    Overflow,
}

pub(super) struct Tree {
    nodes: HashMap<u32, Node>,
    rows: u64,
    schema: i64,
    usable: u64,
    overflow: bool,
}

fn schema(tx: &Connection) -> Option<i64> {
    tx.query_row("PRAGMA schema_version", [], |r| r.get(0)).ok()
}

impl Tree {
    // dbstat visits parents before children in key order. The path only
    // supplies depth. Never depend on physical page numbers being monotonic.
    pub fn load(tx: &Connection) -> Option<Self> {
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
        let mut query = tx
            .prepare(
                "SELECT pageno,pagetype,ncell,path,payload+unused
             FROM dbstat('main') WHERE name='steps' ORDER BY path",
            )
            .ok()?;
        let mut usable = 4096 - 255;
        let mut overflow = false;
        let mut data = query.query([]).ok()?;
        let mut nodes = HashMap::new();
        let mut parents = Vec::new();
        let mut rows = 0;
        while let Some(row) = data.next().ok()? {
            if nodes.len() >= MAX {
                return None;
            }
            let id = row.get(0).ok()?;
            let kind = row.get_ref(1).ok()?.as_str().ok()?;
            let n: u32 = row.get(2).ok()?;
            let bytes = u64::from(row.get::<_, u32>(4).ok()?);
            if kind == "overflow" {
                // Overflow pages start with a four-byte next pointer.
                usable = bytes + 4;
                overflow = true;
                nodes.insert(id, Node::Overflow);
                continue;
            }
            let path = row.get_ref(3).ok()?.as_str().ok()?;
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
                    if !overflow {
                        usable = usable.max(bytes + 8 + 4 * u64::from(n));
                    }
                    rows += u64::from(n);
                    Node::Leaf(n)
                }
                "internal" => {
                    parents.push(id);
                    Node::Branch(Vec::new())
                }
                _ => return None,
            };
            nodes.insert(id, node);
        }
        if !(3841..=4096).contains(&usable) {
            return None;
        }
        (!nodes.is_empty()).then_some(Self {
            usable,
            overflow,
            nodes,
            rows,
            schema: schema(tx)?,
        })
    }

    // Only optimize a previously drained tree. Every old child must still
    // be reachable in its original position. Splits that redistribute old
    // children, freed pages, changed overflow pages and DDL take the scan.
    pub fn changed(
        &mut self,
        tx: &Connection,
        source: &Source,
        old: Stamp,
        new: Stamp,
        state: &AgyFollow,
    ) -> Option<Vec<i64>> {
        let high = state.high?;
        if schema(tx)? != self.schema
            || self.rows != state.settled.0.checked_add(state.tracked.len() as u64)?
        {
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
        let before = self.rows;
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
                    if let Some(Node::Leaf(count)) = previous {
                        self.rows = self.rows.checked_sub(u64::from(count))?;
                    }
                    self.rows += n as u64;
                    for i in 0..n {
                        let mut offset = u16_at(page, 8 + 2 * i)?;
                        let size = varint(page, &mut offset)?;
                        keys.push(i64::try_from(varint(page, &mut offset)?).ok()?);
                        // step_format can live on an overflow page. Follow
                        // newly written chains only when usable is exact.
                        if size > self.usable - 35 {
                            if !self.overflow {
                                return None;
                            }
                            let min = (self.usable - 12) * 32 / 255 - 23;
                            let local = min + (size - min) % (self.usable - 4);
                            let local = if local > self.usable - 35 { min } else { local };
                            let mut next = word(page, offset + local as usize)?;
                            while next != 0 {
                                if self.nodes.contains_key(&next) {
                                    break;
                                }
                                if next == id || !added.insert(next) {
                                    return None;
                                }
                                self.nodes.insert(next, Node::Overflow);
                                next = word(&**pages.get(&next)?, 0)?;
                            }
                        }
                        if keys.len() > MAX {
                            return None;
                        }
                    }
                    Node::Leaf(n as u32)
                }
                _ => return None,
            };
            self.nodes.insert(id, node);
            if self.nodes.len() > MAX {
                return None;
            }
        }
        if self.rows.checked_sub(before)? != keys.iter().filter(|&&k| k > high).count() as u64 {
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
        let mut tree = Tree::load(&db).expect("tree");
        assert_eq!(tree.rows, 2000);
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
    }
}
