# H4.1 architecture review and performance

The comparison baseline is e31246f439daee28eb882a1a04797d6ab6e593ec.
Measurements use SDK source acd18d5d6043190696d429347148523ef4d85cc7.
The local package version and feature defaults are unchanged. Everything
here uses isolated synthetic data. No real provider or UI behavior was tested.

## Which path to use

* Use HandoffIndex::select for a delivery selection plus a borrowed iterator
  of exact authorized omissions. Consume only the detail you need. Drop the
  iterator before mutating coverage or the index. It uses the same target,
  source and deterministic policy snapshot. An unconsumed iterator means
  **unknown detail**, never zero omissions. It never advances coverage.
* Use HandoffIndex::plan for a complete owned omission list. Plan dereferences
  to Selection. Receipt::begin now takes &Selection and existing calls with
  &Plan coerce. Explicit function signatures and associated method references
  may need updating. No public Timeline engine is added.
* Maintain an authorized index for each logical branch in host storage.
  Reuse it for keyed edits. The SDK keeps only a sparse set of interrupted
  orders in addition to the existing index. First and latest eligible items
  come from ordered traversals. A selection stops filling when its byte
  allowance is exhausted. No table of candidate strings is built. References
  resolve by logical ID and revision after scope and fresh authorization checks.
* For coverage, each traversal compares actual (ID, revision) pairs. After
  an order reversal or eight skipped keys it falls back to ordinary exact
  membership tests. No permission or delivery fact comes from an interval.
  Policy evaluation can repeat or skip items. Use a stable, pure snapshot,
  never a stateful approval prompt. Recheck real permissions at dispatch.
  No per-target cache of approval decisions is kept.

Selection is **not constant time**. A missing role, many oversized items,
dense coverage or denials can force scans. Full omission enumeration still
visits all items. The base index, positive delivery evidence and completed
operation registry still grow with history. Keeping a versioned host index
avoids rebuilding the eligible source on every append. A bounded tail alone
would miss older priority messages or obscure a changed authorization.

## Review and migration

Independent read-only reviews covered the baseline, 182d2ff, then acd18d5.
The reviewer identified two correctness defects and an incompatible draft
receipt format. Regression tests and benchmark verification were run separately.

1. An excluded observation from a replaced source could leave old content
   available. The generation check now precedes role and block filtering.
   Conflicting generations block planning and reference lookup until Reset.
2. A partially acknowledged native batch could append earlier messages after
   later ones. Pending keys now preserve payload order. Partial evidence
   records the positive keys. A non-prefix acknowledgement enters HistoryGap
   and blocks all sends on that receipt. Preserve the receipt for audit and
   reconcile before binding a new generation. Injected requires proof of
   ordered placement. Chronology applies within each payload. A later budget
   may make older omissions selectable. The host must explicitly treat that
   as attributed backfill, decline it or rebuild a fresh target when global
   append order matters.
3. **Do not restore earlier draft receipts in any encoding.** Require a
   separately validated host storage version before decoding. Named JSON
   now requires pending_in_wire_order. Positional encodings can ignore that
   rename and old stage indices have different meanings. Archive old records
   and reconcile from the original manifest and provider evidence. Never
   erase a pending real turn or assume an empty receipt makes replay safe.
4. The receipt validates its own target and sequence. It cannot invalidate a
   frozen selection after a policy or source change. Require an immutable
   attempt ID distinct from the evolving fence. Compare the stored source
   snapshot, exact selected keys, policy version, target generation and
   payload identity within the host's dispatch lease before **each** send,
   including BeginTurn. The host must also prevent duplicates across targets.
   Tests simulate two competing snapshots, delayed ACKs, policy-only
   revocation, redaction, fork isolation and a host pause or target rotation
   when retention after compaction is unknown. No compaction proves delivery.
   Authorized local Tool/Detail revisions remain independent of the export
   allowlist. There is no automatic removal of already delivered content.

## Findings

