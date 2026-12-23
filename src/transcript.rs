//! Read-only, synchronous native transcript observations.
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[cfg(feature = "transcript-agy")]
mod agy;
#[cfg(feature = "transcript-agy")]
pub use agy::AgyLineage;
#[cfg(all(feature = "transcript-agy", feature = "transcript-content"))]
pub use agy::{AgyChanges, AgyFollow, AgyToolArguments};
#[cfg(feature = "transcript-claude")]
mod claude;
#[cfg(feature = "transcript-codex")]
mod codex;
mod context;
mod tool;
pub use tool::ToolCategory;
#[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
mod jsonl;
pub use context::*;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Runtime {
    #[default]
    Codex,
    Claude,
    Agy,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    Io,
    Busy,
    Unsupported,
    Reset,
    SessionMismatch,
    InvalidSource,
    InvalidCursor,
    InvalidLimits,
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "transcript {self:?}")
    }
}
impl std::error::Error for Error {}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub enum Diagnostic {
    Malformed,
    Oversized,
    Unsupported,
    UnsupportedProvider,
    MissingIdentity,
    Overflow,
    UnknownRecord,
    CounterReset,
    Ambiguous,
}

#[derive(Clone, Default, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TokenUsage {
    pub input: Option<u64>,
    pub output: Option<u64>,
    pub cached: Option<u64>,
    pub creation: Option<u64>,
    pub reasoning: Option<u64>,
    pub total: Option<u64>,
    pub uncached: Option<u64>,
    pub visible: Option<u64>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub enum CompactionKind {
    Full,
    Micro,
    Checkpoint,
    Unknown,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub enum Role {
    User,
    Assistant,
    System,
    Injected,
    Summary,
    Unknown,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[non_exhaustive]
pub enum Status {
    Success,
    Failure,
    Interrupted,
    Unknown,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum Kind {
    #[default]
    Metadata,
    SessionStarted,
    SessionResumed,
    TurnStarted,
    TurnCompleted,
    TurnInterrupted,
    Message(Role),
    ToolCall,
    ToolResult,
    Usage,
    Snapshot,
    Compaction(CompactionKind),
    RuntimeError,
    Diagnostic(Diagnostic),
    /// Position of stored reasoning, without its content. Only content
    /// readers emit it, after `ContentReader::reasoning_placeholders`.
    Reasoning,
}
#[derive(Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Event {
    pub runtime: Runtime,
    pub position: u64,
    pub index: u32,
    pub session_id: Option<String>,
    pub native_id: Option<String>,
    pub parent_id: Option<String>,
    pub sidechain: bool,
    pub turn_id: Option<String>,
    pub request_id: Option<String>,
    pub timestamp: Option<String>,
    pub model: Option<String>,
    pub window_id: Option<String>,
    pub previous_window_id: Option<String>,
    pub kind: Kind,
    pub usage: Option<TokenUsage>,
    /// Provider-recorded cumulative counters, never rebased by the reader.
    pub cumulative: Option<TokenUsage>,
    pub context_window: Option<u64>,
    pub tool_name: Option<String>,
    pub call_id: Option<String>,
    pub status: Option<Status>,
    pub exit_code: Option<i32>,
    pub bytes: Option<u64>,
    pub fingerprint: Option<[u8; 32]>,
}
impl std::fmt::Debug for Event {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Event")
            .field("position", &self.position)
            .field("index", &self.index)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub records: usize,
    pub bytes: usize,
    pub record_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            records: 256,
            bytes: 16 << 20,
            record_bytes: 8 << 20,
        }
    }
}
#[derive(Clone)]
pub struct Source {
    path: PathBuf,
    runtime: Runtime,
    expected: Option<String>,
    key: Option<[u8; 32]>,
    #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
    full_prefix: bool,
    #[cfg(feature = "transcript-agy")]
    step_window: usize,
    #[cfg(feature = "transcript-agy")]
    parent: Option<String>,
}
impl Source {
    #[cfg(feature = "transcript-codex")]
    pub fn codex(path: impl Into<PathBuf>) -> Self {
        Self::new(path, Runtime::Codex)
    }
    #[cfg(feature = "transcript-claude")]
    pub fn claude(path: impl Into<PathBuf>) -> Self {
        Self::new(path, Runtime::Claude)
    }
    #[cfg(feature = "transcript-agy")]
    pub fn agy_database(path: impl Into<PathBuf>) -> Self {
        Self::new(path, Runtime::Agy)
    }
    fn new(path: impl Into<PathBuf>, runtime: Runtime) -> Self {
        Self {
            path: path.into(),
            runtime,
            expected: None,
            key: None,
            #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
            full_prefix: false,
            #[cfg(feature = "transcript-agy")]
            step_window: 2,
            #[cfg(feature = "transcript-agy")]
            parent: None,
        }
    }
    /// Read an agy sub-agent conversation started by `parent`. Requires
    /// `expect_session` with the sub-agent's own ID: authorize each child
    /// separately, because access to a parent grants nothing here. The
    /// database must record exactly this parent, otherwise reads return
    /// `SessionMismatch`. Every event is marked `sidechain`. Without this
    /// call a sub-agent database stays `Unsupported`.
    #[cfg(feature = "transcript-agy")]
    pub fn agy_child_of(mut self, parent: impl Into<String>) -> Self {
        self.parent = Some(parent.into());
        self
    }
    /// Conversation, parent and root IDs recorded in an agy database. Reads
    /// no steps. The IDs are the file's own claim, not an authorization.
    #[cfg(feature = "transcript-agy")]
    pub fn agy_lineage(&self) -> Result<AgyLineage, Error> {
        if self.runtime != Runtime::Agy {
            return Err(Error::InvalidSource);
        }
        let binding = self.check()?;
        let lineage = agy::lineage(self)?;
        if self.check()? != binding {
            return Err(Error::Reset);
        }
        Ok(lineage)
    }
    /// Verify the last 2..=64 consumed agy steps on each continuation.
    /// The default is two. Changing the width requires a new scan.
    /// Keep `rows * Limits::record_bytes` at or below 64 MiB.
    /// Generation coverage stays at two. Older edits can escape detection.
    #[cfg(feature = "transcript-agy")]
    pub fn agy_step_window(mut self, rows: usize) -> Self {
        self.step_window = rows;
        self
    }
    /// Hash all JSONL bytes before each bookmark instead of bounded edges.
    /// For stable files this catches middle edits even with simultaneous growth.
    /// Costs linear I/O per bookmark outside Limits and bytes_read. Repeated
    /// pagination can be quadratic. Changing policy requires a fresh scan.
    /// This does not lock out concurrent writers. Invalid for agy.
    #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
    pub fn verify_jsonl_prefix(mut self) -> Self {
        self.full_prefix = true;
        self
    }
    pub fn expect_session(mut self, id: impl Into<String>) -> Self {
        self.expected = Some(id.into());
        self
    }
    pub fn fingerprints(mut self, key: [u8; 32]) -> Self {
        self.key = Some(key);
        self
    }
}
#[derive(Clone, Serialize, Deserialize, Default)]
pub struct Cursor {
    version: u8,
    binding: Option<[u8; 32]>,
    session: Option<String>,
    #[cfg(feature = "transcript-codex")]
    #[serde(skip_serializing_if = "Option::is_none")]
    codex: Option<codex::State>,
    #[cfg(feature = "transcript-claude")]
    #[serde(skip_serializing_if = "Option::is_none")]
    claude: Option<claude::State>,
    #[cfg(feature = "transcript-agy")]
    #[serde(skip_serializing_if = "Option::is_none")]
    agy: Option<agy::State>,
    #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    jsonl: Option<jsonl::State>,
}
#[derive(Default)]
pub struct Batch {
    pub events: Vec<Event>,
    pub next: Cursor,
    pub more: bool,
    pub pending: bool,
    pub bytes_read: u64,
}
pub struct Transcript {
    source: Source,
}

