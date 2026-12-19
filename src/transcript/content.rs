//! Explicit, non-serializable projection of sensitive native transcript data.
use super::*;

// A small serialized array can otherwise expand into many large enum values.
// End a page after a whole physical record, never halfway through a tool pair.
pub(super) const PAGE_BLOCKS: usize = 16384;

#[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
pub(super) fn check_projection(value: &serde_json::Value) -> Result<(), Diagnostic> {
    fn check(v: &serde_json::Value, remaining: &mut usize) -> Result<(), Diagnostic> {
        match v {
            serde_json::Value::Array(a) => {
                *remaining = remaining
                    .checked_sub(a.len())
                    .ok_or(Diagnostic::Oversized)?;
                for item in a {
                    check(item, remaining)?;
                }
            }
            serde_json::Value::Object(obj) => {
                *remaining = remaining
                    .checked_sub(obj.len())
                    .ok_or(Diagnostic::Oversized)?;
                for item in obj.values() {
                    check(item, remaining)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    check(value, &mut 4096)
}

/// Ordered fragments. Never dereference a reference on the reader's behalf.
#[derive(PartialEq, Eq)]
#[non_exhaustive]
pub enum Block {
    Text(String),
    /// Explicitly requested provider summary. Never include this in search.
    ReasoningSummary(String),
    /// Antigravity query fallback when user items and response are absent.
    /// This is not evidence that the runtime consumed a prompt.
    Query(String),
    Arguments(String),
    Command(String),
    Output(String),
    Stderr(String),
    WorkingDirectory(String),
    Move {
        from: String,
        to: String,
    },
    Diff {
        path: Option<String>,
        before: Option<String>,
        after: Option<String>,
        patch: Option<String>,
    },
    Attachment {
        reference: String,
        media_type: Option<String>,
    },
    Error(String),
    /// Native error classification, separate from the finish reason.
    ErrorClass(String),
    /// Native finish or interruption reason.
    Stop(String),
    Unsupported,
}

/// Distinguish alternate representations before applying application folding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ContentOrigin {
    Native,
    CodexNotification,
    /// Claude top-level summary record.
    ClaudeSummary,
    /// Claude user message marked isCompactSummary.
    ClaudeCompactSummary,
    ClaudeAttachment,
    ClaudeSystem,
    ClaudeAssistantError,
}

/// One projected event. The pair of position and index is local to this
/// content view and source incarnation. Never use this stream to bill usage.
/// Equality compares projected public fields only. It cannot establish that
/// two source rows or their eligibility for transfer are identical.
#[derive(Eq)]
#[non_exhaustive]
pub struct ContentRecord {
    pub event: Event,
    pub origin: ContentOrigin,
    /// Additional Claude identities when distinct from the envelope UUID.
    pub message_id: Option<String>,
    pub request_ref: Option<String>,
    /// Claude leafUuid, independent of the parent link.
    pub leaf_id: Option<String>,
    /// Whether the agy steps table reports an in-progress state. A terminal
    /// status does not guarantee immutability. Unknown states return None.
    #[cfg(feature = "transcript-agy")]
    pub agy_step_pending: Option<bool>,
    // Only the portable adapter needs to validate whole Claude rows.
    // Preserve evidence of skipped non-text siblings without their contents.
    #[cfg(all(feature = "portable-transcript", feature = "transcript-claude"))]
    pub(crate) claude_row: (u16, bool),
    pub blocks: Vec<Block>,
}

impl PartialEq for ContentRecord {
    fn eq(&self, other: &Self) -> bool {
        // Private grouping evidence must not distinguish otherwise equal
        // projections when the reader elides reasoning blocks.
        let Self {
            event,
            origin,
            message_id,
            request_ref,
            leaf_id,
            blocks,
            #[cfg(feature = "transcript-agy")]
            agy_step_pending,
            #[cfg(all(feature = "portable-transcript", feature = "transcript-claude"))]
                claude_row: _,
        } = self;
        #[cfg(feature = "transcript-agy")]
        if agy_step_pending != &other.agy_step_pending {
            return false;
        }
        event == &other.event
            && origin == &other.origin
            && message_id == &other.message_id
            && request_ref == &other.request_ref
            && leaf_id == &other.leaf_id
            && blocks == &other.blocks
    }
}

impl ContentRecord {
    pub(super) fn new(event: Event, blocks: Vec<Block>) -> Self {
        Self {
            event,
            blocks,
            origin: ContentOrigin::Native,
            message_id: None,
            request_ref: None,
            leaf_id: None,
            #[cfg(feature = "transcript-agy")]
            agy_step_pending: None,
            #[cfg(all(feature = "portable-transcript", feature = "transcript-claude"))]
            claude_row: (1, false),
        }
    }
}

impl std::fmt::Debug for Block {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Block(..)")
    }
}
impl std::fmt::Debug for ContentRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ContentRecord")
            .field("event", &self.event)
            .field("blocks", &self.blocks.len())
            .finish()
    }
}

