# Native transcript release measurements

Run from the Git repository root on macOS or Linux with Python 3.11+.
The benchmark workspace and raw samples are development inputs excluded
from the crate archive. The runner adjusts only the path package version in
its temporary lockfile so unchanged 0.2 and the 0.3 candidate share dependencies. Set BASE to an exported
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

## Candidate

Measured a frozen git archive of ba6a85865d26fbcd511f3c724856c892c7a338b2.
The initial integrated allocation comparison used
68da7252fe1dba001cb89bb51baa79330ffe3199. Reproduce integrated-alloc
and allocations with `content --allocations` on the respective archives.
Use `content --allocations --tools` for allocations-tools. Raw CSV files
are compressed with `gzip -n`. From the repository root run
`python3 scripts/content-bench/report.py docs/content-bench/*.csv.gz`.

### 25,600 user messages of 4 KiB each

Median replay throughput in payload MiB/s, higher is faster.

| Reader | v0.2 metadata | Candidate off | Candidate enabled metadata | Trial content | Candidate content | Text reference |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Codex | 894 | 873 | 868 | 632 | 779 | 1831 |
| Claude | 1012 | 984 | 960 | 754 | 988 | 1773 |
| agy | 277 | 269 | 269 | 260 | 1367 | 3421 |

Metadata p50 with content compiled in was 3.1%, 5.5% and 2.8% slower than
v0.2 respectively. Relative to candidate off the differences were +0.6%,
+2.5% and −0.1%. Separate sequential runs cannot resolve small differences
from host load. The 1 MiB Codex enabled case in particular took 1.43 ms
versus 1.14 ms off. A separate Codex recheck with `--format codex --smoke` in
off/on/on/off order gave 1.205/1.187/1.197/1.302 ms. The slowdown did
not repeat. The following content recheck gave 475 µs for latest. Content replay p50/p95 was 128.32/129.76 ms,
101.20/102.80 ms and 73.15/74.68 ms respectively.

All latency pairs below are p50/p95 in microseconds. The API returned the
expected 64 messages on the latest page and the preceding page.

| Reader | Open + latest | Before | Idle | Append one | Reset |
| --- | ---: | ---: | ---: | ---: | ---: |
| Codex | 470/520 | 447/467 | 39/42 | 41/52 | 16/21 |
| Claude | 415/446 | 388/414 | 38/39 | 42/47 | 15/20 |
| agy | 358/670 | 371/503 | 201/224 | 236/281 | 161/191 |

From 1 to 100 MiB of history the latest page counter stayed at 532,480,
524,288 and 267,085 bytes respectively. Idle stayed at 0, 0 and 8,218 bytes.
No history-sized rescan was visible in those counters. The first Codex
1 MiB case ran while a separate allocation run was finishing. Its latest
median (956 µs) was higher than both larger fixtures (470 µs each).
There was no CPU isolation or disk-cache eviction.

The streaming forward change reduced reported Codex and Claude replay
bytes from about 131 MB to file size at this width. For agy only three
page-edge rows now need full continuity hashes during a forward page,
in addition to validating the previous cursor. The metadata reader
continues hashing each row.

### Large output

With 100 one-MiB tool results, content replay p50/p95 in ms was
184.07/185.44 for Codex, 165.71/174.99 for Claude and 151.53/152.60
for agy. Trial medians were 227.81, 208.42 and 405.37 ms. The minimal
reference took 35.74, 36.04 and 24.01 ms. At this width lookahead and
cursor validation still add read volume. For example, agy idle on 1 MiB
messages reread 2,097,182 bytes (6.31 ms median) and append read
4,194,364 bytes (12.44 ms). The bounded row count can still be expensive.

### Memory trade-off

Peak live Rust MiB during replay in the instrumented builds, initial
integrated → optimized, with equal total text volume of 100 MiB.

| Reader | 4 KiB messages | 1 MiB messages | Allocation + reallocation calls, optimized 1 MiB messages |
| --- | ---: | ---: | ---: |
| Codex | 3.26 → 1.30 | 32.02 → 18.05 | 2,206 |
| Claude | 3.26 → 1.30 | 32.02 → 18.05 | 2,695 |
| agy | 1.26 → 1.27 | 16.02 → 19.02 | 1,141 |