[Baseline stage samples](profile.csv) isolate eight runs at 100k turns with
the original delta fixture. Excluding the first, scan median was 3.247 ms,
selection and rendering 0.168 ms and building omissions 3.154 ms. The two
vectors had final capacities of 8,388,608 and 14,680,064 bytes. Reallocations
help explain the earlier 47.2 MB of cumulative allocation traffic.

[Matched samples](samples.csv) and [all warm results](results.md) cover both
payloads. At 100k turns, empty destination, native selection went from
5.036/5.241 ms p50/p95 to 0.170/0.184 ms. Allocation requests fell from
47.178 to 1.041 MB, retained plan memory from 14.700 MB to 20.14 KB.
Inline went from 5.143/5.414 to 0.227/0.238 ms. At 250k turns the native
median was 0.160 ms while the live process still held about 212 MB before
planning. These figures measure selection when the caller skips detail.

The matched controls at 100k hold selection constant. Streaming every native
omission took 2.943 ms with 1.041 MB allocated. Collecting them required
3.473 ms and 30.401 MB. The previous eager implementation took 5.036 ms and
47.178 MB. This separates skipping enumeration from avoiding materialization.

[Before ordered coverage lookup](before-lookup.csv) shows a regression for
dense coverage. Missing early user items forced a long search. Lazy native
selection took 9.38 ms versus 8.31 ms at baseline. After the cursor change
the matched medians are 1.828 versus 8.340 ms. The two lookup runs are
separate batches with the same baseline. Only the plan lookup changed on
the measured path. The accompanying receipt storage change does not run
during selection. Dense native eager collection still peaked at 116.77 MB
versus 116.23 MB for baseline. Median reset ingestion at 100k was 212.06 ms
versus 211.49 ms. A few 10-turn cases regressed slightly, including sparse
inline planning from 35.4 to 38.3 microseconds. Avoid extrapolating small
differences or the favorable empty-target result to all workloads.

## Method and reproduction

Use the [isolated environment](../README.md) and an existing offline cache.
The local git object database must contain all three revisions.

```sh
python3 -B scripts/portable/h41/profile.py > "$HOME/profile.csv"
python3 -B scripts/portable/h41/run.py "$HOME/before.csv" 182d2ff
python3 -B scripts/portable/h41/run.py "$HOME/after.csv" acd18d5
python3 scripts/portable/h41/summary.py "$HOME/after.csv"
```

The profiler instruments a throwaway baseline archive only. The comparison
builds two external Rust consumers from git archives. macOS 27.2 arm64,
Rust 1.100.1 release mode, Python 3.14.6. Each cell has four fresh processes,
reversing the variant order every round. Each process measures six updates,
alternating native and inline first. Raw data includes the first operation.
The table uses the other 20 observations and nearest-rank p50/p95. One update
feeds both channels, so the repeated update columns must be counted once.
Cold storage and physical I/O are unknown. Logical bytes use ContentPage.
CPU and allocator columns summarize warm plan medians. Updates have their
own CPU, allocation count and bytes in the CSV. Live bytes are the pre-plan
process total tracked by the Rust allocator. Retained bytes are the net live
increase with the result held. Peak is maximum process RSS sampled before
the parity rebuild. Instrumentation is active for all variants.

The seed-526 fixture uses two messages per turn, mixed English, CJK,
escaped code, emoji and a 90 kB outlier. Every 97th ID is denied. Empty,
sparse and populated read one additional pair per iteration starting at
N turns from a fixed file with five extra turns. Sparse confirms every tenth
eligible ID in the prefix, populated confirms all except multiples of 50.
These deterministic holes stress role imbalance. Revision applies a new
interrupted revision of the first covered logical slot without source I/O.
Reset invalidates and re-reads the entire N-turn view with empty coverage.
The stress cell uses 250k turns and empty coverage.

All timed samples compare wire checksum, budget, item count and logical input
against baseline. A skipped omission count is recorded as -1. After timing,
each process rebuilds its final view and checks exact wire equality, selected
and omitted keys and an independent eligibility partition. The raw controls
measure selection alone (lazy), complete iteration (stream), or full detail
collection (eager). None of these tests measure remote execution.
