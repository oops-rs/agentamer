# Codex rollout evidence

The following implementation details were checked against the local Codex
0.178.0 source at `1227bfa244` under `codex-rs`. They describe private
persistence formats. CLI version output alone cannot validate a transcript.

* `history/src/rollout_payload.rs` defines the JSONL envelope, tagged by
  `type` with a `payload`. Read in file order, retaining the outer timestamp
  as supplied. Newline is the observation boundary even for the final record.
  A timestamp collision is not identity.
* `protocol/src/protocol.rs` defines SessionMeta. Its `id` is the selected
  thread. The `session_id` may instead identify the root shared by children.
  A parent thread and fork ancestry have different meanings. Resuming can
  append to an existing file without a new session marker. Do not infer a
  restart from a gap or a new model in `turn_context`. Legacy `task_started`
  and `task_complete` have `turn_started` and `turn_complete` aliases.
  `turn_aborted` is a separate interruption.
* `core/src/session/turn.rs` handles Completed by recording the response
  before updating sampling usage. In `core/src/session/mod.rs`,
  record_response_token_usage persists `token_usage_record` with response,
  turn, thread, optional model, provider usage and thread counters.
  Incomplete responses with usage and compaction calls can also be recorded.
  A response is evidence of spending, never proof of success. Input already
  includes cache hits. Preserve cache writes and reasoning as breakdowns,
  without increasing input or output totals.
* `event_msg.token_count.info` exposes window, last and total usage snapshots.
  Rate limit events can refresh the same snapshot. Recomputed history estimates
  (`recompute_token_usage`) and forced-full states (`fill_to_context_window`)
  can give a positive total with zero component counts. These do not establish
  new requests. Legacy snapshots lack a response ID. Even monotone changes
  cannot establish how many intermediate requests were missed.
* `core/src/compact.rs` installs replacement history before recomputation and
  completion notification. `rollout/src/policy.rs` persists
  `context_compacted` in legacy mode. Count the installation once. Its
  embedded latest usage and replacement items describe replay state.
  Window IDs can be strings, generated allocations or legacy numbers
  (`protocol/src/context_window_id.rs`, `history/src/rollout_payload.rs`).
* `response_item` messages are role-labelled input or output. In particular,
  a user-role item may contain application context. Function and custom
  tool outputs correlate by call ID. Command execution in code mode can
  additionally appear as an item completion. Shell exit text is heuristic.
  Reasoning, encrypted content, media, replay metadata, and dynamic tools
  are outside message extraction.
* `rollout/src/policy.rs` saves `raw_response_completed` only for the separate
  auto-review (guardian) model. Its response IDs have no `token_usage_record`,
  and the thread total excludes them. The reader reports the row as metadata
  without usage, so review spending is **not** in any Agentamer total.
* A `compaction` response item carries encrypted history. Reviewer threads
  start with one inherited from their parent. It is metadata. Only a
  `compacted` record or its legacy notification is a boundary.
  `additional_tools`, `configuration_update`, `ContextCompaction` and
  `clock.sleep` are metadata too.

## Observation limits

Agentamer treats the first valid response record as the transition to
request-level accounting. From then on token-count notifications provide
window updates only. This follows the observed writer order. Downgrading
a writer in the middle of a rollout can omit later snapshot-only activity
from the request count. Before this transition, changed cumulative
snapshots accompanied by last usage are **inferred** requests. Repeated
unchanged cumulative state and last-only records remain snapshots. Without
IDs it is impossible to distinguish a zero-cost request from a repeated
snapshot. Replay order reversed relative to the writer is unsupported.

Two consecutive installations can occur with no sampling between them.
The parser retains the latest installation IDs and suppresses a matching
replay plus a following legacy notification before the next request. A
notification alone is treated as a boundary. Reordered notifications,
missing installation records and distant replays of old windows can be
ambiguous. Generated windows use the stable allocation tuple
`window:ordinal:value` rather than the model-facing alias.
Resume metadata and embedded prior history are skipped, so counts cover
only the observed portion of a rewritten history.

Command completion without a start contributes a result only. Byte counts
measure concatenated supported text blocks, including runtime wrappers.
Textual exit codes are recognized only inside the initial Chunk ID header.
A tool output without status evidence stays unknown. A fork is evaluated
in file order without reconstructing its ancestor's history. Foreign
thread IDs are excluded. A second session header for the same thread is
reported as a resume hint. A silent resume has no such event.

## Synthetic history ablation

Run on Apple M2 Max with rustc 1.100.1 in the shared build environment.

```sh
cargo test --locked --release --no-default-features --features transcript-codex --lib history_ablation -- --ignored --nocapture
```

The same 2,687,050-byte line contains 65,536 synthetic replacement messages.
Each measurement decodes it five times and checks the new window. Parsing a
complete JSON tree took 81.59 and 80.13 ms. The selected metadata decoder
took 59.20 and 135.41 ms. After bounding window metadata and adding the
response replay guard, the same experiment measured 74.51 and 67.74 ms
for the tree, 49.00 and 48.41 ms for the metadata decoder. Shared-load
samples do not establish a general time advantage.
Borrowing the payload and skipping unselected fields avoids materializing
65,536 message objects. It still traverses the encoded bytes for JSON syntax
and still requires a complete bounded line buffer.

The cursor keeps up to 256 response IDs so a replay cannot rewind the
model attached to subsequent events. Individual usage events still carry
their original native evidence. Apply the aggregate's bounded upsert
semantics or persist a larger response index for longer replay distances.
