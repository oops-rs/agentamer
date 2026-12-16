# Native transcript release measurements

Run from the repository root on macOS or Linux. Set BASE to an exported
8293352 tree and CANDIDATE to the source to test. The driver uses temporary
path consumers, a local target directory and a pinned consumer lockfile.
Run serially. Repeat each command with `--tools` for the 100 MiB tool-output
workload and save as `*-tools.csv`. Add `--smoke` for 1 MiB or `--format agy` for one reader.

```sh
BASE=$(mktemp -d)
git archive 8293352 | tar -x -C "$BASE"
CANDIDATE=$PWD
bench=scripts/content-bench
python3 "$bench/run.py" "$BASE" metadata > control.csv
python3 "$bench/run.py" "$BASE" reference > reference.csv
python3 "$bench/run.py" "$CANDIDATE" metadata > off.csv
python3 "$bench/run.py" "$CANDIDATE" enabled > enabled.csv
python3 "$bench/run.py" "$CANDIDATE" content > content.csv
python3 "$bench/report.py" control.csv reference.csv off.csv enabled.csv content.csv
```

All three transcript readers are enabled together with default features disabled.
Enabled and content use the same feature set including transcript-content.
Each fixture is generated in a separate process. Payloads contain an eight-digit
ordinal and ASCII padding. Codex uses a session header followed by user input
blocks, Claude uses user text blocks with session ID on every row, and agy
uses SQLite type 14 steps with nested protobuf 19/2 and metadata 18 04 (hex).
The 1, 16 and 100 MiB histories use 4 KiB messages. The second 100 MiB
history holds 100 one-MiB messages to isolate large payload handling.
Tool fixtures replace the large messages with Codex function_call_output,
Claude tool_result and agy type 132 with nested field 140/2/1. Each agy
step also emits a tool call. Throughput counts only returned output text.
This synthetic workload excludes attachments,
mixed roles, pathological input, concurrent writes and live profiles.

The reference streams owned strings from serde_json values or an ordered
SQLite query with an independent decoder for the generated step layout.
Reference and content verify every byte against the ordered generated sequence
in a separate pass. Timed scans consume owned output via black_box and check
counts. The reference omits cursor validation, source identity, metadata
projection and paging. Its throughput measures a minimal text extraction cost.

* Replay uses default forward limits from an empty cursor, excluding source
  construction for Agentamer. Latest includes a fresh open and returns 64
  payloads (8 for the large case). Before reads the immediately preceding
  page while retaining latest. Both pages are checked against expected ordinals.
* Idle repeats the end cursor. Append reuses it after one committed insert
  of the same width. Reset times detection from a stale cursor after JSONL
  truncation or deletion of all but the first step. Mutations are untimed.
* Index zero is the first sample. Filesystem caches remain warm after generation.
  Nearest-rank p50/p95 use 21 samples for replay and pages, 51 for cursor
  operations. Throughput divides returned text volume by median time.
  RSS is process high water in bytes through each sample, including earlier
  operations and any same-process fixture mutations. Use `--allocations` in a separate diagnostic run to count successful
  Rust allocations and reallocations, peak live requested bytes and live
  bytes at return. This excludes SQLite's C heap, allocator overhead and
  mapping retention. Reported calls, peak live, RSS and read bytes are
  maxima across samples. Avoid comparing instrumented timing to normal runs.
* File bytes are initial on-disk size. Reader bytes are API counters, with
  no counter available on reset (zero placeholder). Reference bytes count
  JSONL or selected blobs. These counters exclude some validation I/O and
  do not measure physical disk traffic.

## Baseline and ablation

Darwin arm64, rustc 1.100.1, release. Control and reference use
8293352e2083ae5d2b4a84a7776526b5d0dc207f. On 25,600 messages, v0.2
metadata replay p50/p95 was 111.85/114.09 ms for Codex, 98.79/100.38 ms
for Claude and 361.27/368.93 ms for agy.

For agy the reference varies one operation at a time on each borrowed step
blob. At 100 MiB with 4 KiB messages, median replay took 29.24 ms unchanged,
32.44 ms with an extra owned blob copy and 327.24 ms with SHA-256 alone.
At 1 MiB per message those medians were 21.88, 25.10 and 311.38 ms.
The control hashes metadata and data in Record::read. This experiment
isolates payload hashing cost on this host. It cannot assign exact shares
of the real reader's time to hashing or justify relaxing cursor integrity.

## Pre-optimization trial

The chair's temporary combined scanner/decoder snapshot preceded integration.
It had no standalone Git revision. Its src tree digest was
`d65ac34b9fff9c63b90b50250f3bf9d9268bbfbb3211db9bb38b0320d931cdd1`
(`find src -type f | LC_ALL=C sort | xargs shasum -a 256 | shasum -a 256`).
Keep trial.csv, trial-tools.csv and trial-alloc.csv (Codex only) as historical
measurements. The integrated source may differ.

With 1 MiB messages the trial peaked around 1 GiB RSS for both JSONL readers.
On Codex a separate instrumented run showed exactly 33,576,555 bytes peak
live Rust heap and 2,096 bytes remaining for each of 21 replays. This rules
out accumulation of live Rust allocations in those samples. It does not
identify the cause of RSS growth. With 4 KiB messages the two JSONL readers
reported about 131 MB for replay of a 108 MB file. Forward read-ahead is
visible in this counter.
