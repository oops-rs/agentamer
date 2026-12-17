# Plan C transcript measurements

The standalone Rust consumer uses the local crate with only the three transcript runtimes and content enabled. Run from the repository root on macOS with Cargo, Python 3, and clang. The harness writes generated input into a temporary directory and builds in its own ignored target directory.

```sh
python3 scripts/plan-c/run.py baseline.json
python3 scripts/plan-c/run.py --joint candidate.json
python3 scripts/plan-c/table.py baseline.json candidate.json
```

Use the first command on the pre-change source and the second on the integrated branch. For a smoke test, add `--sizes 240 513 --runs 1` before the output path. The recorded tree is Git's committed `HEAD:src`, so run on clean source. The baseline is Agentamer 0.3.2 at `a9ad7a5`.

## Workloads

- Each size counts physical steps or messages, each carrying 3,900 ASCII bytes. The agy planner envelope and index layout follow the lifecycle fixture. The database uses `tests/agy_schema.sql`, two secondary indexes, terminal status, empty metadata and no generations. An external SQLite writer stays open in WAL mode with automatic checkpoints off. It checkpoints before each scenario, then commits any edit while the worker holds its live cursor.
- Catch-up drains default pages (256 records) from an empty `AgyFollow`. Other follow cases first drain the same history outside the timed region. Idle reuses that cursor. Restart round-trips it through JSON before the idle poll, exercising loss of nonserialized state in the same worker. Append adds one step. Revision grows the middle payload by one byte, equal replaces one byte there, and delete removes that row. A reset ends measurement before rebuilding. The harness requires resets for revision and delete, and records the equal-size outcome separately.
- Pair drains metadata then content separately on one reader. Joint drains `content().poll_both` using the returned shared cursor. Codex adds a session header, Claude uses one user envelope per message. Each joint fixture first checks complete ordered metadata events and content records for equality with the two standalone scans in a separate process. Timed workers count outputs and projected text without retaining pages. These workloads isolate reader cost and omit downstream reducers and indexing.

## Reading the tables

Each cell uses one counted process and ten separate warm, uninstrumented processes. The raw JSON retains the samples and source file length before each scenario. Wall time uses the median and nearest-rank p95 (the maximum at ten samples). CPU is median process user plus system time over the same operation. RSS is median fresh worker peak through the operation from Darwin `getrusage`, including untimed setup and any preceding catch-up. Cold latency and attributable physical storage reads are unknown.

Logical bytes sum successful page `bytes_read` values. A reset returns no byte counter (shown as a dash). Read bytes and calls count positive returns from read, pread and their vector variants for the canonical source and SQLite sidecars, including validation. They exclude memory-mapped accesses. The same counted run interposes malloc, calloc, realloc, posix_memalign, free and SQLite's Darwin zone malloc/realloc/free. Allocs and requested bytes count successful allocations including full realloc requests. Peak Δ is maximum net growth of intercepted live allocation sizes from the phase start using `malloc_size`. It excludes already-live setup memory and allocations through unobserved entry points. All units are decimal.

### baseline.json

Source tree `d4fcbda200b2e74b2572f919c94309720bb782c3` on macOS-27.2-arm64-arm-64bit-Mach-O with rustc 1.100.1 (20ddd0171 2026-11-25).

