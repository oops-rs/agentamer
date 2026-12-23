# Transcript contract

One explicit native source per observer. JSONL order is physical byte offset and
within-record index. SQLite order must use native step references where available.
Native IDs support semantic reconciliation separately from physical replay.
A poll owns no durable state. Commit its next cursor and consumer changes together.
Changed sources invalidate continuity. Never splice a reset into existing aggregates.

Request usage describes one generation. A snapshot or cumulative counter alone does
not establish another request. Cache-inclusive input is the last observed request
size, never authoritative live occupancy. Unknown fields stay absent. A checkpoint
is evidence of a boundary, a decrease in input alone is insufficient.

Only metadata leaves this interface. See [opt-in content](content.md) for a separate projection. Sidechains remain identifiable and separate.
The embedding application owns policy, retention, authorization and acceptance.

## Getting started

Select one or more of `transcript-codex`, `transcript-claude` and
`transcript-agy` with default features disabled. The first two need no SQLite.
All three work without Tokio, terminal emulation, native launches or a daemon.

```rust
use agentamer::transcript::*;
fn inspect(path: &std::path::Path) -> Result<ContextSnapshot, Error> {
    let reader = Transcript::open(Source::codex(path))?;
    let mut cursor = Cursor::default();
    let mut stats = ContextSnapshot::default();
    loop {
        let batch = reader.poll(&cursor, Limits::default())?;
        for event in &batch.events {
            stats.observe(event);
        }
        stats.pending = batch.pending;
        cursor = batch.next;
        // Commit cursor and stats atomically here. Retain them to tail later.
        if !batch.more { return Ok(stats) }
    }
}
```

