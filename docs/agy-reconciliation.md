# Bounded agy reconciliation

The 0.3.0 reader checks two stored steps. A previously completed step
can change without altering either of the last two rows. A pending
planner response can also finish after later rows were committed. The
tested schema exposes no per-row revision log. A timestamp or maximum
index cannot prove that the rest of a session is unchanged.

## Reproduction

Use an offline cache containing the pinned dependencies and the published
agentamer 0.3.0 archive. Run from this checkout on a Unix host.

```sh
cargo test --locked --offline --no-default-features --features transcript-agy --test agy_reconcile
cargo test --locked --offline --no-default-features --features transcript-agy,transcript-content --test agy_reconcile --test agy_command
bash scripts/agy-reconcile.sh > samples.csv
```

The tests insert sparse synthetic planner steps into a temporary WAL
database. The two-step control misses a same-length edit or completion
three steps from the tail. Width three returns Reset, even after a
one-row page, serialization and a concurrent append. A saved edge detects
a change near the start after 57 later steps, independently of the live edge.
Uncommitted edits stay invisible. Committed deletes and backfills in the
checked window reset the affected cursor.

Independent review exposed an additional gap. With indices 5, 10, 15,
20, 25 and 30 and two width-three pages, inserting 17 originally left
both checks successful. Retaining an overlapping row detected it but
reduced usable page size. The chosen extended content window also records
the predecessor index with an indexed maximum lookup. An insertion at
17 now invalidates the second edge. The check covers the gap without an
extra payload read. The regression also checks insertion before row 5.
See [page and audit semantics](content-agy.md#choosing-a-step-window) for
coverage limits, including skipped oversized data.

## Measurements

Apple M2 Max, macOS arm64, Rust 1.100.1, release profile with thin LTO,
one codegen unit and size optimization. The external consumer links
registry 0.3.0 (a7a1001) and the local tree in one process. Both inspect
the same synthetic WAL. Timed calls include opening the database,
checking source identity, reading rows, hashing, projecting and dropping
the result. The append is a repeated poll from the same saved edge with
one committed successor. Audit rechecks an early saved forward edge only.
Setup and cursor serialization are outside timing.

The script alternates ordering, warms up twice and emits 41 samples per
cell. The table gives median / nearest-rank p95 microseconds. Width is
the number of step rows retained per edge. The control uses two.
These measurements describe e331037. The final 0.3.1 cursor keeps
the predecessor index inside its existing sequence for positional
compatibility. Serialized sizes below refer to the measured candidate.

| Steps × text | Build / width | Idle | One append | Early audit |
| --- | --- | ---: | ---: | ---: |
| 32 × 1 KiB | Published | 208 / 306 | 207 / 242 | — |
| | Local 2 | 210 / 253 | 213 / 289 | 237 / 335 |
| | Local 3 | 214 / 302 | 221 / 288 | 243 / 372 |
| | Local 4 | 216 / 296 | 221 / 250 | 246 / 386 |
| | Local 8 | 229 / 310 | 228 / 249 | 253 / 356 |
| 32,768 × 1 KiB | Published | 203 / 250 | 208 / 240 | — |
| | Local 2 | 211 / 294 | 216 / 245 | 188 / 278 |
| | Local 3 | 212 / 247 | 222 / 254 | 195 / 287 |
| | Local 4 | 212 / 255 | 221 / 241 | 200 / 284 |
| | Local 8 | 221 / 257 | 226 / 255 | 200 / 328 |
| 16 × 1 MiB | Published | 1,498 / 1,704 | 2,278 / 2,540 | — |
| | Local 2 | 1,566 / 1,784 | 2,326 / 2,571 | 1,570 / 1,818 |
| | Local 3 | 2,197 / 2,438 | 3,004 / 3,346 | 2,226 / 2,527 |
| | Local 4 | 2,849 / 3,136 | 3,604 / 3,974 | 2,903 / 3,306 |
| | Local 8 | 5,541 / 5,860 | 6,348 / 6,698 | 5,514 / 6,295 |

For both 1 KiB datasets, idle and audit fetched exactly W × 1,035 blob
bytes. Appending fetched (W + 1) × 1,035. Each wide row was 1,048,589
bytes. The long-session forward cursors serialized to 338, 421, 483 and
736 JSON bytes at widths 2, 3, 4 and 8 in this run. The representation
varies slightly with digest values. With 32,768 steps the preliminary
width-three audit before the gap check measured 189 µs median vs 195 µs
after. These were separate trials on a shared machine. Small latency
differences are noisy. No physical disk, cold-cache or memory attribution
is implied. Wide rows show why the default remains two. Enable more
coverage deliberately, and budget for every retained edge you check.

## Following a live database

[`poll_agy`](content-agy.md#following-a-live-database) replaces both a
rescan from the first step and a window check. Each fixture is a WAL
database of completed user steps with 4,096-byte prompts, with a writer
holding its connection. Each round commits one step, then times one
consumer call per mode and checks it returned the new step. A row shows
the mean of 20 rounds after a warm-up run. Setup, the initial read and
the write are outside timing. Bytes are `bytes_read` per append.

```sh
cargo test --release --locked --offline --no-default-features \
  --features transcript-agy,transcript-content \
  --test agy_follow_bench -- --ignored --nocapture
```

| Prior steps | Mode | 0.3.1 µs | 0.3.2 µs | Bytes per append |
| ---: | --- | ---: | ---: | ---: |
| 500 | Rescan from the first step, 64-step pages | 1,742 | 1,774 | 2,158,457 |
| 500 | Retained cursor, two-step window only | 130 | 132 | 12,327 |
| 500 | `poll_agy` | — | 222 | 12,327 |
| 2,000 | Rescan from the first step, 64-step pages | 6,281 | 6,542 | 8,515,902 |
| 2,000 | Retained cursor, two-step window only | 129 | 132 | 12,327 |
| 2,000 | `poll_agy` | — | 470 | 12,327 |

The 0.3.2 column is the median of three runs on Apple M5 Ultra, macOS 27.2
arm64, Rust 1.100.1, release profile. 0.3.1 is a single run of the same file at
16bb832 without the `poll_agy` mode. Only a rescan covered every prior
step before. `poll_agy` reads the same blob bytes as a retained cursor:
the two tracked steps and the new one. The remaining growth, about
0.17 µs per prior step here, is SQLite walking the table's leaf pages
for the shape check on a fresh connection. Smaller steps share leaf
pages and cost less per step. Timings on this shared host are descriptive.
