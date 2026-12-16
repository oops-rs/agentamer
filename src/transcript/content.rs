//! Explicit, non-serializable projection of sensitive native transcript data.
use super::*;

/// Ordered fragments. Never dereference a reference on the reader's behalf.
#[derive(PartialEq, Eq)]
#[non_exhaustive]
pub enum Block {
    Text(String),
    Arguments(String),
    Command(String),
    Output(String),
    Stderr(String),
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
    /// Native finish reason or API error class.
    Stop(String),
    Unsupported,
}

#[derive(PartialEq, Eq)]
#[non_exhaustive]
pub struct ContentRecord {
    pub event: Event,
    pub blocks: Vec<Block>,
}

impl ContentRecord {
    pub(super) fn new(event: Event, blocks: Vec<Block>) -> Self {
        Self { event, blocks }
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

    fn read(
        &self,
        cursor: &ContentCursor,
        limits: Limits,
        reverse: bool,
    ) -> Result<ContentPage, Error> {
        let source = self.0;
        validate(limits)?;
        let binding = source.check()?;
        match (cursor.version, cursor.binding) {
            (0, None) => {}
            (1, Some(b)) if b == binding => {}
            (1, Some(_)) => return Err(Error::Reset),
            _ => return Err(Error::InvalidCursor),
        }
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
#[derive(Clone, Default, Serialize, Deserialize)]
struct JsonState;
#[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
fn json_page(
    _source: &Source,
    _cursor: &ContentCursor,
    _limits: Limits,
    _reverse: bool,
) -> Result<ContentPage, Error> {
    Err(Error::Unsupported)
}
