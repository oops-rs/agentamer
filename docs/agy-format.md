# Antigravity conversation evidence

## Evidence and assumptions

This is a private format. Baseline evidence comes from the Senate
`timeline/agy{,/proto}.rs` implementation for CLI 1.5.15 and its synthetic
fixtures. Independently checked the local 1.5.31 executable's embedded
Protobuf descriptors and SQL strings without opening any user conversations.
To repeat, locate the length-delimited descriptor names below in an offline
copy of the executable, inspect FieldDescriptorProto name (1), number (3),
type (5), type_name (6) and EnumValueDescriptorProto number (2), and compare
the embedded CREATE TABLE statements. No vendor stability guarantee or
real model run is implied. CLI 1.5.30 has historical observations only.

* The version-1 SQLite root uses trajectory_meta.trajectory_id and cascade_id.
  The CortexTrajectoryType descriptor defines USER_MAINLINE (1) and CASCADE (4).
  These are the two layouts represented by the reference fixtures. Do not use
  the separate TrajectoryType enum, which assigns CASCADE a different number.
  Parent references
  and CortexTrajectoryMetadata parent_conversation_id (5) or conflicting
  root_conversation_id (6) indicate a non-root or ambiguous source. Only
  an explicit declaration opens a [sub-agent](#sub-agent-conversations).
  No child database traversal. Subtrajectory pointers do not authorize
  opening their targets. executor_metadata holds opaque indexed data, with
  no independently established request accounting contract. Neither presence
  nor the separate generated brain transcript JSONL is needed for this reader.
  Those sources are unsupported, avoiding overlap with the native database.
* gen_metadata.data holds generator metadata. Repeated uint32 step_indices
  (2) associates a generation with steps. chat_model (1) carries
  ChatModelMetadata.usage (4) and chat_start_metadata (9), whose created_at
  (4) is a Timestamp. ModelUsageStats tags are model enum (1), input (2),
  output (3), cache write (4), cache read (5), API provider (6), thinking (9),
  response (10), response_id (11). Only API_PROVIDER_GOOGLE_GEMINI (24)
  uses the empirically established sum of input and cache components.
  This interpretation follows prior observations, not a descriptor guarantee.
  Total output includes thinking. No authoritative context window.
* steps.idx orders steps. Step.type (1) and status (4) mirror columns.
  Metadata.created_at (1) is a Timestamp. User input 14 (field 19),
  planner response 15 (20), error 17 (24), checkpoint 23 (30),
  generic tool 132 (140). Metadata.tool_call (4) and modified_tool_call
  (29) carry ID, name and JSON arguments. GenericStepResult.result (1)
  is inline text. Its Any payload (6) may identify a RunCommand.
  External full_output_uri is never followed. Planner thinking is excluded.
  CHECKPOINT describes included step ranges. A completed checkpoint is
  evidence for compaction. A drop in subsequent input alone is insufficient.
  No fixed threshold, turn boundary or resume notification is inferred.
* Partial wire decoder versus generated messages. The reader only needs
  selected scalar fields and borrowed slices. Generated code would require
  maintaining a private schema or a descriptor extraction step, and decoding
  unnecessary prompts could copy large sensitive strings. The bounded reader
  trades full type coverage for zero added Protobuf dependencies. Unsupported
  groups and invalid wire data are rejected. There is no measured comparison
  to generated code.

## Sub-agent conversations

agy stores each sub-agent in its own database. Local 1.6.3 databases record
the parent in field 5 and the first conversation of the chain in field 6,
with an empty parent_references table.

```rust,ignore
let source = Source::agy_database(path)
    .expect_session(child_id)
    .agy_child_of(parent_id);
```

Authorize every child on its own. Access to a parent grants nothing, and
no reader follows a parent to its children. Use `agy_lineage` on a database
the host has already selected to see which IDs it records. The file makes
that claim itself, so compare it with the IDs the host expects.

* The recorded parent must equal the declared one on every read. The first
  conversation of a longer chain is not the parent. A different parent, or
  a main conversation opened as a child, returns `SessionMismatch`.
* A child must name both ancestors, and neither can be the child itself.
  Other combinations stay `Unsupported`.
* All events are `sidechain`, so `ContextSnapshot` excludes their usage. The
  first metadata event carries the parent in `parent_id`.
* Cursors belong to the declared parent. The rule applies equally to
  metadata, content, joint reads and live follows.

## Observation and recovery

Choose a trusted directory and an explicit file. The session is the cascade ID,
independent of filename. Pin it with `expect_session` when known. The reader
rejects final symlinks and special files, including existing WAL, shared-memory
and journal paths. Keep the directory protected against concurrent hostile
renames. SQLite opens read-only with NOFOLLOW, trusted schema disabled, 25 ms
busy timeout and no close checkpoint. WAL coordination can still need
writable sidecars. The reader never enables immutable mode. Each poll opens
one connection and drops both transaction and connection before returning.
Dropping the reader requires no asynchronous shutdown.

A version-1 database must have one root trajectory, no parent references,
ordinary metadata and row tables, integer primary indexes and supported
step format 0. A declared sub-agent follows the same rules. The optional main trajectory metadata blob is limited to
1 MiB. Model strings represent numeric enum codes. Timestamps are decimal
Unix seconds with nine fractional digits. Legacy integer times use a
seconds/milliseconds heuristic at 10^12. Other timestamp encodings such
as text can leave time unknown without discarding a valid request.
Absent individual scalar counters remain optional. A partially present
input group uses proto3 zero defaults for omitted parts of the sum.

* Initial Metadata is position 0, index 2. Step positions are twice idx.
  Generation positions are twice idx plus one. Tool call and result indexes
  are 0 and 1. **Use emission order**, never numeric position sorting.
  The reader merges index-ordered streams, placing a generation immediately
  before its first associated step or the next higher step. Usage native_id
  identifies that anchor as `step:N`. A missing anchor leaves cross-table
  order unknown. No timestamp sorting. A late crossing or unanchored generation
  immediately following a previously emitted step requires a reset. Inconsistent
  associations within a single scan can be unsupported.
* By default each poll rechecks the last two consumed rows per table.
  `Source::agy_step_window(W)` expands only the step checks to W rows.
  Use 2–64 rows and W × record_bytes ≤ 64 MiB. Generation checks remain
  at two. A width change requires rebuilding. The checks use truncated
  SHA-256 digests, including status and available blob data. A changed tail
  or replaced identity returns Reset. Discard prior aggregates and rescan.
  Keep record_bytes fixed. Mutable rows outside this horizon, backfills into
  old gaps and same-size edits to skipped oversized blobs may escape detection.
  Schedule fresh scans for exact reconciliation. The last 128 response IDs
  suppress repeats. Conflicting counters under one ID are ambiguous.
  Cursor digests are sensitive equality evidence. Keep them private.
* The payload budget allows progress on one whole record and an additional
  merge lookahead. In addition to the requested rows and bytes, allow at
  most two lookahead rows and W + 2 reconciliation rows, each bounded by
  record_bytes. bytes_read counts fetched payload and metadata blobs,
  including rechecks, excluding schema queries, trajectory identity and
  SQLite page overhead. Two identity/schema SELECTs, two stream SELECTs
  and up to two tail SELECTs run per poll, plus transaction management.
  SQLite values have a separate 64 MiB length limit. Malformed schemas and
  SQLite-level errors can reject a poll. Per-row wire errors instead yield
  a diagnostic and advance to the next index.

## Controlled comparisons

Run `cargo test --locked --no-default-features --features transcript-agy`.
The live WAL fixture sees zero committed requests before writer commit and
one afterwards. An immutable connection still sees zero. Updating the row
invalidates the cursor. The checkpoint fixture brackets 102 and 13 input
tokens and repeated response identity contributes only once. This is a
synthetic interpretation check, not evidence of a production threshold.
Single-record polls with a one-byte target reproduce the full sequence.
The same inline result reports 14 bytes with and without a fingerprint key.
Only the keyed observation exposes a digest. A failed or pending checkpoint
does not represent completed compaction.
