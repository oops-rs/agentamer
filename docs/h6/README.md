# H6 · JSONL continuity

Historical measurements for bfcb63f. For 0.5.1 see the [cursor upgrade contract](../transcripts.md).

## Reproduction and responsibility

Agentamer v0.5.0 at `a636a7e92dd4a1d50b90dfddca6f3e9eff758f15`
(crate SHA-256 `2d833fce0c9e6e8a20656aff5aac392266e934e461ddb43859393aa753a19a74`)
with Senate `dcd90ca174e622c9e1470653e3e2bc6f21c15c2a` reproduced all
42 [H5.1 baseline files](../portable/h51/inventory.json) byte for byte.
The RC locks 0.4.1. Only an isolated export changed its workspace dependency.
The parity exporter retains historical labels such as native and agentamer_0_3_2.
Both JSONL paths now read Agentamer (timeline.rs near 139 and 328).

Replay the synthetic Claude and Codex lifecycle steps in order, zero-based.
A minimal reader reproduction consumes step-09.jsonl, writes step-10.jsonl
over the same inode between polls and resumes. Seq 5 changes from
`FIRST REPLY` to `first reply` while a new row arrives. The edited bytes
start at 1237 of 3968 and 1619 of 3350 respectively. Growth bypasses the
equal-size timestamp check. The old first and last 512 bytes still match.
The SDK accepted the continuation. Watch received only new rows. Search
resumed the reducer and never received a replacement for seq 5. A fresh
page saw lowercase. This reproduces without either host cache.

## Contract

Default SHA-256 input is the first and last 4096 bytes up to the cursor,
without overlap. This covers every byte through 8192 and keeps the cost
independent of history length. A middle edit plus growth outside both
windows **can still escape**. The negative control in jsonl_growth.rs
demonstrates it. For mutable inputs choose `Source::verify_jsonl_prefix()`
before opening. It hashes every byte before each edge, including during
resume from storage. Both modes use fixed scratch space. Within one poll
an identical verified boundary reuses its digest. Metadata, content,
reverse, at_end and joint reads share the anchor implementation.

Use stable files between observations. Neither mode locks writers, detects
edits beyond a bookmark (including already displayed newer reverse pages),
or supplies a multi-page snapshot. For arbitrary concurrent edits, freeze a
snapshot or fence publication by a trusted generation and rebuild on change.
Treat old nonempty 0.5.0 JSONL cursors and policy changes as rebuilds.
Invalidate existing host indexes once on migration even when no file changed.
The portable feature stays off by default. No change to agy or handoff policy.

## Host recovery

* Append and split lines retain prior rows. Restart restores Search and reopens
  Watch. Equal-size edits, rewrite plus growth, truncate/regrow and replacement
  invalidate dependent state when detected. Never append a new generation to
  an old reducer. Recheck access, discard queued deltas, reset sequence and
  rebuild from zero. Keep the original H5.1 fixtures frozen.
* RC timeline/comparison/parity.rs near 360 records a failed read as
  `error`. The daemon maps failed updates to a reset and closes the watch
  (daemon/session_timeline.rs near 262 and 350, source inspection only).
  At step 10 both candidate readers reset. Reopen immediately for a fresh page.
  The stock exporter waits for the next operation before repolling, so step 11
  can show a fresh batch in place of another reset.
* RC timeline/search.rs near 526, 632 and 656 skips unchanged stamps, tries
  checkpoints on growth and clears on a reader error with more=false. Step 10
  therefore has **zero** documents on the first candidate refresh. A second
  refresh without another write restores lowercase seq 5. Suggested Senate
  change: preserve typed Reset and run one bounded rebuild from zero or queue
  it explicitly. Keep failures unavailable and avoid retry loops. Never assume
  that an empty result proves the source was exhausted.
* The isolated recovery probe compares all 26 ordered Watch states with fresh
  pages and documents and usage with a separate clean index at every step.
  At step 10 it exercises the RC search visibility map (1/0/1 hits) and a
  simulated host gate on pages and Watch, clearing the view and re-reading on
  restoration. Only the host knows current grants. Check them before emitting
  cached data and on every resume. No live ACL, daemon or UI test.

## Running offline

Use an isolated HOME, cached toolchain and dependencies and a temporary target.
Set H6_SYNTHETIC to the transferred synthetic baseline directory only.

    cargo test --locked --all-features --test jsonl_growth -- --include-ignored
    sh scripts/h6/bench.sh /path/to/unpacked/agentamer-0.5.0 /tmp/new-h6-results

For each comparison export the pinned Senate commit to a new temporary tree.
Replace the root workspace agentamer version with a path to the unpacked
release or candidate, preserving default-features=false. For the third arm
add features=["portable-transcript"]. In that scratch tree run

    SENATE_PARITY_DIR=/tmp/new-output cargo test -p senate-machine --lib timeline::comparison::parity::export -- --ignored --exact

Append [recover.rs](../../scripts/h6/recover.rs) only to the scratch
crates/senate-machine/src/timeline/comparison/parity.rs and run
`cargo test -p senate-machine --lib timeline:: -- --nocapture`.
The recovery assertion deliberately fails on the old stale view.

## Incremental cost

[Raw summary](results.csv) and six per-process CSVs are from macOS arm64
release builds. Each child starts at EOF on 1024 or 65536 synthetic Claude
rows and alternates idle with a 1001-byte append. Exclude iteration zero.
CPU and peak RSS cover the entire child including setup and both operations.
Logical bytes exclude anchors. No physical storage or cold-cache claim.

| 65536 rows | Idle p50/p95 µs | Append p50/p95 µs | Peak RSS bytes |
| --- | ---: | ---: | ---: |
| 0.5.0 | 22.27 / 23.75 | 23.65 / 27.75 | 3801088 |
| Default | 28.02 / 31.13 | 43.44 / 47.75 | 3817472 |
| Full prefix | 111684 / 115391 | 223340 / 233179 | 3850240 |

All arms consume 0/1001 logical bytes. Default adds up to 8192 verification
bytes idle and 16384 on a normal forward append. Full verification reads
one old prefix idle and both old and new prefixes on append. Repeated small
pages can cost quadratic I/O. Prefer bounded checks for append-only logs.
Short timings vary with scheduling, especially the smaller run. Use these
30 warm samples as local examples, not service latency guarantees.