/// Opaque continuation. Persist only alongside the corresponding application state.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct ContentCursor {
    pub(super) binding: Option<[u8; 32]>,
    pub(super) session: Option<String>,
    pub(super) version: u8,
    #[cfg(feature = "transcript-agy")]
    pub(super) agy: Option<agy::ContentState>,
    #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
    json: Option<JsonState>,
}
impl ContentCursor {
    /// SQLite cursors have no JSONL boundary.
    #[cfg(not(any(feature = "transcript-claude", feature = "transcript-codex")))]
    pub fn line_boundary(&self) -> Option<u64> {
        None
    }

    pub fn session_id(&self) -> Option<&str> {
        self.session.as_deref()
    }
}

#[derive(Default)]
pub struct ContentPage {
    pub records: Vec<ContentRecord>,
    /// Forward continuation immediately after this page.
    pub next: ContentCursor,
    /// Reverse continuation immediately before this page.
    pub earlier: Option<ContentCursor>,
    /// More forward records remain in this snapshot.
    pub more: bool,
    pub pending: bool,
    pub bytes_read: u64,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Reasoning {
    #[default]
    Off,
    Placeholders,
    Summaries,
}
/// Short-lived view. Reading content requires calling this API explicitly.
pub struct ContentReader<'a>(&'a Source, Reasoning);
impl Transcript {
    pub fn content(&self) -> ContentReader<'_> {
        ContentReader(&self.source, Reasoning::Off)
    }
}
impl ContentReader<'_> {
    /// Also return an empty `Kind::Reasoning` record where Codex or Claude
    /// stored reasoning. The record carries no text, summary, signature or
    /// size. Off by default. In a Claude line it takes a content index, so
    /// later records of that line move up by one. Codex and Claude cursors
    /// bind to this setting: a cursor from the other setting returns Reset.
    pub fn reasoning_placeholders(mut self) -> Self {
        self.1 = Reasoning::Placeholders;
        self
    }

    /// Include only supported provider summaries. Positions match placeholder
    /// mode. Switch modes by rebuilding the content view.
    /// For Claude, opt in only for standard provider sessions with
    /// summarized thinking. Exclude proxies and full-thinking accounts.
    #[cfg(feature = "transcript-reasoning-summaries")]
    pub fn reasoning_summaries(mut self) -> Self {
        self.1 = Reasoning::Summaries;
        self
    }

    /// A forward cursor at a JSONL line boundary, for example a byte offset
    /// the application checkpointed after a complete line. `offset` must be
    /// zero, or follow a newline within the current file. The cursor binds to
    /// the bytes before it like any other edge. A Codex scope comes from the
    /// first session header, as for `latest`. Pinned Claude seeks probe up to
    /// one extra byte budget for the first root before the offset. If this
    /// cannot establish scope, use a larger budget or poll from the start.
    #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
    pub fn at_line(&self, offset: u64, limits: Limits) -> Result<ContentCursor, Error> {
        self.seek_line(Some(offset), limits)
    }

    /// Start after the last newline, leaving an unfinished tail unread.
    /// Work is proportional to the unfinished tail, in chunks of at most
    /// `min(limits.bytes, 8192)` bytes. The total can exceed `limits.bytes`.
    /// Codex also checks a bounded first line for session and child scope.
    /// Pinned Claude seeks check the prefix as for `at_line`.
    #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
    pub fn at_end(&self, limits: Limits) -> Result<ContentCursor, Error> {
        self.seek_line(None, limits)
    }

    #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
    fn seek_line(&self, offset: Option<u64>, limits: Limits) -> Result<ContentCursor, Error> {
        if !matches!(self.0.runtime, Runtime::Codex | Runtime::Claude) {
            return Err(Error::InvalidSource);
        }
        let binding = self.binding(&ContentCursor::default(), limits)?;
        let mut cursor = lines::json_at(self.0, offset, limits)?;
        if self.0.check()? != binding {
            return Err(Error::Reset);
        }
        cursor.binding = Some(self.seal(binding));
        cursor.version = 1;
        Ok(cursor)
    }

    /// Join an agy database after step index `after`, or before the first
    /// step for None. Reads step shapes, not payloads. The first `poll_agy`
    /// returns the pending and last W steps at or below `after` as
    /// revisions. Join right after the snapshot the application rendered:
    /// an earlier change becomes part of the baseline.
    #[cfg(feature = "transcript-agy")]
    pub fn agy_follow(&self, after: Option<u64>, limits: Limits) -> Result<AgyFollow, Error> {
        if self.0.runtime != Runtime::Agy {
            return Err(Error::InvalidSource);
        }
        let binding = self.binding(&ContentCursor::default(), limits)?;
        let mut follow = agy::join(self.0, after, limits)?;
        if self.0.check()? != binding {
            return Err(Error::Reset);
        }
        follow.seal(binding);
        Ok(follow)
    }

    /// Read agy steps that changed or arrived since `follow`, up to step
    /// index `through` when given. The last W steps and the newest pending
    /// steps, within 256 steps and `limits.bytes`, are reread and returned
    /// again whenever their row changes. For other consumed steps the live
    /// cache reuses SQLite validation or checks affected WAL pages. Uncertain
    /// coverage requires a full shape scan. A changed type, status, format
    /// or payload length, deletion or backfill in that group returns Reset.
    /// Metadata-only and equal-length payload edits there can escape detection.
    /// This assumes ordinary SQLite writers. Release idle connections with
    /// [`AgyFollow::release_cache`].
    #[cfg(feature = "transcript-agy")]
    pub fn poll_agy(
        &self,
        follow: &AgyFollow,
        through: Option<u64>,
        limits: Limits,
    ) -> Result<AgyChanges, Error> {
        if self.0.runtime != Runtime::Agy {
            return Err(Error::InvalidSource);
        }
        let binding = self.binding(&ContentCursor::default(), limits)?;
        follow.check(binding)?;
        let mut changes = agy::follow(self.0, follow, through, limits)?;
        if self.0.check()? != binding {
            return Err(Error::Reset);
        }
        changes.next.seal(binding);
        Ok(changes)
    }

    pub fn poll(&self, cursor: &ContentCursor, limits: Limits) -> Result<ContentPage, Error> {
        self.read(cursor, limits, false)
    }
    pub fn latest(&self, limits: Limits) -> Result<ContentPage, Error> {
        self.read(&ContentCursor::default(), limits, true)
    }
    pub fn before(&self, cursor: &ContentCursor, limits: Limits) -> Result<ContentPage, Error> {
        self.read(cursor, limits, true)
    }

    /// Recheck just the agy steps covered by a saved nonempty forward
    /// edge. Returns the number of blob bytes checked. No content is
    /// projected and no cursor advances. A mismatch returns Error::Reset.
    /// This covers a whole page only if it fit within the step window.
    #[cfg(feature = "transcript-agy")]
    pub fn verify_agy_steps(&self, cursor: &ContentCursor, limits: Limits) -> Result<u64, Error> {
        if self.0.runtime != Runtime::Agy {
            return Err(Error::InvalidSource);
        }
        let binding = self.binding(cursor, limits)?;
        let bytes = agy::verify_steps(self.0, cursor, limits)?;
        if self.0.check()? != binding {
            return Err(Error::Reset);
        }
        Ok(bytes)
    }

    // Placeholders change Codex and Claude indexes. Bind the projection to
    // them only when on, so cursors from 0.3.0 and 0.3.1 keep working.
    fn seal(&self, binding: [u8; 32]) -> [u8; 32] {
        if self.1 == Reasoning::Off || self.0.runtime == Runtime::Agy {
            return binding;
        }
        let mut h = Sha256::new();
        if self.1 == Reasoning::Summaries {
            h.update(b"agentamer reasoning summaries\0");
        } else {
            h.update(b"agentamer reasoning placeholders\0");
        }
        h.update(binding);
        h.finalize().into()
    }

    fn binding(&self, cursor: &ContentCursor, limits: Limits) -> Result<[u8; 32], Error> {
        validate(limits)?;
        let binding = self.0.check()?;
        match (cursor.version, cursor.binding) {
            (0, None) => {}
            (1, Some(b)) if b == self.seal(binding) => {}
            (1, Some(_)) => return Err(Error::Reset),
            _ => return Err(Error::InvalidCursor),
        }
        Ok(binding)
    }

    fn read(
        &self,
        cursor: &ContentCursor,
        limits: Limits,
        reverse: bool,
    ) -> Result<ContentPage, Error> {
        let source = self.0;
        let binding = self.binding(cursor, limits)?;
        let mut page = match source.runtime {
            #[cfg(feature = "transcript-agy")]
            Runtime::Agy => agy::content_page(source, cursor, limits, reverse)?,
            #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
            Runtime::Codex | Runtime::Claude => {
                json_page(source, cursor, limits, reverse, self.1, None)?
            }
            #[allow(unreachable_patterns)]
            _ => return Err(Error::Unsupported),
        };
        if source.check()? != binding {
            return Err(Error::Reset);
        }
        for edge in std::iter::once(&mut page.next).chain(page.earlier.iter_mut()) {
            edge.binding = Some(self.seal(binding));
            edge.version = 1;
        }
        Ok(page)
    }
}

#[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
mod lines;
#[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
use lines::{JsonState, json_page};

mod both;
pub use both::*;

mod user;
pub use user::*;