For one full scan use `reader.context_snapshot()?`. To select Claude use
`Source::claude(path)`. For agy use `Source::agy_database(path)` or
`Source::agy_home(home, uuid)?` with an absolute home. Pin a known identity
with `expect_session`. Pinned Claude reads advance past unidentified
leading rows without emitting events or recording usage. The first valid
main-session ID must match. See [Claude scope](content-claude.md#session-scope).
Inspect the resulting ID even when no events were returned. A source constructor
selects a decoder, it does not prove compatibility. Check diagnostics before
using the result. See [Codex](codex-format.md), [Claude](claude-format.md),
[agy](agy-format.md) and the [standalone example](../examples/observe.rs).

## Tool categories

`event.tool_category()` maps a native tool name to a `ToolCategory`, such as
`Shell`, `Edit`, `Search` or `Mcp`. Matching is exact and per runtime, so an
unfamiliar name is `Other`. Codex `exec` is `Other` because it runs a script
that can do anything. Results often carry no name. Take the category
from the call with the same `call_id`.

Use categories for display and counting only. The name comes from the
transcript and says nothing about what a tool was allowed to do or did.

## Meaning and coverage

* Every count is over observed events only. File start does not prove session
  start. An empty history has zero observed requests and absent token fields.
  Diagnostics, pending data, missing token components and excluded sidechain
  events are separate signals. Never combine different sessions in one snapshot.
* `last_request` is the most recent counted usage. `last_snapshot` retains
  legacy last-only evidence independently. `reported` retains the latest
  cumulative counter. A decrease increments counter_resets, never a huge delta.
  `recorded` sums each present field independently and saturates on overflow.
  Check overflow and incomplete_requests. Cache ratio uses last-request read
  hits divided by inclusive input. Reasoning can be part of output.
* Growth is signed. Each observed full, micro or checkpoint boundary starts
  a segment. Micro counts are separate. Before/after are adjacent observed
  request inputs. For consecutive boundaries the earlier segment can have no
  following request. Collect boundary events to keep the entire series.
  Unanchored agy usage sets order_uncertain and suppresses boundary sizes.
  No authoritative live occupancy or token estimates are generated.
* Volume counts UTF-8 bytes of recognized representations, including runtime
  wrappers. Unknown records may use encoded line size. Missing sizes count
  separately. User is a role and does not prove human authorship. Turns count
  explicit starts. Last activity is the last supported timestamp in file order.

## Continuity and cost

Run synchronous polls on a blocking pool in an async application. Stop
between batches. No open handle, transaction or background worker survives
a poll. A full snapshot follows the moving end and can lag a busy writer.
Defaults are 256 source records, 16 MiB of input and 8 MiB per record.
Upper bounds are 65,536 records, 64 MiB and 32 MiB respectively. Allow space
for a complete JSONL record plus its newline. Insufficient budget for the
first otherwise admissible line returns InvalidLimits. Large records are
drained without retaining their complete contents. Oversize is reported
once at the newline. Malformed terminated records advance with diagnostics.
A final fragment, even valid JSON, waits for a newline. JSON tree decoders
also reject high structural density. See agy notes for lookahead and rechecks.

Version 1 cursors support Serde. Store only trusted cursor and aggregate
pairs, version the enclosing application record and reset on incompatible
schema changes. Key physical observations by source incarnation, position
and index. Crash recovery must replay from the last committed pair. Reusing
a batch against already advanced statistics can duplicate counts. The
aggregate replays at most 256 recent requests and boundaries on a correction.
Keep a consumer-owned ID index for exact whole-history deduplication.

A readable cursor does not establish that previously stored conclusions are
correct. See [Codex checkpoint migration](content-codex.md#upgrading-codex-metadata-checkpoints)
for the 0.2 sparse child-resume case. For mutable SQLite steps choose a
[step window](content-agy.md#choosing-a-step-window) before committing any state.
Keep metadata aggregates and content projections independently versioned.

Reset means discard the cursor and aggregates together, reauthorize the
source and rescan. A missing file, busy DB or I/O error leaves the input
cursor unchanged. JSONL continuity checks path, runtime, expected identity,
key, file identity (Unix device/inode or creation time elsewhere), length,
modification time at equal length and SHA-256 of the first and last 4096
committed bytes. This catches ordinary rotation and truncation. Arbitrary
in-place edits with growth, restored timestamps or reused identities can
evade bounded checks. Use `Source::verify_jsonl_prefix()` for a full
prefix check on stable mutable JSONL or rebuild from a stable snapshot.
The default reader accepts existing 0.5.0 bookmarks on the same
source with matching length, modification time and legacy digest. Persist
the returned cursor even on an idle poll to adopt the wider anchor.
If the file already grew, the old 512-byte windows can validate all
committed bytes only up to 1024 bytes. Beyond that, a legacy digest
requires Reset. Missing timestamps can likewise require a rebuild.
A matching timestamp is only a hint and cannot recover undetected past
edits. Invalidate stale derived indexes separately. Full prefix mode uses
a distinct binding and requires a fresh scan. Downgrades can reset.
See [H6](h6/README.md) for cost and recovery.

## Privacy and repeated reads

Only open files inside caller-authorized, trusted directory trees. The final
component must be a regular file. Unix JSONL opens use no-follow and
nonblocking flags. Parent symlinks, hard links, reparse points and hostile
path races need host confinement. SQLite can coordinate through WAL sidecars.
Parsing performs no network or model calls. The metadata path never exports message content. IDs, timestamps, model names and tool names are still untrusted private
metadata. Keep cursors private, including equality digests. Avoid logging
serialized state. Event debug output prints only position, index and category.

To compare reads explicitly enable `source.fingerprints(key)` with a
caller-secret 32-byte key. For recognized read tools pair calls and results
by call_id. Group by tool and identical argument HMAC-SHA256, retaining
segment numbers. Compare result HMACs only for successful paired results.
Unequal bytes can reflect wrappers or formatting. Missing fingerprints,
failed operations and unknown status are distinct from changed or equal
outputs. No path canonicalization or file reads are performed. Identical
arguments can refer to different files after a workspace change. Rotate
keys to avoid cross-session correlation. Repetition alone says nothing
about the necessity or quality of a read.

## Reading cache and capacity

For Claude, obtain `snapshot.last_request` and inspect cached, creation
and uncached separately. The input field includes all three when known.
`snapshot.cache_ratio()` returns None for unknown or zero input. For agy,
inspect Checkpoint separately from Full and Micro. A completed native
checkpoint is boundary evidence. It does not prove a specific replacement
strategy or a successful handoff. [Real compactions](compaction.md) show
why observed requests can differ from provider traffic.

For ACP use `AcpMetadata::Usage { size, used }` and compute remaining
capacity with `size.checked_sub(used)`. Missing updates leave occupancy
unknown. Never add occupancy to a transcript's recorded totals. The
[combined example test](../tests/acp_observer.rs) binds replay and native
usage to the same ID and verifies an idle poll. A caller tracking multiple
sessions must provide its own session and connection scope for ACP metadata.

Cursor version 1 requires the active parser's state and JSONL offsets
where applicable. Re-encoding through a build missing the selected reader
can discard fields and force InvalidCursor. Validate stored state against
a trusted source and reset after schema or fingerprint-policy changes.
Cursor validation detects structural losses, not deliberate forgery.
