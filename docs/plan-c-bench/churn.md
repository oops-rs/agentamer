# Large pending steps in a live WAL

At 10,000 steps, 40 successive rewrites read 13.91 MB through system
calls on `0fedffc`, down from 3,298.20 MB on `caf9bf7`. The largest
individual read total dropped from 82.58 MB to 410,116 bytes. Across
the same 40 polls, median elapsed time fell from 678.00 to 13.09 ms.
Every poll returned one revised record with the expected text length.

The last 20 steps start pending with 9,000 bytes of text each. One writer
grows each to 13,000 bytes in turn, then shrinks each to 6,000. Each
commit precedes one poll on the same live follow. The writer keeps the
WAL open with automatic checkpoints off. The release worker excludes
initial catch-up, writes and synchronization from the timed regions.
The initial map, WAL epoch and table layout affect the result. Structural
changes and WAL rollover can still require a full scan.

Run the same scripts against each local source tree on macOS. For the
baseline, copy the updated benchmark scripts into a checkout of `caf9bf7`.
The recorded source tree identifies the library under test.

```sh
python3 scripts/plan-c/run.py --churn churn-after.json
python3 scripts/plan-c/table.py churn-before.json churn-after.json
```

The tables follow the [measurement method](README.md#reading-the-tables).
Counts, read bytes, requested bytes and CPU/wall times cover all 40 polls.
Peak allocation delta is the maximum individual poll delta. RSS includes
setup. Raw files include per-poll syscall bytes. Cold performance and
physical storage traffic are unknown.

### churn-before.json

Source tree `5b46e023ce03a761781b5ed7d449e8c8b0ab8db4` on macOS-27.2-arm64-arm-64bit-Mach-O with rustc 1.100.1 (20ddd0171 2026-11-25).

| Steps | Source | Operation | Logical B | Read B | Calls | Allocs | Requested B | Peak Δ B | CPU ms | RSS MB | p50 ms | p95 ms |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 240 | agy | wal-churn | 8178800 | 49455520 | 12590 | 74754 | 82989900 | 140704 | 24.130 | 8.72 | 24.095 | 24.529 |
| 2000 | agy | wal-churn | 8178800 | 671187360 | 164380 | 295970 | 154931920 | 325280 | 140.720 | 10.48 | 140.674 | 141.381 |
| 10000 | agy | wal-churn | 8178800 | 3298197920 | 805740 | 1263806 | 295046680 | 904560 | 677.656 | 12.17 | 678.003 | 729.767 |

### churn-after.json

Source tree `72426da4859e0affb9108b89cddd9df13c5cf8c7` on macOS-27.2-arm64-arm-64bit-Mach-O with rustc 1.100.1 (20ddd0171 2026-11-25).

| Steps | Source | Operation | Logical B | Read B | Calls | Allocs | Requested B | Peak Δ B | CPU ms | RSS MB | p50 ms | p95 ms |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 240 | agy | wal-churn | 8178800 | 13578400 | 3950 | 32031 | 39162784 | 131648 | 13.948 | 8.49 | 13.915 | 14.104 |
| 2000 | agy | wal-churn | 8178800 | 13906080 | 4030 | 32111 | 39512224 | 131648 | 14.146 | 10.49 | 14.106 | 14.441 |
| 10000 | agy | wal-churn | 8178800 | 13906080 | 4030 | 32151 | 39513184 | 131664 | 13.124 | 12.13 | 13.087 | 13.975 |
