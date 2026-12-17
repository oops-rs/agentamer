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
#[derive(PartialEq, Eq)]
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
    pub blocks: Vec<Block>,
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

/// Short-lived view. Reading content requires calling this API explicitly.
pub struct ContentReader<'a>(&'a Source);
impl Transcript {
    pub fn content(&self) -> ContentReader<'_> {
        ContentReader(&self.source)
    }
}
impl ContentReader<'_> {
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

    fn binding(&self, cursor: &ContentCursor, limits: Limits) -> Result<[u8; 32], Error> {
        validate(limits)?;
        let binding = self.0.check()?;
        match (cursor.version, cursor.binding) {
            (0, None) => {}
            (1, Some(b)) if b == binding => {}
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
            Runtime::Codex | Runtime::Claude => json_page(source, cursor, limits, reverse)?,
            #[allow(unreachable_patterns)]
            _ => return Err(Error::Unsupported),
        };
        if source.check()? != binding {
            return Err(Error::Reset);
        }
        for edge in std::iter::once(&mut page.next).chain(page.earlier.iter_mut()) {
            edge.binding = Some(binding);
            edge.version = 1;
        }
        Ok(page)
    }
}

#[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
mod lines;
#[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
use lines::{JsonState, json_page};
