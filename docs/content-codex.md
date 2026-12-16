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
  `Unsupported`. Reasoning records supply no text, including their summaries.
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
* Unknown record types return a diagnostic. Extra fields are ignored.
  World state, retained context and tool definitions remain outside projection.

The synthetic unit test `metadata_ablation_and_physical_replay` feeds both
paths a user mirror and two identical-window installations. Metadata emits
one boundary and summary. Content emits the mirror and both pairs, five
records total, without expanding replacement history.
