# Plan C transcript measurements

See the [large pending step benchmark](churn.md) for the overflow cache revision.

## Findings

On integrated candidate `e797c6c`, joint reads matched all ordered events and content records from paired reads across the nine runtime/size combinations. At 10,000 messages, joint scans roughly halved syscall bytes. Warm median time fell from 55.77 to 38.22 ms for agy, 32.36 to 21.67 ms for Claude and 42.92 to 24.27 ms for Codex. Joint peak RSS increased by 0.36–0.62 MB at this size.

The cost of agy follow depends on the WAL state. At 10,000 steps with history still in the WAL, idle fell from 41.08 MB to 41 KB and append fell from 41.09 MB to 82 KB. The same append at 2,000 steps read 82 KB. Catch-up improved from 862.30 MB to 82.13 MB at 10,000 steps. With the initial database checkpointed, catch-up read 41.09 MB and idle read 100 bytes.

**Fallback costs remain proportional to history.** After a checkpoint, appending to 10,000 steps read 82.15 MB, twice the baseline. Rolling over the WAL between catch-up and append produced the same cost. Restoring the serialized cursor for idle read 41.09 MB. WAL-resident deletion triggered a reset after 41.11 MB of reads.

**Same-length edits remain undetected.** Both builds returned zero records without a reset for every middle-of-history same-length text replacement. Both detected every tested length-changing replacement and deletion. The candidate detected a length change with 61,756 bytes of reads at both 2,000 and 10,000 steps in the WAL-resident case. These observations do not establish detection of every revision.

## Reproduction

The standalone Rust consumer uses the local crate with only the three transcript runtimes and content enabled. Run from the repository root on macOS with Cargo, Python 3, and clang. The harness writes generated input into a temporary directory and builds in its own ignored target directory.

```sh
python3 scripts/plan-c/run.py baseline.json
python3 scripts/plan-c/run.py --joint candidate.json
python3 scripts/plan-c/table.py baseline.json candidate.json
```

Use the first command on the pre-change source and the second on the integrated branch. For a smoke test, add `--sizes 240 513 --runs 1` before the output path. The recorded tree is Git's committed `HEAD:src`, so run on clean source. The baseline is Agentamer 0.3.2 at `a9ad7a5`.

## Workloads

- Each size counts physical steps or messages, each carrying 3,900 ASCII bytes. The agy planner envelope and index layout follow the lifecycle fixture. The database uses `tests/agy_schema.sql`, two secondary indexes, terminal status, empty metadata and no generations. An external SQLite writer stays open in WAL mode with automatic checkpoints off. The default setup checkpoints before each scenario. Cases prefixed with `wal-` start a fresh database for each worker and leave the initial history in its WAL. In both setups, the writer commits any edit while the worker holds its live cursor. The `wal-rollover` case truncates the WAL via checkpoint between catch-up and append.
- Catch-up drains default pages (256 records) from an empty `AgyFollow`. Other follow cases first drain the same history outside the timed region. Idle reuses that cursor. Restart round-trips it through JSON before the idle poll, exercising loss of nonserialized state in the same worker. Append adds one step. Revision grows the middle payload by one byte, equal replaces one byte there, and delete removes that row. A reset ends measurement before rebuilding. The harness requires resets for revision and delete, and records the equal-size outcome separately.
- Pair drains metadata then content separately on one reader. Joint drains `content().poll_both` using the returned shared cursor. Codex adds a session header, Claude uses one user envelope per message. Each joint fixture first checks complete ordered metadata events and content records for equality with the two standalone scans in a separate process. Timed workers count outputs and projected text without retaining pages. These workloads isolate reader cost and omit downstream reducers and indexing.

## Reading the tables

Each cell uses one counted process and ten separate warm, uninstrumented processes. The raw JSON retains the samples and database or JSONL length and WAL length in bytes before each scenario. Wall time uses the median and nearest-rank p95 (the maximum at ten samples). CPU is median process user plus system time over the same operation. RSS is median fresh worker peak through the operation from Darwin `getrusage`, including untimed setup and any preceding catch-up. Cold latency and attributable physical storage reads are unknown.

