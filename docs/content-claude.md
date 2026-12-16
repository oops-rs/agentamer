# Claude content projection

The opt-in reader shares [Claude JSONL](claude-format.md) envelope validation,
role classification and tool status rules with metadata. Each line stands
alone. Repeated UUIDs remain visible at distinct positions. Request identity
uses the first available requestId, message.id or requestRef on that line.
The message_id and request_ref fields preserve the two alternate IDs.
There is no cross-line alias resolution, usage accounting or active-branch
selection. Transcript-only messages and synthetic responses are injected.
Summary messages remain separate from compaction boundaries.
System events use ClaudeSystem. Assistant API errors use ClaudeAssistantError.
Block::ErrorClass carries the native error category separately from Block::Stop.
A category or stop reason may be missing. Neither establishes retry eligibility.

Visible fragments follow native block order. The final visible record carries
the stop reason when present. If the last fragment is diagnostic-only,
the reader emits a separate record for native stop or error evidence. Thinking and redacted thinking are skipped,
including inside result arrays. Attachment references are inert. Inline media
without a reference yields Unsupported. Arguments and structured patches are
reserialized JSON. Treat all text, tool payloads and references as sensitive.

A single result can use captured stdout and stderr. Multiple results use their
own content and status because line-level evidence has no unique owner.
Interruption takes precedence over a nonzero exit code. User wording alone
does not establish interruption.

Synthetic unit tests exercise projection directly. Adding thinking leaves
visible output unchanged. Adding a second result removes the shared stream
and exit evidence. Replaying a UUID preserves both positions. These checks
do not establish coverage of every CLI version or provider extension.