| Steps | Source | Operation | Logical B | Read B | Calls | Allocs | Requested B | Peak Δ B | CPU ms | RSS MB | p50 ms | p95 ms |
|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| 240 | agy | pair | 1877280 | 2040008 | 500 | 4237 | 6279272 | 2654848 | 2.193 | 6.96 | 2.191 | 3.711 |
| 240 | agy | catchup | 938640 | 1020004 | 250 | 2391 | 3721118 | 2661104 | 1.129 | 6.85 | 1.128 | 1.168 |
| 240 | agy | idle | 7822 | 1020004 | 250 | 945 | 1326470 | 1365152 | 0.439 | 7.01 | 0.437 | 0.447 |
| 240 | agy | restart | 7822 | 1020004 | 250 | 945 | 1326470 | 1365152 | 0.433 | 7.03 | 0.431 | 0.447 |
| 240 | agy | append | 11733 | 1020004 | 250 | 957 | 1353742 | 1381760 | 0.448 | 7.08 | 0.446 | 0.478 |
| 240 | agy | revision (reset) | — | 1015908 | 249 | 876 | 1265704 | 1351968 | 0.419 | 7.05 | 0.417 | 0.491 |
| 240 | agy | equal | 7822 | 1015908 | 249 | 944 | 1322102 | 1365152 | 0.462 | 7.05 | 0.460 | 0.536 |
| 240 | agy | delete (reset) | — | 1011812 | 248 | 875 | 1261336 | 1346848 | 0.421 | 7.05 | 0.420 | 0.447 |
| 240 | claude | pair | 1953380 | 1955428 | 64 | 10587 | 4399490 | 1346736 | 0.852 | 4.37 | 0.851 | 0.869 |
| 240 | codex | pair | 1951002 | 1953050 | 64 | 9885 | 5012387 | 1336832 | 1.077 | 4.35 | 1.075 | 1.123 |
| 2000 | agy | pair | 15780885 | 17352256 | 4252 | 35754 | 53233957 | 2841568 | 10.784 | 7.63 | 10.791 | 10.935 |
| 2000 | agy | catchup | 7876754 | 37978912 | 9280 | 21362 | 38249416 | 3949680 | 11.957 | 8.70 | 11.964 | 12.311 |
| 2000 | agy | idle | 7822 | 8249444 | 2015 | 1180 | 2352678 | 2565280 | 1.633 | 8.77 | 1.631 | 1.688 |
| 2000 | agy | restart | 7822 | 8249444 | 2015 | 1180 | 2352678 | 2565280 | 1.623 | 8.76 | 1.620 | 1.706 |
| 2000 | agy | append | 11733 | 8249444 | 2015 | 1191 | 2375582 | 2576768 | 1.681 | 8.80 | 1.679 | 1.723 |
| 2000 | agy | revision (reset) | — | 8245348 | 2014 | 1111 | 2291912 | 2552096 | 1.604 | 8.78 | 1.602 | 1.749 |
| 2000 | agy | equal | 7822 | 8245348 | 2014 | 1179 | 2348310 | 2565280 | 1.675 | 8.78 | 1.673 | 1.732 |
| 2000 | agy | delete (reset) | — | 8241252 | 2013 | 1111 | 2291912 | 2552096 | 1.617 | 8.77 | 1.615 | 1.690 |
| 2000 | claude | pair | 16281780 | 16411488 | 574 | 89086 | 36300476 | 1420000 | 6.221 | 4.55 | 6.220 | 6.394 |
| 2000 | codex | pair | 16256282 | 16416704 | 574 | 82199 | 41484645 | 1409312 | 8.070 | 4.54 | 8.068 | 8.190 |
| 10000 | agy | pair | 78982645 | 86966080 | 21310 | 179268 | 264813093 | 2841568 | 52.505 | 7.75 | 52.543 | 52.968 |
| 10000 | agy | catchup | 39415058 | 862465952 | 210602 | 107723 | 195103880 | 3949680 | 175.328 | 8.99 | 175.497 | 177.988 |
| 10000 | agy | idle | 7822 | 41087076 | 10032 | 1180 | 2352678 | 2565280 | 7.470 | 9.04 | 7.467 | 7.880 |
| 10000 | agy | restart | 7822 | 41087076 | 10032 | 1180 | 2352678 | 2565280 | 7.286 | 9.03 | 7.283 | 7.874 |
| 10000 | agy | append | 11733 | 41087076 | 10032 | 1191 | 2375582 | 2576768 | 7.133 | 9.03 | 7.130 | 7.642 |
| 10000 | agy | revision (reset) | — | 41082980 | 10031 | 1111 | 2291912 | 2552096 | 7.153 | 9.04 | 7.150 | 7.537 |
| 10000 | agy | equal | 7822 | 41082980 | 10031 | 1179 | 2348310 | 2565280 | 7.152 | 9.03 | 7.149 | 7.646 |
| 10000 | agy | delete (reset) | — | 41078884 | 10030 | 1111 | 2291912 | 2552096 | 7.123 | 9.07 | 7.121 | 8.361 |
| 10000 | claude | pair | 81417780 | 82120928 | 2894 | 445910 | 180750140 | 1420000 | 30.934 | 4.62 | 30.947 | 31.980 |
| 10000 | codex | pair | 81280282 | 82128832 | 2896 | 410897 | 206805925 | 1409312 | 40.645 | 4.59 | 40.676 | 41.756 |