Logical bytes sum successful page `bytes_read` values. A reset returns no byte counter (shown as a dash). Read bytes and calls count positive returns from read, pread and their vector variants for the canonical source and SQLite sidecars, including validation. They exclude memory-mapped accesses. Before building the worker, a control binary asserts four reads totaling ten bytes across source and WAL, ignoring EOF, a similarly named file, and an untimed read. The same counted run interposes malloc, calloc, realloc, posix_memalign, free and SQLite's Darwin zone malloc/realloc/free. Allocs and requested bytes count successful allocations including full realloc requests. Peak Δ is maximum net growth of intercepted live allocation sizes from the phase start using `malloc_size`. It excludes already-live setup memory and allocations through unobserved entry points. All units are decimal.

### baseline.json

Source tree `d4fcbda200b2e74b2572f919c94309720bb782c3` on macOS-27.2-arm64-arm-64bit-Mach-O with rustc 1.100.1 (20ddd0171 2026-11-25).

| Steps | Source | Operation | Logical B | Read B | Calls | Allocs | Requested B | Peak Δ B | CPU ms | RSS MB | p50 ms | p95 ms |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 240 | agy | pair | 1877280 | 2040008 | 500 | 4237 | 6279272 | 2654848 | 1.635 | 6.96 | 1.633 | 1.979 |
| 240 | agy | catchup | 938640 | 1020004 | 250 | 2391 | 3721118 | 2661104 | 1.132 | 6.85 | 1.131 | 1.145 |
| 240 | agy | idle | 7822 | 1020004 | 250 | 945 | 1326470 | 1365152 | 0.429 | 7.03 | 0.429 | 0.451 |
| 240 | agy | restart | 7822 | 1020004 | 250 | 945 | 1326470 | 1365152 | 0.431 | 7.03 | 0.430 | 0.462 |
| 240 | agy | append | 11733 | 1020004 | 250 | 957 | 1353742 | 1381760 | 0.455 | 7.05 | 0.452 | 0.480 |
| 240 | agy | revision (reset) | — | 1015908 | 249 | 876 | 1265704 | 1351968 | 0.425 | 7.03 | 0.424 | 0.442 |
| 240 | agy | equal | 7822 | 1015908 | 249 | 944 | 1322102 | 1365152 | 0.442 | 7.04 | 0.440 | 0.465 |
| 240 | agy | delete (reset) | — | 1011812 | 248 | 875 | 1261336 | 1346848 | 0.455 | 7.03 | 0.453 | 0.513 |
| 240 | agy | wal-catchup | 938640 | 1015908 | 249 | 2390 | 3716780 | 2661104 | 1.188 | 6.86 | 1.187 | 1.269 |
| 240 | agy | wal-idle | 7822 | 1015908 | 249 | 944 | 1322132 | 1365152 | 0.477 | 7.05 | 0.475 | 0.525 |
| 240 | agy | wal-append | 11733 | 1020004 | 250 | 957 | 1353772 | 1381760 | 0.472 | 7.05 | 0.470 | 0.510 |
| 240 | agy | wal-revision (reset) | — | 1015908 | 249 | 876 | 1265734 | 1351968 | 0.446 | 7.05 | 0.444 | 0.472 |
| 240 | agy | wal-equal | 7822 | 1015908 | 249 | 944 | 1322132 | 1365152 | 0.433 | 7.05 | 0.432 | 0.491 |
| 240 | agy | wal-delete (reset) | — | 1011812 | 248 | 875 | 1261366 | 1346848 | 0.432 | 7.01 | 0.431 | 0.454 |
| 240 | agy | wal-rollover | 11733 | 1020004 | 250 | 957 | 1353772 | 1381760 | 0.471 | 7.05 | 0.470 | 0.504 |
| 240 | claude | pair | 1953380 | 1955428 | 64 | 10587 | 4399490 | 1346736 | 0.855 | 4.37 | 0.853 | 0.898 |
| 240 | codex | pair | 1951002 | 1953050 | 64 | 9885 | 5012387 | 1336832 | 1.109 | 4.36 | 1.108 | 1.144 |
| 2000 | agy | pair | 15780885 | 17352256 | 4252 | 35754 | 53233957 | 2841568 | 11.499 | 7.63 | 11.506 | 11.884 |
| 2000 | agy | catchup | 7876754 | 37978912 | 9280 | 21362 | 38249416 | 3949680 | 12.572 | 8.75 | 12.578 | 14.714 |
| 2000 | agy | idle | 7822 | 8249444 | 2015 | 1180 | 2352678 | 2565280 | 1.665 | 8.77 | 1.664 | 1.699 |
| 2000 | agy | restart | 7822 | 8249444 | 2015 | 1180 | 2352678 | 2565280 | 1.697 | 8.77 | 1.695 | 2.004 |
| 2000 | agy | append | 11733 | 8249444 | 2015 | 1191 | 2375582 | 2576768 | 1.657 | 8.78 | 1.656 | 1.757 |
| 2000 | agy | revision (reset) | — | 8245348 | 2014 | 1111 | 2291912 | 2552096 | 1.595 | 8.78 | 1.593 | 1.634 |
| 2000 | agy | equal | 7822 | 8245348 | 2014 | 1179 | 2348310 | 2565280 | 1.633 | 8.78 | 1.631 | 1.736 |
| 2000 | agy | delete (reset) | — | 8241252 | 2013 | 1111 | 2291912 | 2552096 | 1.695 | 8.76 | 1.693 | 1.865 |
| 2000 | agy | wal-catchup | 7876754 | 37946144 | 9272 | 21354 | 38214712 | 3949680 | 12.966 | 8.73 | 12.969 | 13.580 |
| 2000 | agy | wal-idle | 7822 | 8245348 | 2014 | 1179 | 2348340 | 2565280 | 1.748 | 8.81 | 1.745 | 2.607 |
| 2000 | agy | wal-append | 11733 | 8249444 | 2015 | 1191 | 2375612 | 2576768 | 1.670 | 8.79 | 1.669 | 1.815 |
| 2000 | agy | wal-revision (reset) | — | 8245348 | 2014 | 1111 | 2291942 | 2552096 | 1.643 | 8.78 | 1.640 | 1.804 |
| 2000 | agy | wal-equal | 7822 | 8245348 | 2014 | 1179 | 2348340 | 2565280 | 1.712 | 8.78 | 1.709 | 1.801 |
| 2000 | agy | wal-delete (reset) | — | 8241252 | 2013 | 1111 | 2291942 | 2552096 | 1.667 | 8.78 | 1.664 | 1.848 |
| 2000 | agy | wal-rollover | 11733 | 8249444 | 2015 | 1191 | 2375612 | 2576768 | 1.839 | 8.78 | 1.838 | 1.944 |
| 2000 | claude | pair | 16281780 | 16411488 | 574 | 89086 | 36300476 | 1420000 | 6.665 | 4.55 | 6.662 | 7.299 |
| 2000 | codex | pair | 16256282 | 16416704 | 574 | 82199 | 41484645 | 1409312 | 8.685 | 4.54 | 8.684 | 9.591 |
| 10000 | agy | pair | 78982645 | 86966080 | 21310 | 179268 | 264813093 | 2841568 | 52.504 | 7.73 | 52.540 | 54.166 |
| 10000 | agy | catchup | 39415058 | 862465952 | 210602 | 107723 | 195103880 | 3949680 | 175.536 | 8.99 | 175.632 | 177.968 |
| 10000 | agy | idle | 7822 | 41087076 | 10032 | 1180 | 2352678 | 2565280 | 7.346 | 9.06 | 7.343 | 7.601 |
| 10000 | agy | restart | 7822 | 41087076 | 10032 | 1180 | 2352678 | 2565280 | 7.755 | 9.06 | 7.752 | 8.057 |
| 10000 | agy | append | 11733 | 41087076 | 10032 | 1191 | 2375582 | 2576768 | 7.989 | 9.09 | 7.985 | 8.247 |
| 10000 | agy | revision (reset) | — | 41082980 | 10031 | 1111 | 2291912 | 2552096 | 7.688 | 9.05 | 7.683 | 7.886 |
| 10000 | agy | equal | 7822 | 41082980 | 10031 | 1179 | 2348310 | 2565280 | 7.643 | 9.04 | 7.639 | 7.799 |
| 10000 | agy | delete (reset) | — | 41078884 | 10030 | 1111 | 2291912 | 2552096 | 8.283 | 9.35 | 8.279 | 8.803 |
| 10000 | agy | wal-catchup | 39415058 | 862302112 | 210562 | 107763 | 194932280 | 3949712 | 194.686 | 9.21 | 194.718 | 202.526 |
| 10000 | agy | wal-idle | 7822 | 41082980 | 10031 | 1181 | 2348388 | 2565312 | 8.105 | 9.39 | 8.102 | 8.320 |
| 10000 | agy | wal-append | 11733 | 41087076 | 10032 | 1193 | 2375660 | 2576800 | 8.089 | 9.36 | 8.087 | 8.535 |
| 10000 | agy | wal-revision (reset) | — | 41082980 | 10031 | 1113 | 2291990 | 2552128 | 8.002 | 9.37 | 7.999 | 8.467 |
| 10000 | agy | wal-equal | 7822 | 41082980 | 10031 | 1181 | 2348388 | 2565312 | 7.933 | 9.10 | 7.929 | 8.540 |
| 10000 | agy | wal-delete (reset) | — | 41078884 | 10030 | 1113 | 2291990 | 2552128 | 7.991 | 9.41 | 7.988 | 9.488 |
| 10000 | agy | wal-rollover | 11733 | 41087076 | 10032 | 1191 | 2375612 | 2576768 | 8.312 | 9.33 | 8.309 | 8.640 |
| 10000 | claude | pair | 81417780 | 82120928 | 2894 | 445910 | 180750140 | 1420000 | 31.894 | 4.62 | 31.904 | 32.439 |
| 10000 | codex | pair | 81280282 | 82128832 | 2896 | 410897 | 206805925 | 1409312 | 42.204 | 4.62 | 42.207 | 43.275 |

