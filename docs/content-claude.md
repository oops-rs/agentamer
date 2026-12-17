# Claude content projection

The opt-in reader shares [Claude JSONL](claude-format.md) envelope validation,
role classification and tool status rules with metadata. Each line stands
alone. Repeated UUIDs remain visible at distinct positions. Request identity
uses the first available requestId, message.id or requestRef on that line.
The message_id and request_ref fields preserve the two alternate IDs.
There is no cross-line alias resolution, usage accounting or active-branch
selection. Transcript-only messages and synthetic responses are injected.

Both top-level `summary` records and injected `user` messages with
`isCompactSummary: true` carry `Role::Summary`. Their origins are
`ClaudeSummary` and `ClaudeCompactSummary`, respectively. Neither contributes
usage. System compaction boundaries remain separate events.

`leaf_id` preserves a valid envelope `leafUuid` independently of
`event.parent_id`, including on sidechains and unknown record types.
IDs must be nonempty strings of at most 256 bytes without control characters.
For top-level summaries only, a missing or invalid `parentUuid` still falls
back to the leaf. Equal values cannot establish whether the parent was
explicit. Follow physical positions for ordering. A leaf alone does not
identify the active branch.

System events use ClaudeSystem. Assistant API errors use ClaudeAssistantError.
Block::ErrorClass carries the native error category separately from Block::Stop.
A category or stop reason may be missing. Neither establishes retry eligibility.

Visible fragments follow native block order. The final visible record carries
the stop reason when present. If the last fragment is diagnostic-only,
the reader emits a separate record for native stop or error evidence. Thinking and redacted thinking are skipped,
including inside result arrays. With `reasoning_placeholders()` a top-level
thinking block instead yields an empty `Kind::Reasoning` record at its index,
and later records from the line move up by one. For verified standard
Anthropic sessions, [provider summaries](provider-projection.md) use the
same positions. Attachment references are inert. Inline media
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

## Session scope

With `expect_session`, metadata, content and joint reads advance over all
lines before the first valid main-session `sessionId` without projecting
them. This includes sidechains and lines that cannot be decoded within
the record limit. These lines consume the physical page budget but cannot
seed usage, UUID or request history. A page may advance with no events and
no confirmed session. A conflicting main ID returns `SessionMismatch`.
After confirmation, ID-less records and sidechains remain eligible.

To avoid assigning a later ID to earlier records, pinned reverse pages,
`at_line` and `at_end` probe the prefix through the first root or the seek
boundary, using at most one additional `limits.bytes` window. If neither
fits, `InvalidLimits` asks the caller to increase that budget or poll
forward from the beginning. Keep `record_bytes` fixed. Forward polls
including `poll_both` need no extra prefix scan.