The JSONL change removed forward page buffering. The agy change retains
up to three edge rows to avoid hashing every payload. That cost grows
with individual row width. Across 1–100 MiB histories of 4 KiB messages
the optimized replay peak stayed below 1.4 MiB of live Rust heap per
reader. With 1 MiB messages, normal build RSS through replay still reached
387/390/53.5 MiB for Codex/Claude/agy. The preceding large JSONL latest
and before phases already contribute to that high water. These are
observed peaks, not guaranteed process memory bounds.

## Post-review reader (ef0eed2)

The measurements above capture earlier implementation stages. Use the
following measurements for the earlier reviewed reader. See the final
section for 0.3.0 revalidation. For each named
revision substitute a clean Git export as CANDIDATE. Use the same run.py
driver as above. The pre-content run used 2485e77 (content mode), followed
by ef0eed2 for verified-content, verified-enabled, verified-metadata,
verified-tools (content --tools) and verified-alloc (content --allocations).
The last diagnostic run may overlap other builds. Each file is a distinct
run. Neither filesystem nor CPU caches were flushed. Report first open
plus first useful page with no prior application state as latest. Index
zero in each CSV is the first invocation. These are warm filesystem results.

At 25,600 messages of 4 KiB each (100 MiB), p50 payload throughput in MiB/s:

| Runtime | 0.2 metadata | New off | New enabled metadata | New content | Minimal owned text reference |
| --- | ---: | ---: | ---: | ---: | ---: |
| Codex | 894 | 869 | 868 | 791 | 1,831 |
| Claude | 1,012 | 986 | 985 | 979 | 1,773 |
| agy | 277 | 267 | 273 | 1,274 | 3,421 |

The agy content reader traverses only steps. The metadata reader merges
generations and still hashes all rows. Do not substitute one for the other.
The minimal reference produces the same ordered visible strings for the
fixture and omits general protocol and paging work. It is a lower-cost
control, not a complete historical reader.

| Operation (p50/p95) | Codex | Claude | agy |
| --- | ---: | ---: | ---: |
| Latest 64, µs | 354/382 | 297/339 | 359/531 |
| Previous 64, µs | 343/377 | 276/288 | 388/405 |
| Replay, ms | 126.49/129.82 | 102.17/103.73 | 78.52/81.24 |
| Idle, µs | 38/45 | 38/46 | 206/239 |
| One append, µs | 37/54 | 42/46 | 232/263 |
| Detect reset, µs | 14/19 | 15/19 | 167/233 |
| Tool replay, 100 × 1 MiB, ms | 182.64/185.90 | 167.74/169.23 | 155.71/158.82 |

With 4 KiB messages, latest read counters held at 270,386/270,336/267,085
bytes over 1, 16 and 100 MiB histories. JSONL counts consumed forward bytes,
the cold header and fetched reverse chunks, excluding prefix/edge hashes
and unused forward buffering. The idle agy reader validates two prior rows,
8,218 bytes here. On 1 MiB messages those rechecks cost 6.13/6.28 ms idle
and an append took 12.89/31.33 ms including its predecessor and validation.
Reconciliation cost scales with row width.

The review found a reverse agy cursor incorrectly retaining a nonadjacent
row after four steps. A call with that cursor could return Reset on unchanged
data. The post-review tests verify immediate forward continuation with up to
12 steps and both directions. The benchmark also checks a fresh scan's
tail cursor and exact returned strings for both pages.

### Reverse memory ablation

The earlier JSONL reader allocated the entire reverse window and reversed
each chunk and the window. The new reader scans fixed chunks from the right
and joins one spanning line at a time. The same change set added a structural
expansion cap and fixed agy continuity. No payloads are dropped in the
timed fixtures. At 100 one-MiB messages, per-process RSS high water through
21 latest, 21 before and 21 replay samples fell from 390.0 to 42.8 MiB
(Codex) and 397.0 to 42.7 MiB (Claude). Latest median for eight records
went from 18.12 to 14.44 ms and 16.22 to 12.39 ms respectively. agy
was 53.4 and 52.5 MiB. These are measurements, not worst-case RSS limits.

At 100 MiB of 4 KiB messages the instrumented Rust heap peaks during replay
were 1.31/1.31/1.28 MiB, with 538814/615602/210179 allocation calls including
reallocations per scan. Holding total volume constant and increasing message
size to 1 MiB raised those peaks to 18.05/18.05/19.02 MiB. The last case
retains up to three agy edge rows while decoding the page. Caller-owned
pages live until dropped.

## 0.3.0 local candidate revalidation