### candidate.json

Source tree `7d0614e80be3f3c9df11a9283fe7fe2b1fbf6375` on macOS-27.2-arm64-arm-64bit-Mach-O with rustc 1.100.1 (20ddd0171 2026-11-25).

| Steps | Source | Operation | Logical B | Read B | Calls | Allocs | Requested B | Peak Δ B | CPU ms | RSS MB | p50 ms | p95 ms |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 240 | agy | pair | 1877280 | 2040008 | 500 | 4237 | 6279272 | 2654848 | 1.915 | 7.09 | 1.914 | 2.187 |
| 240 | agy | joint | 938640 | 1020004 | 250 | 3080 | 4052748 | 2811328 | 1.329 | 7.42 | 1.327 | 1.381 |
| 240 | agy | catchup | 938640 | 1020104 | 251 | 2527 | 3821289 | 2730752 | 1.300 | 7.08 | 1.299 | 1.333 |
| 240 | agy | idle | 7822 | 100 | 1 | 447 | 211686 | 104608 | 0.208 | 7.29 | 0.207 | 0.227 |
| 240 | agy | restart | 7822 | 1020104 | 251 | 1081 | 1426641 | 1451392 | 0.571 | 7.31 | 0.568 | 0.706 |
| 240 | agy | append | 11733 | 1024228 | 255 | 1722 | 1503620 | 152784 | 0.660 | 7.49 | 0.658 | 0.750 |
| 240 | agy | revision (reset) | — | 1020132 | 254 | 773 | 1294218 | 85440 | 0.477 | 7.34 | 0.474 | 0.526 |
| 240 | agy | equal | 7822 | 1020132 | 254 | 1706 | 1471868 | 140096 | 0.656 | 7.45 | 0.654 | 0.700 |
| 240 | agy | delete (reset) | — | 1016036 | 253 | 772 | 1289850 | 80320 | 0.491 | 7.32 | 0.490 | 0.503 |
| 240 | agy | wal-catchup | 938640 | 1020232 | 255 | 3524 | 3950436 | 2778192 | 1.482 | 7.32 | 1.480 | 1.566 |
| 240 | agy | wal-idle | 7822 | 100 | 1 | 510 | 223404 | 104432 | 0.209 | 7.45 | 0.207 | 0.214 |
| 240 | agy | wal-append | 11733 | 74140 | 30 | 684 | 337384 | 65648 | 0.339 | 7.53 | 0.337 | 0.393 |
| 240 | agy | wal-revision (reset) | — | 53564 | 21 | 567 | 237606 | 65648 | 0.342 | 7.52 | 0.340 | 0.386 |
| 240 | agy | wal-equal | 7822 | 61756 | 23 | 670 | 307444 | 65648 | 0.353 | 7.52 | 0.351 | 0.400 |
| 240 | agy | wal-delete (reset) | — | 1044876 | 267 | 815 | 1326629 | 65648 | 0.520 | 7.55 | 0.519 | 0.547 |
| 240 | agy | wal-rollover | 11733 | 1024228 | 255 | 1703 | 1507534 | 129792 | 0.694 | 7.62 | 0.691 | 0.751 |
| 240 | claude | pair | 1953380 | 1955428 | 64 | 10587 | 4399490 | 1346736 | 0.879 | 4.44 | 0.877 | 0.941 |
| 240 | claude | joint | 976690 | 977714 | 32 | 7115 | 3091199 | 1533616 | 0.663 | 4.87 | 0.662 | 0.715 |
| 240 | codex | pair | 1951002 | 1953050 | 64 | 10367 | 5023955 | 1336864 | 1.125 | 4.41 | 1.123 | 1.163 |
| 240 | codex | joint | 975501 | 976525 | 32 | 6519 | 3692982 | 1519984 | 0.735 | 4.85 | 0.733 | 0.771 |
| 2000 | agy | pair | 15780885 | 17352256 | 4252 | 35754 | 53233957 | 2841568 | 11.242 | 7.74 | 11.248 | 13.566 |
| 2000 | agy | joint | 7904131 | 8676128 | 2126 | 25956 | 34286469 | 3145408 | 7.616 | 8.21 | 7.613 | 7.755 |
| 2000 | agy | catchup | 7876754 | 8250244 | 2023 | 16586 | 24542699 | 4119744 | 6.759 | 9.13 | 6.758 | 6.835 |
| 2000 | agy | idle | 7822 | 100 | 1 | 447 | 211686 | 104608 | 0.187 | 9.20 | 0.185 | 0.283 |
| 2000 | agy | restart | 7822 | 8249544 | 2016 | 1319 | 2689417 | 2846848 | 1.857 | 9.24 | 1.855 | 1.946 |
| 2000 | agy | append | 11733 | 16470244 | 4026 | 7295 | 3476020 | 473584 | 3.741 | 9.58 | 3.739 | 3.952 |
| 2000 | agy | revision (reset) | — | 8249572 | 2019 | 1010 | 2552898 | 167360 | 1.821 | 9.28 | 1.818 | 1.888 |
| 2000 | agy | equal | 7822 | 16462052 | 4024 | 7280 | 3448620 | 466016 | 3.720 | 9.54 | 3.718 | 3.848 |
| 2000 | agy | delete (reset) | — | 8245476 | 2018 | 1010 | 2552898 | 167360 | 1.855 | 9.27 | 1.853 | 1.948 |
| 2000 | agy | wal-catchup | 7876754 | 16454660 | 4030 | 22920 | 25390128 | 4277408 | 9.499 | 9.63 | 9.501 | 9.672 |
| 2000 | agy | wal-idle | 7822 | 36964 | 10 | 510 | 223404 | 104432 | 0.238 | 9.74 | 0.235 | 0.409 |
| 2000 | agy | wal-append | 11733 | 82332 | 32 | 686 | 346120 | 65648 | 0.434 | 9.77 | 0.431 | 0.506 |
| 2000 | agy | wal-revision (reset) | — | 61756 | 23 | 569 | 246342 | 65648 | 0.352 | 9.74 | 0.349 | 0.419 |
| 2000 | agy | wal-equal | 7822 | 74044 | 26 | 673 | 320548 | 65648 | 0.368 | 9.77 | 0.365 | 0.551 |
| 2000 | agy | wal-delete (reset) | — | 8274316 | 2032 | 1054 | 2589709 | 65648 | 1.966 | 9.81 | 1.964 | 2.111 |
| 2000 | agy | wal-rollover | 11733 | 16470244 | 4026 | 7276 | 3479934 | 314368 | 4.072 | 9.94 | 4.069 | 5.489 |
| 2000 | claude | pair | 16281780 | 16411488 | 574 | 89086 | 36300476 | 1420000 | 6.934 | 4.65 | 6.932 | 7.282 |
| 2000 | claude | joint | 8140890 | 8209328 | 294 | 60116 | 25459376 | 1613584 | 4.628 | 5.08 | 4.626 | 4.879 |
| 2000 | codex | pair | 16256282 | 16416704 | 574 | 86201 | 41580693 | 1409344 | 8.886 | 4.59 | 8.887 | 9.022 |
| 2000 | codex | joint | 8128141 | 8211936 | 294 | 54193 | 30507767 | 1593712 | 5.644 | 5.03 | 5.646 | 6.023 |
| 10000 | agy | pair | 78982645 | 86966080 | 21310 | 179268 | 264813093 | 2841568 | 55.766 | 7.92 | 55.770 | 64.983 |
| 10000 | agy | joint | 39567587 | 43483040 | 10655 | 130061 | 169810997 | 3145408 | 38.182 | 8.54 | 38.218 | 40.691 |
| 10000 | agy | catchup | 39415058 | 41091076 | 10072 | 79493 | 113696443 | 4824256 | 31.683 | 10.21 | 31.711 | 33.244 |
| 10000 | agy | idle | 7822 | 100 | 1 | 447 | 211686 | 104608 | 0.117 | 10.31 | 0.115 | 0.202 |
| 10000 | agy | restart | 7822 | 41087176 | 10033 | 1321 | 3500441 | 3453056 | 8.034 | 10.36 | 8.031 | 9.306 |
| 10000 | agy | append | 11733 | 82145508 | 20060 | 31490 | 6978868 | 1497360 | 17.753 | 11.50 | 17.752 | 18.025 |
| 10000 | agy | revision (reset) | — | 41087204 | 10036 | 1012 | 3363922 | 363968 | 8.033 | 10.37 | 8.029 | 8.365 |
| 10000 | agy | equal | 7822 | 82137316 | 20058 | 31475 | 6951468 | 1489792 | 17.762 | 11.49 | 17.765 | 18.075 |
| 10000 | agy | delete (reset) | — | 41083108 | 10035 | 1012 | 3363922 | 363968 | 8.131 | 10.36 | 8.129 | 8.366 |
| 10000 | agy | wal-catchup | 39415058 | 82133124 | 20096 | 110023 | 117236728 | 4824288 | 41.850 | 11.53 | 41.868 | 42.127 |
| 10000 | agy | wal-idle | 7822 | 41060 | 11 | 510 | 223404 | 104432 | 0.237 | 11.60 | 0.235 | 0.247 |
| 10000 | agy | wal-append | 11733 | 82332 | 32 | 687 | 346144 | 65648 | 0.350 | 11.62 | 0.347 | 0.439 |
| 10000 | agy | wal-revision (reset) | — | 61756 | 23 | 570 | 246366 | 65648 | 0.411 | 11.58 | 0.408 | 0.465 |
| 10000 | agy | wal-equal | 7822 | 74044 | 26 | 674 | 320572 | 65648 | 0.414 | 11.64 | 0.411 | 0.508 |
| 10000 | agy | wal-delete (reset) | — | 41111948 | 10049 | 1057 | 3400757 | 65648 | 8.833 | 11.67 | 8.829 | 9.309 |
| 10000 | agy | wal-rollover | 11733 | 82145508 | 20060 | 31471 | 6982782 | 893632 | 19.387 | 12.41 | 19.391 | 19.862 |
| 10000 | claude | pair | 81417780 | 82120928 | 2894 | 445910 | 180750140 | 1420000 | 32.346 | 4.69 | 32.359 | 33.119 |
| 10000 | claude | joint | 40708890 | 41080432 | 1486 | 301068 | 126607216 | 1613584 | 21.663 | 5.16 | 21.668 | 22.305 |
| 10000 | codex | pair | 81280282 | 82128832 | 2896 | 430899 | 207285973 | 1409344 | 42.910 | 4.70 | 42.918 | 57.558 |
| 10000 | codex | joint | 40640141 | 41084384 | 1487 | 270891 | 151924759 | 1593712 | 24.264 | 5.06 | 24.269 | 25.083 |