use sha2::{Digest, Sha256};
use std::fs;

fn fingerprint(key: Option<&[u8; 32]>, data: &[u8]) -> Option<[u8; 32]> {
    use hmac::{Hmac, Mac};
    let mut mac = Hmac::<Sha256>::new_from_slice(key?).ok()?;
    mac.update(data);
    Some(mac.finalize().into_bytes().into())
}

impl Source {
    /// Resolve one explicitly selected UUID under a user home.
    #[cfg(feature = "transcript-agy")]
    pub fn agy_home(home: &std::path::Path, id: &str) -> Result<Self, Error> {
        if !home.is_absolute()
            || id.len() != 36
            || !id.bytes().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        {
            return Err(Error::InvalidSource);
        }
        let id = id.to_ascii_lowercase();
        Ok(Self::agy_database(
            home.join(".gemini/antigravity-cli/conversations")
                .join(format!("{id}.db")),
        )
        .expect_session(id))
    }

    fn binding(&self, meta: &fs::Metadata) -> Result<[u8; 32], Error> {
        if !meta.is_file() {
            return Err(Error::InvalidSource);
        }
        let mut h = Sha256::new();
        // Domain-separate extended cursors. Preserve 0.3.0 bindings by default.
        #[cfg(feature = "transcript-agy")]
        if self.step_window != 2 {
            h.update([0xff, self.step_window as u8]);
        }
        #[cfg(feature = "transcript-agy")]
        if let Some(parent) = &self.parent {
            h.update([0xfd]);
            h.update((parent.len() as u64).to_le_bytes());
            h.update(parent);
        }
        #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
        if self.full_prefix {
            h.update([0xfe]);
        }
        h.update([self.runtime as u8]);
        h.update(self.path.as_os_str().as_encoded_bytes());
        h.update([0]);
        h.update([u8::from(self.key.is_some())]);
        h.update(self.expected.as_deref().unwrap_or_default());
        if let Some(key) = self.key {
            h.update(key);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            h.update(meta.dev().to_le_bytes());
            h.update(meta.ino().to_le_bytes());
        }
        #[cfg(not(unix))]
        {
            let t = meta
                .created()
                .map_err(|_| Error::Unsupported)?
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| Error::Unsupported)?;
            h.update(t.as_nanos().to_le_bytes());
        }
        Ok(h.finalize().into())
    }

    fn check(&self) -> Result<[u8; 32], Error> {
        self.binding(&fs::symlink_metadata(&self.path).map_err(|_| Error::Io)?)
    }
}
// A feature-reduced consumer can deserialize but lose the active decoder.
// Never substitute a fresh decoder at an already committed offset.
fn active<T: Default>(saved: Option<T>, version: u8) -> Result<T, Error> {
    if version == 0 {
        Ok(T::default())
    } else {
        saved.ok_or(Error::InvalidCursor)
    }
}

