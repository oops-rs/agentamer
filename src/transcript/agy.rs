//! Short, read-only SQLite snapshots. The two indexes are independent.
#[cfg(feature = "transcript-content")]
mod follow;
#[cfg(feature = "transcript-content")]
mod pages;
#[cfg(feature = "transcript-content")]
pub use follow::{AgyChanges, AgyFollow};
#[cfg(feature = "transcript-content")]
pub(super) use follow::{follow, join};
#[cfg(feature = "transcript-content")]
pub(super) use pages::{ContentState, content_page, verify_steps};
mod decode;
mod proto;

use super::*;
use rusqlite::{Connection, ErrorCode, OpenFlags, Row, Rows, config::DbConfig, limits::Limit};
#[cfg(not(all(
    target_arch = "aarch64",
    target_endian = "little",
    any(target_os = "macos", target_os = "linux")
)))]
use sha2::{Digest, Sha256};
#[cfg(all(
    target_arch = "aarch64",
    target_endian = "little",
    any(target_os = "macos", target_os = "linux")
))]
use sha2_agy::{Digest, Sha256};
use std::{collections::VecDeque, fs, time::Duration};

#[derive(Default, Clone, Serialize, Deserialize)]
pub(super) struct State {
    identity: Option<(String, String)>,
    steps: Tail,
    anchor: Option<i64>,
    last_was_step: bool,
    generations: Tail,
    recent: VecDeque<([u8; 16], TokenUsage)>,
}

#[derive(Default, Clone, Serialize, Deserialize)]
struct Tail(VecDeque<(i64, [u8; 16])>);

impl Tail {
    fn high(&self) -> i64 {
        self.0.back().map_or(-1, |r| r.0)
    }
    fn push(&mut self, mark: (i64, [u8; 16]), width: usize) {
        if self.0.len() == width {
            self.0.pop_front();
        }
        self.0.push_back(mark);
    }
}

fn sql(error: rusqlite::Error) -> Error {
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Error::Busy,
        Some(ErrorCode::CannotOpen | ErrorCode::SystemIoFailure) => Error::Io,
        _ => Error::Unsupported,
    }
}

fn open(source: &Source, limits: Limits) -> Result<Connection, Error> {
    if limits.record_bytes > (64 << 20) / source.step_window {
        return Err(Error::InvalidLimits);
    }
    let path = &source.path;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| std::path::Path::new("."));
    let resolved = fs::canonicalize(parent)
        .map_err(|_| Error::Io)?
        .join(path.file_name().ok_or(Error::InvalidSource)?);
    for suffix in ["", "-shm", "-wal", "-journal"] {
        let mut name = resolved.clone().into_os_string();
        name.push(suffix);
        match fs::symlink_metadata(&name) {
            Ok(meta) if meta.is_file() => (),
            Err(e) if !suffix.is_empty() && e.kind() == std::io::ErrorKind::NotFound => (),
            _ => return Err(Error::InvalidSource),
        }
    }
    let db = Connection::open_with_flags(
        resolved,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(sql)?;
    db.busy_timeout(Duration::from_millis(25)).map_err(sql)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .map_err(sql)?;
    db.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)
        .map_err(sql)?;
    db.set_limit(Limit::SQLITE_LIMIT_LENGTH, 64 << 20)
        .map_err(sql)?;
    Ok(db)
}

/// IDs recorded in one agy conversation database. See [`Source::agy_lineage`].
#[derive(Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgyLineage {
    pub session: String,
    /// The conversation that started this sub-agent.
    pub parent: Option<String>,
    /// The first conversation of the chain, for a sub-agent.
    pub root: Option<String>,
}

pub(super) fn lineage(source: &Source) -> Result<AgyLineage, Error> {
    let db = open(source, Limits::default())?;
    let (lineage, _) = ancestry(&db)?;
    if source
        .expected
        .as_ref()
        .is_some_and(|s| *s != lineage.session)
    {
        return Err(Error::SessionMismatch);
    }
    Ok(lineage)
}

// A sub-agent is read only when the caller names its recorded parent.
fn identity(db: &Connection, source: &Source) -> Result<(String, String), Error> {
    let (lineage, trajectory) = ancestry(db)?;
    match (&source.parent, &lineage.parent) {
        (None, None) => {}
        (None, Some(_)) => return Err(Error::Unsupported),
        (Some(expected), Some(parent)) if expected == parent => {}
        (Some(_), _) => return Err(Error::SessionMismatch),
    }
    Ok((lineage.session, trajectory))
}