Use the rc030-prefixed raw files for this round. Reproduction uses the same
machine, release driver, ordered payload checks and quantiles described
above. Export the indicated revisions with git archive, then pass each
directory to the current run.py. The before and after controls differ only
in the forward predecessor optimization and its regression test.

| CSV suffix | Source | Driver arguments |
| --- | --- | --- |
| base, reference | 8293352 | metadata, reference |
| original | 48f9895 | content |
| before-reuse, after-reuse | f79ddba, 2247140 | content --format agy |
| content, enabled, off | d4ec00a | content, enabled, metadata |
| tools, alloc | d4ec00a | content --tools, content --allocations |
| recheck-off, recheck-enabled, recheck-base | d4ec00a, d4ec00a, 8293352 | metadata, enabled, metadata |

The final acceptance commit adds documentation and compressed samples to
d4ec00a. Compare src, manifests and driver files with git diff. From Git
run `python3 scripts/content-bench/report.py docs/content-bench/rc030-*.csv.gz`.
Fresh open here includes source validation with warm filesystem caches.

| Operation p50/p95 | Codex | Claude | agy |
| --- | ---: | ---: | ---: |
| Latest 64 of 25,600, µs | 346/373 | 282/316 | 398/501 |
| Previous 64, µs | 342/366 | 271/298 | 379/410 |
| Replay 25,600 × 4 KiB, ms | 128.62/129.70 | 104.02/115.61 | 78.04/91.60 |
| Idle at that width, µs | 35/41 | 29/36 | 194/648 |
| Append at that width, µs | 41/50 | 36/46 | 210/341 |
| Detect reset, µs | 17/18 | 17/19 | 162/251 |
| Replay 100 × 1 MiB tool results, ms | 186.15/186.75 | 165.16/172.83 | 125.35/131.80 |

With 4 KiB messages, content replay throughput was 778/961/1282 MiB/s
versus 770/962/1088 at 48f9895 and 1846/1748/3330 for the minimal reference.
The latter lacks general cursor and protocol work. Large single samples
on a shared host can be noisy. The significant repeatable agy result is
the eliminated predecessor read. With one-MiB steps the isolated change
reduced append from 4,194,364 to 3,145,773 logical bytes. Median latency
fell from 12.31 to 9.20 ms. Idle stayed near 6.2 ms. Both verified tail
rows still matter, including a same-width change to the older row. The
later full sweep gave 6.52/6.91 ms idle and 9.37/9.44 ms append at this
width. Narrow-step append medians of 222 and 231 µs in the ablation
do not support a general latency improvement.

For 100 one-MiB JSONL messages, process high water through reverse paging
(latest and previous eight) was 21.3/32.7 MiB versus 30.8/28.7 MiB on
48f9895. Through the subsequent replay it was 45.9/42.8 MiB versus
46.9/42.8. This reproduces the lower memory regime of the streamed reader.
It does not show a uniform RSS win over 48f9895. Peak live Rust memory
during instrumented replay was 18.05 MiB for either JSONL reader and
19.02 MiB for agy, compared with 1.31/1.31/1.28 MiB for the same payload
volume in 4 KiB messages. Live heap, SQLite memory and process high water
are distinct.

### Metadata feature ablation

Median milliseconds to replay 25,600 × 4 KiB messages. The second
measurement reversed the order of the three metadata configurations.
Each value is the median of 21 scans. Both runs are retained.

| Reader | 0.2 first / repeat | 0.3 off first / repeat | 0.3 on first / repeat |
| --- | ---: | ---: | ---: |
| Codex | 114.06 / 112.35 | 116.01 / 114.99 | 115.40 / 116.47 |
| Claude | 100.64 / 96.80 | 113.19 / 101.46 | 102.12 / 103.45 |
| agy | 375.12 / 371.00 | 426.13 / 367.12 | 368.56 / 365.32 |

The first feature-off sweep also showed a 267.86 ms Codex median at
one MiB per message and a 437.71 ms p95. Rechecking the same configuration
yielded 181.63 and 183.44 ms. The corresponding feature-on repeat had a
179.05 ms median. The outlier did not persist. In the second sweep
feature-on versus off changed the three medians at 4 KiB by +1.3%,
+2.0% and −0.5%. Claude on was 6.9% slower than 0.2 in the second sweep
and 1.5% slower in the first. The shared host and the changes to shared
decoding limit causal attribution. Keep the controls for future comparisons.
