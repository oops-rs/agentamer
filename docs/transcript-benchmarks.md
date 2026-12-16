# Transcript benchmark

These are earlier feature-branch measurements. For the integrated build,
see [RC measurements](rc-perf.md) and [dependency controls](rc-compatibility.md).


Run locally from the repository root. The example generates disposable files,
opens a writer only on its own synthetic SQLite fixture and makes zero model
or network calls. Fetch dependencies before running offline.

```sh
cargo build --locked --offline --release --no-default-features \
  --features transcript-codex,transcript-claude,transcript-agy \
  --example transcript_bench
BENCH_RSS=1 /usr/bin/time -l "${CARGO_TARGET_DIR:-target}/release/examples/transcript_bench"
```

The second command uses macOS time and an optional local ps sample.
On Linux use /usr/bin/time -v and omit BENCH_RSS. On Windows run the
example directly for elapsed measurements.

## Workload and controls

* Codex JSONL has one session header and 256 request/output pairs per nominal
  MiB. Each pair has a distinct response ID and 3,860 bytes of inline text.
  The first scan starts with an empty cursor immediately after generation.
  The filesystem cache may already be warm. No host cache purge.
  A warm full scan also starts empty. The snapshot folds a separate full scan.
* Incremental cases replay the same committed prefix for each timed sample.
  One appended output, then 100 appended records in total with 50 tool
  outputs and 50 usage records representing 25 distinct new requests.
  The exact-ID control adds a caller-owned HashSet prefilled with 25,600
  request IDs. It checks all 25 new IDs appear once. This scales with all
  observed IDs and only handles duplicate IDs on this fixture. The aggregate
  control includes cloning a bounded snapshot and checks the same request count.
  The keyed control uses the same input with a separately scanned cursor and
  synthetic HMAC key. All parser runs are metadata-only. There is no raw
  content export variant to time.
* Compaction adds a 4 MiB replacement item. Oversize adds a 9 MiB terminated
  line. Recovery includes detecting truncation and reading one fresh pair.
  The displayed recovery counters include the fresh scan only. The 25-source
  test polls independent 1 MiB files and includes spawning and joining threads.
* The agy fixture contains 1,600 user steps of 64 KiB each. The producer
  holds a WAL connection throughout. The final sample observes one more
  committed step. The reader rechecks the last two step rows even when idle.

Times are medians of the displayed repetition counts. Bytes are logical
Batch::bytes_read, excluding JSONL anchor reads and buffering, filesystem
metadata and SQLite page traffic. Cursor sizes include serialization to JSON
outside the timer. They vary with path and inode. The 25-source case reports
the last individual cursor size. RSS samples cover the process including allocator caches. The first four
are taken with the cursor and snapshot still live. The compaction sample
also retains the exact-ID set. The next two follow JSON and SQLite cleanup. Peak RSS and CPU
include fixture generation, the writer and the exact-ID control. No allocator
instrumentation or per-case CPU attribution.

## Results

Measured during development on macOS 27.2.1, Apple M2 Max, 12 logical CPUs,
96 GiB, rustc 1.100.1 aarch64-apple-darwin. Release profile with thin LTO,
one codegen unit, opt-level s and stripped symbols. Shared machine with
other builds in flight. Wall times vary with scheduling and cache effects.

```text
case repeats median_us polls bytes events hashes diagnostics cursor_bytes
# JSONL 1045846 bytes
first 1 1787.62 3 1045846 513 0 0 2373
warm 3 1488.38 3 1045846 513 0 0 2373
# snapshot 1646 us 256 requests
idle 101 32.08 1 0 0 0 0 2373
# retained RSS 2976 KiB
# JSONL 10463110 bytes
first 1 15470.00 21 10463110 5121 0 0 2741
warm 3 14947.29 21 10463110 5121 0 0 2741
# snapshot 17230 us 2560 requests
idle 101 33.25 1 0 0 0 0 2741
# retained RSS 3328 KiB
# JSONL 52329830 bytes
first 1 75109.42 101 52329830 25601 0 0 2997
warm 3 80785.92 101 52329830 25601 0 0 2997
# snapshot 87012 us 12800 requests
idle 101 34.38 1 0 0 0 0 2997
# retained RSS 3616 KiB
# JSONL 104681830 bytes
first 1 152843.92 201 104681830 51201 0 0 2999
warm 3 150971.75 201 104681830 51201 0 0 2999
# snapshot 173871 us 25600 requests
idle 101 33.38 1 0 0 0 0 2999
# retained RSS 3632 KiB
one 101 44.50 1 3953 1 0 0 2999
hundred 51 294.67 1 204180 100 0 0 2961
# hundred + exact IDs 285.50 us
aggregate 51 309.08 1 204180 100 0 0 2961
keyed 51 1380.96 1 204180 100 50 0 2960
compacted 5 3472.38 1 4194384 2 0 0 2960
# retained RSS 29440 KiB
oversize 5 4544.42 1 9437185 1 0 1 2966
recover 51 49.29 1 4132 3 0 0 688
# retained RSS 79728 KiB
idle25 21 577.38 25 0 0 0 0 2373
db-first 1 596926.29 7 106061518 1601 0 0 706
db-warm 3 578178.79 7 106061518 1601 0 0 706
db-idle 51 899.75 1 131102 0 0 0 706
db-wal 51 1437.79 1 196653 1 0 0 706
# retained RSS 84784 KiB
        5.66 real         4.42 user         0.82 sys
            87048192  maximum resident set size (bytes)
```

On this run the warm 100 MiB scan took 151 ms. Idle polls across sizes
took 32–35 µs with zero new bytes, plus two 512-byte anchor reads on
these files. A 100-record refresh took 295 µs. Adding exact ID checks
gave 286 µs, too small a difference for a reliable cost estimate here.
Snapshot aggregation took 309 µs and keyed output fingerprints 1.38 ms.
These are independent controls on the same prefix. The agy idle poll
reconciled 131,102 bytes and cost about 1 ms. Changing the tail row sizes
changes that cost even with no new rows.

The 100 MiB JSON snapshot and idle case left RSS at 3,632 KiB, but large
record generation and repeated polling drove process RSS to 79,728 KiB
after recovery. Do not infer the live Rust allocation count or a worst-case
memory guarantee from RSS. The scanner's per-record bound matters independently
of the total file size.

Source-derived counts for these fixtures are one JSONL file open or one
SQLite connection per poll, including an extra open for the failed stale
poll in recovery. The DB full scan uses 34 top-level SELECTs across seven
polls. Each poll checks schema and identity and queries two ordered indexes.
All but the first additionally check the step tail. An idle or WAL refresh
uses five SELECTs. These counts exclude transaction commands, SQLite internals,
sidecar opens, metadata checks and producer activity.

For the separate Senate comparison see [migration](senate-migration.md)
and scripts/differential.sh. Its workload and output contract differ.
For independent feature builds see [consumer sizes](transcript-sizes.md).
