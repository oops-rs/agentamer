use super::*;

/// Trusted, atomic continuation for a joint forward scan. Only a default
/// cursor or the previous joint result can start a poll.
#[derive(Default, Clone, Serialize, Deserialize)]
pub struct BothCursor {
    metadata: Cursor,
    content: ContentCursor,
}

/// Independent projections of one scan. Each projection also carries a
/// continuation usable with its standalone API. Never zip the two streams.
#[non_exhaustive]
pub struct BothPage {
    pub metadata: Batch,
    pub content: ContentPage,
    pub next: BothCursor,
    pub more: bool,
    /// Logical bytes for the joint read, counting shared data once.
    pub bytes_read: u64,
}

impl ContentReader<'_> {
    /// Read metadata and content together. Commit both projections and
    /// the joint cursor atomically, including on empty advancing pages.
    /// An error from either projection fails the whole poll. No continuation
    /// advances. In-band diagnostics remain local to their projection.
    pub fn poll_both(&self, cursor: &BothCursor, limits: Limits) -> Result<BothPage, Error> {
        let binding = self.binding(&cursor.content, limits)?;
        let saved = &cursor.metadata;
        if saved.version != cursor.content.version {
            return Err(Error::InvalidCursor);
        }
        match (saved.version, saved.binding) {
            (0, None) => {}
            (1, Some(b)) if b == binding => {}
            (1, Some(_)) => return Err(Error::Reset),
            _ => return Err(Error::InvalidCursor),
        }
        let mut metadata = Batch {
            next: saved.clone(),
            ..Default::default()
        };
        metadata.next.binding = Some(binding);
        let mut content = match self.0.runtime {
            #[cfg(any(feature = "transcript-codex", feature = "transcript-claude"))]
            Runtime::Codex | Runtime::Claude => json_page(
                self.0,
                &cursor.content,
                limits,
                false,
                self.1,
                Some(&mut metadata),
            )?,
            #[cfg(feature = "transcript-agy")]
            Runtime::Agy => {
                let mut page = ContentPage {
                    next: cursor.content.clone(),
                    ..Default::default()
                };
                page.next.binding = Some(binding);
                agy::poll_both(self.0, limits, &mut metadata, &mut page)?;
                page
            }
            #[allow(unreachable_patterns)]
            _ => return Err(Error::Unsupported),
        };
        if self.0.check()? != binding {
            return Err(Error::Reset);
        }
        metadata.next.version = 1;
        for edge in std::iter::once(&mut content.next).chain(content.earlier.iter_mut()) {
            edge.binding = Some(self.seal(binding));
            edge.version = 1;
        }
        Ok(BothPage {
            next: BothCursor {
                metadata: metadata.next.clone(),
                content: content.next.clone(),
            },
            more: metadata.more || content.more,
            bytes_read: metadata.bytes_read,
            metadata,
            content,
        })
    }
}
