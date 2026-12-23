# Codex content projection

Enable both `transcript-codex` and `transcript-content`. The projection shares
the [rollout decoder](codex-format.md) and its thread filtering, size checks,
usage fields, shell-header heuristic and tool correlation. It processes one
physical line at a time. Use source position and within-line index for identity.
Native item and call IDs can recur. Message mirrors have their own positions
and can have the same role and text as response items. ContentOrigin::CodexNotification distinguishes event_msg records
from direct response items. Only IDs present on the record and scanner-supplied session and
sidechain context are available. Use the stateful metadata reader for accounting.

* Message fragments preserve array order. Image URLs, local paths and file
  references are opaque. Inline data URLs and unrecognized fragments become
  `Unsupported`. Reasoning records supply no text by default. See
  [provider summaries](provider-projection.md) for the explicit opt-in.
* Arguments keep string inputs verbatim. Objects and command vectors use JSON,
  so array boundaries survive without assuming shell quoting. Command extraction
  from encoded JSON is best effort. Output retains runtime headers.
* Command completions can carry command and output together. FileChange maps
  yield one diff per path in decoded map order. Adds supply after text, deletes
  supply before text and updates supply a unified diff. A move_path also emits a Move block. WorkingDirectory
  carries an explicitly recorded cwd. Custom apply_patch input stays a whole patch.
* A failed turn can produce an error followed by completion. ErrorClass blocks
  carry error categories. Stop blocks carry interruption or finish reasons.
  A repeated session header cannot clear a known subagent scope by omitting
  its parent. Reverse seeks still depend on the initial usable header.
  Compactions expose their message as summary text and skip replacement
  history. Repeated physical installations remain visible.
* McpToolCall items become a tool named `mcp__<server>__<tool>`, with raw
  arguments, text output and any error. Server-defined arguments never become
  a Command. `isError` or a failed status is a failure. ImageView becomes
  `view_image` with the path as an attachment. A script can make these calls
  without a response item, often with only a completion. Like FileChange,
  they appear in content and not in the metadata reader. Correlate by call ID
  before counting.
* Unknown record types return a diagnostic. Extra fields are ignored.
  World state, retained context and tool definitions remain outside projection.

The synthetic unit test `metadata_ablation_and_physical_replay` feeds both
paths a user mirror and two identical-window installations. Metadata emits
one boundary and summary. Content emits the mirror and both pairs, five
records total, without expanding replacement history.

## Display and evidence

Within one source incarnation and projection, keep the original
`(event.position, event.index)` with each record. Position is the byte
offset of the line start. Index starts at zero within that line. For example,
a failed completion can produce an error at index 0 and completion at index 1.
A page limited to one physical line can contain both.

A viewer can hide metadata or collapse mirrors for display. A skipped
`agent_reasoning` notification still occupies bytes, and a projected
`reasoning` item has empty blocks. Neither supplies display text. With
`reasoning_placeholders()` that record, and an `item_*` Reasoning
notification, has `Kind::Reasoning` instead of `Kind::Metadata`. Keep the
coordinates and origins of both a direct message and its notification when
grouping them. Equal text alone cannot establish that two messages represent
one action. Any visible numbering belongs to the viewer and can change as
older pages arrive. Use the reader's cursors for paging.

## Upgrading Codex metadata checkpoints

With a child header followed by a same-thread header lacking child markers,
0.2.0 cleared child scope on the second header. A 0.3.0 scan starting before
that header preserves known scope. A saved 0.2.0 metadata cursor from after
that header can still deserialize and continue with main-thread scope.
The false flag alone also occurs on genuine main threads. Source continuity
does not establish correct historical classification.

For potentially affected checkpoints, discard the metadata cursor and its
aggregate together and replay from the beginning of the authorized rollout.
Changing only the flag cannot remove requests already counted. In a synthetic
rollout with two usage records after the sparse header, a 0.2.0 checkpoint
after the first request yielded two counted requests on 0.3.0 continuation.
Restoring only child scope left one counted request. Full replay counted zero.
A main-thread control counted both. This concerns metadata accounting.
Content cursors were introduced in 0.3.0.

Freeform `apply_patch` calls retain the entire input in `Block::Arguments`.
Each unprefixed Update, Add or Delete File header supplies a `Block::Diff`
path in source order. The patch sections concatenate to the original input,
including line endings and outer markers. Without a recognized path there
is one pathless diff. More than 4096 file sections yields an oversized
diagnostic. Paths are untrusted text and are never opened.