impl Cursor {
    pub fn session_id(&self) -> Option<&str> {
        self.session.as_deref()
    }
    fn identify(&mut self, source: &Source, event: &Event) -> Result<(), Error> {
        if (event.runtime != Runtime::Claude || !event.sidechain)
            && let Some(id) = event.session_id.as_ref()
        {
            if source.expected.as_ref().is_some_and(|s| s != id) {
                return Err(Error::SessionMismatch);
            }
            if self.session.as_ref().is_some_and(|s| s != id) {
                return Err(Error::Reset);
            }
            self.session.get_or_insert_with(|| id.clone());
        }
        if source.expected.is_some()
            && self.session.is_none()
            && !matches!(event.kind, Kind::Diagnostic(_) | Kind::Metadata)
        {
            return Err(Error::SessionMismatch);
        }
        Ok(())
    }
}

impl Transcript {
    /// Validate a regular file. The transcript itself holds no file or transaction.
    pub fn open(mut source: Source) -> Result<Self, Error> {
        #[cfg(feature = "transcript-agy")]
        if !(2..=64).contains(&source.step_window) {
            return Err(Error::InvalidLimits);
        }
        #[cfg(feature = "transcript-agy")]
        if source.step_window != 2 && source.runtime != Runtime::Agy {
            return Err(Error::InvalidSource);
        }
        #[cfg(all(
            feature = "transcript-agy",
            any(feature = "transcript-codex", feature = "transcript-claude")
        ))]
        if source.full_prefix && source.runtime == Runtime::Agy {
            return Err(Error::InvalidSource);
        }
        #[cfg(feature = "transcript-agy")]
        if source.parent.is_some()
            && (source.runtime != Runtime::Agy
                || source.expected.is_none()
                || source.expected == source.parent)
        {
            return Err(Error::InvalidSource);
        }
        if source.expected.as_ref().is_some_and(|id| {
            id.is_empty()
                || id.len() > 256
                || id
                    .chars()
                    .any(|c: char| c.is_control() || c.is_whitespace() || matches!(c, '/' | '\\'))
        }) {
            return Err(Error::InvalidSource);
        }
        if source.path.is_relative() {
            source.path = std::env::current_dir()
                .map_err(|_| Error::Io)?
                .join(&source.path);
        }
        source.check()?;
        Ok(Self { source })
    }

    /// Poll once on a blocking thread. Persist next only with the corresponding observations.
    pub fn poll(&self, cursor: &Cursor, limits: Limits) -> Result<Batch, Error> {
        validate(limits)?;
        let source = &self.source;
        let binding = source.check()?;
        match (cursor.version, cursor.binding) {
            (0, None) => {}
            (1, Some(b)) if b == binding => {}
            (1, Some(_)) => return Err(Error::Reset),
            _ => return Err(Error::InvalidCursor),
        }
        let mut batch = Batch {
            next: if cursor.version == 0 {
                Cursor::default()
            } else {
                cursor.clone()
            },
            ..Default::default()
        };
        batch.next.binding = Some(binding);

        match source.runtime {
            #[cfg(feature = "transcript-agy")]
            Runtime::Agy => {
                let mut state = active(batch.next.agy.take(), cursor.version)?;
                agy::poll(source, &mut state, limits, &mut batch)?;
                batch.next.agy = Some(state);
                for event in &batch.events {
                    batch.next.identify(source, event)?
                }
            }
            #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
            Runtime::Claude | Runtime::Codex => jsonl::poll(source, limits, &mut batch)?,
            #[allow(unreachable_patterns)]
            _ => return Err(Error::Unsupported),
        }
        if source.check()? != binding {
            return Err(Error::Reset);
        }

        batch.next.version = 1;
        Ok(batch)
    }

    /// Scan the available history from the beginning. For tailing, keep a cursor and snapshot.
    pub fn context_snapshot(&self) -> Result<ContextSnapshot, Error> {
        let mut cursor = Cursor::default();
        let mut snapshot = ContextSnapshot::default();
        loop {
            let batch = self.poll(&cursor, Limits::default())?;
            for event in &batch.events {
                snapshot.observe(event);
            }
            snapshot.pending = batch.pending;
            cursor = batch.next;
            if !batch.more {
                return Ok(snapshot);
            }
        }
    }
}

#[cfg(feature = "transcript-content")]
mod content;
#[cfg(feature = "transcript-content")]
pub use content::*;

fn validate(limits: Limits) -> Result<(), Error> {
    if limits.records == 0
        || limits.records > 65536
        || limits.record_bytes == 0
        || limits.bytes == 0
        || limits.bytes > 64 << 20
        || limits.record_bytes > 32 << 20
    {
        return Err(Error::InvalidLimits);
    }
    Ok(())
}
