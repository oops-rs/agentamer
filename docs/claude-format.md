# Claude Code transcripts

[Claude Code's session documentation](https://code.claude.com/docs/en/how-claude-code-works)
describes plaintext JSONL in the projects directory. A resume appends under
the same session ID. The installed 2.1.347 CLI help also confirms that
`--fork-session` creates a new ID and persistence can be disabled. Select
one file explicitly. A fork needs its own cursor. Never sum across forks
as if their shared history were separate requests.

## Evidence and interpretation

The following record layout is private. Reference evidence includes
`senate-machine` at `3f486769`, specifically `timeline/claude.rs`,
`timeline/tests.rs`, `stats/scan.rs`, and `daemon/claude_recovery.rs`.
Synthetic records exercise these mappings. A version probe alone cannot
establish that every build or provider writes the same fields.

* Read newline-terminated records in byte order, then content blocks in
  array order. An incomplete final line remains pending. Treat `timestamp`
  as recorded wall time, never an ordering key. `sessionId` names the
  conversation. Record `uuid` and `parentUuid` can describe branching.
  The file is a log of activity, including abandoned branches. Reconstructing
  the active path requires a consumer-selected tip and a parent index.
* Assistant content may contain text and `tool_use`. Match a user
  `tool_result.tool_use_id` to the invocation ID. User-role records can
  also represent injected context. Attachments such as queued commands
  and hook context cannot prove who supplied a message. Neither a user
  role nor a tool result establishes an explicit human turn.
* The [Messages API cache contract](https://platform.claude.com/docs/en/build-with-claude/prompt-caching)
  defines disjoint uncached, creation and read input. Add all three once
  using checked arithmetic. Missing components leave effective input
  unknown, unlike the reference scanner's zero fallback. Output is the
  reported total. Neither a current context size nor a window follows
  from a model name. Thinking blocks are excluded from message evidence.
* Assistant `message.usage` describes a generation, not each block.
  `requestId` and `message.id` are empirical correlation keys. Streaming
  updates are observations of the same generation. Distinct retry IDs
  can represent distinct billable requests even with identical counts.
  Synthetic responses and API errors do not establish generation usage.
* System `compact_boundary` and `microcompact_boundary` are different
  evidence. The `isCompactSummary` user record carries summary data,
  never another full boundary. A missing boundary leaves compaction
  unconfirmed. A smaller input, changed model, new ID or resume does
  not imply history replacement. Interruption cannot be reliably inferred
  from silence, missing usage or arbitrary user text.

* Claude Code 2.1.350 to 2.1.357 also writes rows for itself: titles, modes,
  request logs, file snapshots, queue operations, turn timing and similar.
  These exact types are `Kind::Metadata` and never expose their contents,
  which can include prompts and account IDs. The same applies to internal
  attachments such as the environment, skill listings and reminders. They
  keep `uuid` and `parentUuid` because later messages can link to them. An
  enqueued prompt is not evidence that the model received it. Any other
  top-level type or system subtype is `UnknownRecord`.

## Limits and local check

An isolated 2.1.347 fake-provider run produced assistant records with
`parentUuid`, `isSidechain`, `uuid`, `timestamp`, `sessionId`, `requestRef`,
`message.id` and `message.usage`. The synthetic components 20, 10 and 7
give 37 effective input tokens, with 3 output and 0 reported thinking.
The fake MCP success record omitted `is_error`. Absent a status or exit
code, status remains unknown. A nonzero exit code or explicit error is a
failure and interruption takes precedence. Prefer captured stdout and
stderr only for a single result per record. Otherwise use block content.
Byte counts and fingerprints cover decoded text joined with newline or
reserialized JSON input. They cannot establish file identity or equivalence
across different representations.

The first observation prefers `requestId`, then `message.id`, then
`requestRef`. Keep a rolling 128 message/request pairs for root records.
When an explicit request ID appears midstream, retain the original accounting
key. A different explicit request ID starts a separate attempt. An update
with just the message ID follows its most recent attempt. Updates with no
overlapping identifiers or a late link between two already counted requests
cannot be reliably merged. No identity
produces a diagnostic. Sidechain records remain labeled in the stream.
Replayed UUIDs within the last 128 distinct records suppress duplicate
content and boundaries while allowing usage updates. Without that check
a duplicated boundary would start a second segment. More distant replays
require consumer-side persistence. The parser limits metadata labels to
256 bytes and assistant/user content to 256 blocks per record. Use a
separate cursor for each file, including any selected subagent log.

Both provider and message IDs can be omitted on later streaming records.
The alias window also associates requestRef with the original key so a
reference-only observation can link to a subsequent message and vice versa.
Different explicit provider IDs still identify separate attempts. Sidechains
do not modify root aliases. Negative and noninteger counts are malformed.
For partial corrections the aggregate recomputes effective input from all
three merged components. An unrepresentable sum remains absent and increments
diagnostics. A standalone event retains only the counters on that record.
Opt-in argument fingerprints use recursively sorted JSON object keys, even
when the consumer enables serde_json's preserve_order feature.