fn ancestry(db: &Connection) -> Result<(AgyLineage, String), Error> {
    // Require real tables and integer indexes before running range queries.
    let valid:bool = db.query_row(
        "SELECT (SELECT user_version FROM pragma_user_version)=1 AND
         (SELECT count(*) FROM pragma_table_list WHERE schema='main' AND type='table'
          AND name IN ('steps','gen_metadata','trajectory_meta','trajectory_metadata_blob','parent_references'))=5
         AND (SELECT count(*) FROM pragma_table_info('steps') WHERE pk>0)=1
         AND (SELECT count(*) FROM pragma_table_info('gen_metadata') WHERE pk>0)=1
         AND EXISTS(SELECT 1 FROM pragma_table_info('steps') WHERE name='idx' AND pk=1 AND type='INTEGER')
         AND EXISTS(SELECT 1 FROM pragma_table_info('gen_metadata') WHERE name='idx' AND pk=1 AND type='INTEGER')",[],|row|row.get(0)).map_err(sql)?;
    if !valid {
        return Err(Error::Unsupported);
    }
    let (root, trajectory, metadata): (String, String, Vec<u8>) = db
        .query_row(
            "SELECT cascade_id,trajectory_id,
          coalesce((SELECT data FROM trajectory_metadata_blob WHERE id='main'), X'')
         FROM trajectory_meta WHERE trajectory_type IN (1,4)
         AND NOT EXISTS(SELECT 1 FROM trajectory_metadata_blob WHERE id='main' AND (length(data)>1048576 OR typeof(data)!='blob'))
         AND length(cascade_id) BETWEEN 1 AND 512 AND length(trajectory_id) BETWEEN 1 AND 512
         AND NOT EXISTS(SELECT 1 FROM trajectory_meta LIMIT 1 OFFSET 1)
         AND NOT EXISTS(SELECT 1 FROM parent_references)
         AND NOT EXISTS(SELECT 1 FROM steps WHERE idx<0)
         AND NOT EXISTS(SELECT 1 FROM gen_metadata WHERE idx<0)",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .map_err(sql)?;
    let fields = proto::Fields::parse(&metadata).map_err(|_| Error::Unsupported)?;
    let id = |tag| -> Result<Option<String>, Error> {
        let id = fields.text(tag).map_err(|_| Error::Unsupported)?;
        Ok(id.filter(|id| !id.is_empty()).map(String::from))
    };
    let (parent, origin) = (id(5)?, id(6)?);
    // A root may name itself. A sub-agent must name both ancestors, and
    // neither can be the sub-agent.
    let consistent = match (&parent, &origin) {
        (None, origin) => origin.as_ref().is_none_or(|id| *id == root),
        (Some(parent), Some(origin)) => *parent != root && *origin != root,
        (Some(_), None) => false,
    };
    if !consistent
        || [
            Some(&root),
            Some(&trajectory),
            parent.as_ref(),
            origin.as_ref(),
        ]
        .into_iter()
        .flatten()
        .any(|s| {
            s.len() > 512
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        return Err(Error::Unsupported);
    }
    Ok((
        AgyLineage {
            session: root,
            root: origin.filter(|_| parent.is_some()),
            parent,
        },
        trajectory,
    ))
}

// Avoid materializing oversized blobs, even for rows being reconciled.
const STEPS: &str = "SELECT idx,step_type,status,step_format,
 coalesce(length(metadata),0)+length(step_payload) AS n,
 CASE WHEN coalesce(length(metadata),0)+length(step_payload)<=?2 THEN coalesce(metadata,X'') END,
 CASE WHEN coalesce(length(metadata),0)+length(step_payload)<=?2 THEN step_payload END,
 length(step_payload) FROM steps";
const GENERATIONS: &str = "SELECT idx,0,0,0,length(data),X'',CASE WHEN length(data)<=?2 THEN data END,0 FROM gen_metadata";

struct Record {
    idx: i64,
    kind: i64,
    status: i64,
    format: i64,
    length: Option<i64>,
    metadata: Vec<u8>,
    data: Vec<u8>,
    // Payload length alone, known even for a skipped oversized blob.
    #[cfg_attr(not(feature = "transcript-content"), allow(dead_code))]
    payload: Option<i64>,
    issue: Option<Diagnostic>,
}
impl Record {
    fn mark(&self) -> (i64, [u8; 16]) {
        let mut hash = Sha256::new();
        for n in [
            self.kind,
            self.status,
            self.format,
            self.length.unwrap_or(-1),
            self.metadata.len() as i64,
        ] {
            hash.update(n.to_le_bytes());
        }
        hash.update(&self.metadata);
        hash.update(&self.data);
        (self.idx, short(hash))
    }
    fn read(row: &Row<'_>, limits: Limits, batch: &mut Batch) -> rusqlite::Result<Self> {
        let idx = row.get(0)?;
        let kind: i64 = row.get(1)?;
        let status: i64 = row.get(2)?;
        let format: i64 = row.get(3)?;
        let length: Option<i64> = row.get(4)?;
        let metadata: Vec<u8> = row.get::<_, Option<_>>(5)?.unwrap_or_default();
        let data: Vec<u8> = row.get::<_, Option<_>>(6)?.unwrap_or_default();
        let payload = row.get(7)?;
        batch.bytes_read += (metadata.len() + data.len()) as u64;
        let issue = match length {
            _ if format != 0 => Some(Diagnostic::Unsupported),
            None => Some(Diagnostic::Malformed),
            Some(n) if n > limits.record_bytes as i64 => Some(Diagnostic::Oversized),
            _ => None,
        };
        Ok(Self {
            idx,
            kind,
            status,
            format,
            length,
            metadata,
            data,
            payload,
            issue,
        })
    }
}

fn short(hash: Sha256) -> [u8; 16] {
    let mut out = [0; 16];
    out.copy_from_slice(&hash.finalize()[..16]);
    out
}

fn verify(
    db: &Connection,
    select: &str,
    tail: &Tail,
    width: usize,
    limits: Limits,
    batch: &mut Batch,
) -> Result<(), Error> {
    if tail.0.len() > width {
        return Err(Error::InvalidCursor);
    }
    if tail.0.is_empty() {
        return Ok(());
    }
    let mut query = db
        .prepare(&format!(
            "{select} WHERE idx<=?1 ORDER BY idx DESC LIMIT ?3"
        ))
        .map_err(sql)?;
    let mut rows = query
        .query([tail.high(), limits.record_bytes as i64, width as i64])
        .map_err(sql)?;
    for expected in tail.0.iter().rev() {
        let row = rows.next().map_err(sql)?.ok_or(Error::Reset)?;
        let record = Record::read(row, limits, batch).map_err(sql)?;
        if *expected != record.mark() {
            return Err(Error::Reset);
        }
    }
    if rows.next().map_err(sql)?.is_some() {
        return Err(Error::Reset);
    }
    Ok(())
}

fn next(rows: &mut Rows<'_>, limits: Limits, batch: &mut Batch) -> Result<Option<Record>, Error> {
    rows.next()
        .map_err(sql)?
        .map(|r| Record::read(r, limits, batch))
        .transpose()
        .map_err(sql)
}

fn base(session: &str, idx: i64, generation: bool) -> Event {
    Event {
        runtime: Runtime::Agy,
        session_id: Some(session.into()),
        position: idx as u64 * 2 + u64::from(generation),
        ..Event::default()
    }
}

pub(super) fn poll(
    source: &Source,
    state: &mut State,
    limits: Limits,
    batch: &mut Batch,
) -> Result<(), Error> {
    merge(
        source,
        state,
        limits,
        batch,
        #[cfg(feature = "transcript-content")]
        None,
    )?;
    mark_child(source, batch);
    Ok(())
}

// Usage of a sub-agent must never count toward its parent's context.
fn mark_child(source: &Source, batch: &mut Batch) {
    if source.parent.is_some() {
        for event in &mut batch.events {
            event.sidechain = true;
        }
    }
}

#[cfg(feature = "transcript-content")]
pub(super) fn poll_both(
    source: &Source,
    limits: Limits,
    batch: &mut Batch,
    page: &mut ContentPage,
) -> Result<(), Error> {
    let mut state = active(batch.next.agy.take(), batch.next.version)?;
    merge(source, &mut state, limits, batch, Some(page))?;
    mark_child(source, batch);
    batch.next.agy = Some(state);
    for event in &batch.events {
        batch.next.identify(source, event)?;
    }
    Ok(())
}

fn merge(
    source: &Source,
    state: &mut State,
    limits: Limits,
    batch: &mut Batch,
    #[cfg(feature = "transcript-content")] mut content: Option<&mut ContentPage>,
) -> Result<(), Error> {
    let mut db = open(source, limits)?;
    let tx = db.transaction().map_err(sql)?;
    let id = identity(&tx, source)?;
    if source.expected.as_ref().is_some_and(|s| s != &id.0) {
        return Err(Error::SessionMismatch);
    }
    if state.identity.as_ref().is_some_and(|old| old != &id) {
        return Err(Error::Reset);
    }
    if state.identity.is_none() {
        let mut meta = base(&id.0, 0, false);
        meta.index = 2;
        meta.native_id = Some(id.1.clone());
        meta.parent_id.clone_from(&source.parent);
        batch.events.push(meta);
        state.identity = Some(id.clone());
    }
    verify(&tx, STEPS, &state.steps, source.step_window, limits, batch)?;
    #[cfg(feature = "transcript-content")]
    if let Some(page) = content.as_deref_mut() {
        if page.next.version != 0 {
            let (tail, before) = pages::saved_edge(&tx, &page.next, &id, source.step_window)?;
            if before || tail.0 != state.steps.0 {
                return Err(Error::InvalidCursor);
            }
        }
        page.bytes_read = batch.bytes_read;
    }
    verify(&tx, GENERATIONS, &state.generations, 2, limits, batch)?;
    let select = |sql: &str| tx.prepare(&format!("{sql} WHERE idx>?1 ORDER BY idx"));
    let mut steps = select(STEPS).map_err(sql)?;
    let mut gens = select(GENERATIONS).map_err(sql)?;
    let mut steps = steps
        .query([state.steps.high(), limits.record_bytes as i64])
        .map_err(sql)?;
    let mut gens = gens
        .query([state.generations.high(), limits.record_bytes as i64])
        .map_err(sql)?;
    let initial_step = state.steps.high();
    let start = batch.bytes_read;
    #[cfg(feature = "transcript-content")]
    let mut blocks = 0;
    #[cfg(feature = "transcript-content")]
    let mut full = false;
    #[cfg(not(feature = "transcript-content"))]
    let full = false;
    let mut step = next(&mut steps, limits, batch)?;
    let mut generation = None;
    for count in 0..=limits.records {
        if generation.is_none()
            && let Some(row) = next(&mut gens, limits, batch)?
        {
            let mut event = base(&id.0, row.idx, true);
            let mut anchor = None;
            if let Some(issue) = row.issue {
                event.kind = Kind::Diagnostic(issue)
            } else if let Ok(index) = decode::generation(&row.data, &mut event) {
                anchor = index
            } else {
                // Discard any partially decoded identity or timestamp on a wire error.
                event = Event {
                    kind: Kind::Diagnostic(Diagnostic::Malformed),
                    ..base(&id.0, row.idx, true)
                };
            }
            generation = Some((row, anchor, event));
        }
        if generation.is_none() && step.is_none() {
            break;
        }
        if full
            || count == limits.records
            || (count > 0 && batch.bytes_read - start > limits.bytes as u64)
        {
            batch.more = true;
            break;
        }
        if generation.as_ref().is_some_and(|(_, anchor, _)| {
            step.as_ref()
                .is_none_or(|s| anchor.is_none_or(|n| n <= s.idx))
        }) {
            let (row, anchor, mut event) = generation.take().ok_or(Error::InvalidCursor)?;

            // A generation without an anchor sorts directly after its
            // predecessor. Steps already emitted after it require a rebuild.
            if anchor.is_none() && state.last_was_step {
                return Err(Error::Reset);
            }
            // Establish order even for a duplicate. The next generation may
            // inherit its place relative to already committed steps.
            if let Some(idx) = anchor {
                if idx <= initial_step {
                    return Err(Error::Reset);
                }
                if idx <= state.steps.high() {
                    return Err(Error::Unsupported);
                }
                state.anchor = state.anchor.max(anchor);
                event.native_id = Some(format!("step:{idx}"));
            }
            state.last_was_step = false;
            state.generations.push(row.mark(), 2);
            if let (Some(id), Some(tokens)) = (&event.request_id, event.usage) {
                let key = short(Sha256::new().chain_update(id.as_bytes()));
                if let Some((_, old)) = state.recent.iter().find(|(seen, _)| *seen == key) {
                    if *old == tokens {
                        continue;
                    }
                    event.kind = Kind::Diagnostic(Diagnostic::Ambiguous);
                    event.usage = None;
                } else {
                    if state.recent.len() == 128 {
                        state.recent.pop_front();
                    }
                    state.recent.push_back((key, tokens));
                }
            }
            batch.events.push(event);
        } else if let Some(row) = step.take() {
            if state.anchor.is_some_and(|idx| row.idx < idx) {
                return Err(Error::Reset);
            }
            state.last_was_step = true;
            state.steps.push(row.mark(), source.step_window);
            // Content-only fields can carry native IDs or fail validation
            // independently. Decode both views from the same buffered step.
            #[cfg(feature = "transcript-content")]
            if let Some(page) = content.as_deref_mut() {
                if page.records.is_empty() && initial_step >= 0 {
                    page.earlier = Some(pages::edge(
                        &tx,
                        &page.next,
                        &id,
                        state.steps.clone(),
                        source.step_window,
                        true,
                    )?);
                }
                let (primary, extra) = pages::project(&row, &id.0, source);
                blocks += primary.blocks.len() + extra.as_ref().map_or(0, |r| r.blocks.len());
                page.records.push(primary);
                page.records.extend(extra);
                full = blocks >= super::content::PAGE_BLOCKS;
                page.bytes_read += (row.metadata.len() + row.data.len()) as u64;
            }
            let decoded = row.decode(&id.0, source, false);
            batch.events.push(decoded.first);
            batch.events.extend(decoded.second);
            step = next(&mut steps, limits, batch)?;
        }
    }
    #[cfg(feature = "transcript-content")]
    if let Some(page) = content {
        if let Some(row) = step {
            page.more = true;
            page.bytes_read += (row.metadata.len() + row.data.len()) as u64;
        }
        if page.records.is_empty() && page.next.version != 0 {
            page.earlier = (initial_step >= 0).then(|| page.next.clone());
            return Ok(());
        }
        page.next = pages::edge(
            &tx,
            &page.next,
            &id,
            state.steps.clone(),
            source.step_window,
            false,
        )?;
    }
    Ok(())
}

struct Decoded {
    first: Event,
    second: Option<Event>,
    #[cfg(feature = "transcript-content")]
    blocks: [Vec<Block>; 2],
}

impl Record {
    fn decode(&self, session: &str, source: &Source, _content: bool) -> Decoded {
        let mut decoded = Decoded {
            first: base(session, self.idx, false),
            second: None,
            #[cfg(feature = "transcript-content")]
            blocks: Default::default(),
        };
        let issue = if let Some(issue) = self.issue {
            issue
        } else {
            match decode::step(
                self,
                &mut decoded.first,
                source,
                #[cfg(feature = "transcript-content")]
                _content.then_some(&mut decoded.blocks),
            ) {
                Ok(second) => {
                    decoded.second = second.map(|mut e| {
                        e.index = 1;
                        e
                    });
                    return decoded;
                }
                Err(_) => Diagnostic::Malformed,
            }
        };
        decoded.first = base(session, self.idx, false);
        decoded.first.kind = Kind::Diagnostic(issue);
        #[cfg(feature = "transcript-content")]
        if _content {
            decoded.blocks = [vec![Block::Unsupported], vec![]];
        }
        decoded
    }
}

/// Selected fields of agy tool argument objects. Deserialize an authorized
/// `Block::Arguments` explicitly with a JSON decoder. Ignore or redact its
/// errors, which can include private values. These are requests only.
/// For run_command, prefer typed result evidence for the executed command
/// and working directory. Other argument keys remain in the original block.
#[cfg(feature = "transcript-content")]
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
#[non_exhaustive]
pub struct AgyToolArguments {
    pub command_line: Option<String>,
    pub cwd: Option<String>,
    pub path: Option<String>,
    pub target: Option<String>,
    pub replacement: Option<String>,
    #[serde(alias = "query")]
    pub query: Option<String>,
    #[serde(rename = "URL", alias = "url")]
    pub url: Option<String>,
    pub prompt: Option<String>,
    pub role: Option<String>,
}

#[cfg(feature = "transcript-content")]
impl std::fmt::Debug for AgyToolArguments {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AgyToolArguments(..)")
    }
}
