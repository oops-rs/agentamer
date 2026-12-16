# Integrated performance checks

On macOS 27.2.1, M2 Max, 96 GiB, Rust 1.100.1 for aarch64-apple-darwin.
Release builds use thin LTO, opt-level s, one codegen unit and symbol stripping.
These local workloads use synthetic records, temporary workspaces and Tokio
duplex peers. There are no model calls. The scripts require a Git checkout
with the source revisions, Python 3 and a populated offline Cargo cache.

```sh
python3 scripts/rc-perf.py readers
python3 scripts/rc-perf.py acp
```

## Readers before review

Run the same [reader fixture](transcript-benchmarks.md) in three rotating
orders. Control uses an isolated Git archive of 11033e6932a7. Candidate
enables only the three readers, combined also compiles ACP. This measures
feature interaction without running a peer. Per-stage values are medians
of three processes, in microseconds unless indicated. Repeated scan rows
represent the last, nominally 100 MiB, file. No OS cache flushing. Whole
process CPU, end RSS and peak RSS include fixture generation, allocations
for the exact ID check, oversize records and the WAL writer. The 25-source
case includes OS thread start and join.

The first sweep on the integration baseline returned warm scan times of
303, 162 and 465 ms on the same candidate executable versus 150, 149 and
163 ms on the control. The reader and example sources had no code changes
relative to the control. The spread warranted another full sweep. The
host was shared with other compiler and test processes. Neither absolute
timings nor the difference between individual wall times is a guarantee.

Second sweep on the same host. The earlier warm wall-time difference
reversed, so repeat on a reserved host before drawing a regression or
speedup conclusion. Reader-only versus combined CPU differed by about
3%. Reading 100 new records with keyed fingerprints took about 4.9
times as long as without on the integrated reader. Full scans traversed
104,681,830 bytes while idle polls read only the two anchors plus metadata.
The WAL fixture rechecked 131,102 bytes even when idle.

```text
case control candidate combined
peak_KiB 84816 86736 85168
cpu_ms 5783.93 5528.45 5710.72
first 156455.79 162321.17 186295.12
warm 185689.17 166191.46 185028.75
snapshot 251368 211180 240823
idle 37.12 36.12 39.88
retained_KiB 84592 86512 84944
one 51.21 48.62 48.17
hundred 298.58 294.42 314.96
aggregate 377.46 316.67 327.92
keyed 1445.21 1443.62 1393.17
compacted 3631.12 3676.83 3483.08
oversize 5390.04 5085.62 5062.46
recover 56.92 54.92 60.25
idle25 1729.04 1432.67 875.79
db-first 886953.83 620713.46 634842.42
db-warm 674615.83 608834.88 618335.04
db-idle 927.96 965.92 932.58
db-wal 1393.5 1333.04 1330.92
```

## ACP and combined exercise before review

This uses the [same duplex peer and event barriers](acp-perf.md). Each
cell is the median of eight fresh processes, rotating group order. Each
process runs one single-thread Tokio runtime with 1, 25 or 100 independent
sessions, including 16 timed prompts per session, 32 chunks per prompt,
a permission fence, a separate backlog test and a cancellation. No
commercial executable participates. Metrics include the peer and harness.
Task counts are live Tokio tasks at the Ready barrier, backlog barrier
and after joins. They include the drivers and exclude OS threads, so
cannot count suspended futures or certify child reaping. Run the
[real ACP acceptance](real-acp.md) separately for subprocess behavior.

* control uses the isolated 9053c609a1d2 export. candidate uses ACP alone.
  combined also compiles the three parsers and the hooks below. These
  groups all keep host services disabled.
* poll appends one synthetic Codex request per completed turn, polls and
  verifies counts on a blocking worker for each connection. Completion
  includes writing, dispatching, opening, decoding and folding. This is
  a controlled workload, not a claim about real Codex ACP support.
* registered enables workspace reads with no inbound read requests.
* disabled, deny and allow all add one host file request before the
  permission fence on each completed prompt. Disabled expects rejection
  without authorization. Deny enables reads and yields once before
  refusal. Allow yields once and expects the exact synthetic file contents.
  All three retain Ask for agent permission requests. Compare these groups
  to distinguish callback registration, validation plus decision, and
  actual execution. No human or remote decision latency is simulated.

```text
group n ready_us first_us complete_us cancel_us stop_us chunks_s idle_KiB queued_KiB fd_start/idle/end backlog idle_tasks queued_tasks end_tasks peak_KiB cpu_ms
control 1 84.5 24.5 100.5 7.5 10.5 293043.0 2640.0 3104.0 10/10/10 34.0 4.0 4.0 0.0 3136.0 7.335
control 25 743.5 552.5 2424.0 184.5 123.5 321328.0 4072.0 7592.0 10/10/10 850.0 100.0 100.0 0.0 7640.0 46.395
control 100 2858.5 2327.0 10668.5 712.5 469.5 296624.5 7608.0 20408.0 10/10/10 3400.0 400.0 400.0 0.0 20568.0 181.54
candidate 1 90.5 25.0 100.5 7.0 11.0 296229.5 2696.0 3168.0 10/10/10 34.0 4.0 4.0 0.0 3216.0 7.56
candidate 25 749.0 565.5 2479.5 207.0 155.0 314058.5 4136.0 7576.0 10/10/10 850.0 100.0 100.0 0.0 7648.0 47.165
candidate 100 2823.5 2432.5 11150.5 718.5 508.5 278258.5 7720.0 20456.0 10/10/10 3400.0 400.0 400.0 0.0 20632.0 191.62
combined 1 97.0 25.5 102.0 7.0 11.5 284685.5 2896.0 3400.0 10/10/10 34.0 4.0 4.0 0.0 3416.0 8.09
combined 25 797.0 576.0 2562.0 187.5 138.0 305229.0 4368.0 7736.0 10/10/10 850.0 100.0 100.0 0.0 7776.0 48.81
combined 100 2944.0 2401.5 10920.0 771.5 549.0 292615.0 8064.0 20624.0 10/10/10 3400.0 400.0 400.0 0.0 20768.0 184.03
poll 1 85.5 27.0 184.5 8.0 10.5 157807.0 2896.0 3456.0 10/10/10 34.0 4.0 4.0 0.0 3464.0 9.87
poll 25 1507.5 512.5 2622.0 12.0 6.5 283538.0 4376.0 9104.0 10/10/10 850.0 100.0 100.0 0.0 9288.0 99.32
poll 100 5954.5 2439.5 11843.5 10.0 6.0 251431.0 8080.0 25064.0 10/10/10 3400.0 400.0 400.0 0.0 25896.0 424.96
registered 1 126.0 27.0 105.0 8.0 14.5 270625.5 2896.0 3408.0 10/11/10 34.0 4.0 4.0 0.0 3432.0 8.245
registered 25 1033.0 573.0 2608.5 186.5 149.0 304132.5 4384.0 7744.0 10/35/10 850.0 100.0 100.0 0.0 7776.0 49.67
registered 100 3915.0 2485.5 11256.0 715.0 597.5 280196.0 8104.0 20672.0 10/110/10 3400.0 400.0 400.0 0.0 20816.0 194.94
disabled 1 92.0 43.0 124.0 7.5 11.0 240829.5 2888.0 3480.0 10/10/10 34.0 4.0 4.0 0.0 3496.0 8.33
disabled 25 766.0 925.5 2977.5 178.5 130.0 266078.5 4336.0 7712.0 10/10/10 850.0 100.0 100.0 0.0 7744.0 55.55
disabled 100 2854.5 3882.0 13241.5 730.0 515.0 239933.0 8080.0 20520.0 10/10/10 3400.0 400.0 400.0 0.0 20672.0 223.285
deny 1 125.5 44.0 180.0 7.0 12.5 161997.0 2896.0 3544.0 10/11/10 34.0 4.0 4.0 0.0 3560.0 9.35
deny 25 1032.0 525.5 3258.0 176.5 146.5 238978.5 4384.0 8312.0 10/35/10 850.0 100.0 100.0 0.0 8464.0 89.2
deny 100 3772.0 2359.5 13725.0 713.5 573.5 219890.0 8112.0 22480.0 10/110/10 3400.0 400.0 400.0 0.0 22704.0 357.5
allow 1 120.0 43.0 205.5 7.0 13.0 145398.0 2904.0 3552.0 10/11/10 34.0 4.0 4.0 0.0 3568.0 9.79
allow 25 1014.0 63.5 3225.5 171.0 148.0 240933.0 4376.0 8544.0 10/35/10 850.0 100.0 100.0 0.0 8672.0 119.525
allow 100 3678.5 65.0 13094.0 729.0 599.5 238602.5 8112.0 22760.0 10/110/10 3400.0 400.0 400.0 0.0 22984.0 454.6
```

In a preliminary five-pass sweep the 100-session throughput ordering
reversed (243k control, 297k candidate). Balancing all eight positions
gave 297k and 278k respectively. The candidate took about 6% more CPU
and 4.5% longer to complete at 100 sessions. At one session the two
medians for completion were identical. These results do not isolate a
single implementation change.

At one session with the same read request, immediate disabled-service
rejection took 124 µs per prompt. Validation plus async denial took 180 µs,
and approval plus execution took 205.5 µs. Enabling callbacks pinned one
additional root descriptor per session. All descriptor counts returned
to baseline. Median live task counts ended at zero. Active polling and
appending increased 100-session CPU from 184 to 425 ms relative to the
combined control. The polling variant also creates files at startup and
moves work to the blocking pool. That spreads out subsequent cancellations
and shutdowns, so shorter latencies in those columns cannot be interpreted
as faster protocol handling.

## Post-review measurements

Reran both benchmarks after sharing duplicate-key rejection across the ACP
and JSONL decoders, retaining only active parser state in the cursor, and
prioritizing queued cancellation over approvals. These are fresh builds
including the original feature branch controls and the same workloads.
These changes were measured together. Separate runs do not isolate each
change or other activity on this shared host.

### Reader medians

```text
case control candidate combined
peak_KiB 84848 84720 84800
cpu_ms 5234.28 5334.58 5356.09
first 150115.67 157938.92 159472.42
warm 151346.62 158492.46 157153.42
snapshot 184554 183380 185919
idle 34.08 32.62 32.08
retained_KiB 84624 84496 84576
one 45.29 44.83 46.46
hundred 288.96 304.83 305.92
aggregate 305.75 329.25 326.5
keyed 1351.79 1402.67 1391.25
compacted 3317.88 3278.25 3268.62
oversize 4381.58 4399.79 4381.0
recover 49.62 51.62 50.88
idle25 507.38 489.71 509.42
db-first 582691.33 595407.08 584044.17
db-warm 586220.38 586064.42 596353.38
db-idle 914.75 939.92 915.5
db-wal 1269.29 1312.29 1284.67
```

| Readers only | Before review (µs) | After review (µs) |
| --- | ---: | ---: |
| warm | 166191.46 | 158492.46 |
| snapshot | 211180 | 183380 |
| idle | 36.12 | 32.62 |
| one | 48.62 | 44.83 |
| hundred | 294.42 | 304.83 |
| keyed | 1443.62 | 1402.67 |
| db-warm | 608834.88 | 586064.42 |
| db-idle | 965.92 | 939.92 |
| db-wal | 1333.04 | 1312.29 |

With all readers enabled, a serialized JSONL cursor for the large file
went from 2995 to 2861 bytes, and
the SQLite cursor from 708 to 404
bytes. Digest serialization can vary slightly across source paths.

### ACP medians

```text
group n ready_us first_us complete_us cancel_us stop_us chunks_s idle_KiB queued_KiB fd_start/idle/end backlog idle_tasks queued_tasks end_tasks peak_KiB cpu_ms
control 1 84.5 24.5 102.5 7.5 10.0 305946.0 2672.0 3144.0 10/10/10 34.0 4.0 4.0 0.0 3176.0 7.14
control 25 724.0 543.0 2364.0 173.5 133.5 331655.5 4080.0 7528.0 10/10/10 850.0 100.0 100.0 0.0 7576.0 45.285
control 100 2634.5 2235.0 9981.0 701.5 522.0 317710.0 7560.0 20552.0 10/10/10 3400.0 400.0 400.0 0.0 20720.0 170.105
candidate 1 91.5 25.0 100.0 8.0 10.0 304186.0 2712.0 3184.0 10/10/10 34.0 4.0 4.0 0.0 3232.0 7.05
candidate 25 736.5 544.5 2365.5 177.0 144.0 328031.0 4160.0 7664.0 10/10/10 850.0 100.0 100.0 0.0 7728.0 45.155
candidate 100 2592.0 2235.0 10003.5 722.0 526.5 318601.5 7632.0 20720.0 10/10/10 3400.0 400.0 400.0 0.0 20912.0 169.345
combined 1 97.5 26.0 102.0 7.0 12.5 297999.5 2888.0 3384.0 10/10/10 34.0 4.0 4.0 0.0 3432.0 7.3
combined 25 740.5 537.0 2326.5 168.0 126.5 337691.5 4336.0 7816.0 10/10/10 850.0 100.0 100.0 0.0 7872.0 44.31
combined 100 2642.5 2247.0 10038.5 693.0 498.0 314495.5 8032.0 21024.0 10/10/10 3400.0 400.0 400.0 0.0 21184.0 172.805
poll 1 78.5 30.0 188.0 8.0 11.5 155633.0 2896.0 3504.0 10/10/10 34.0 4.0 4.0 0.0 3536.0 9.105
poll 25 1390.0 489.5 2486.5 10.5 6.5 308757.5 4368.0 9312.0 10/10/10 850.0 100.0 100.0 0.0 9448.0 94.265
poll 100 5410.5 2306.5 11131.0 10.0 7.0 275089.0 8064.0 25016.0 10/10/10 3400.0 400.0 400.0 0.0 26280.0 380.235
registered 1 121.5 24.5 101.0 7.5 12.5 301709.5 2888.0 3408.0 10/11/10 34.0 4.0 4.0 0.0 3464.0 7.39
registered 25 996.5 539.0 2390.5 180.5 152.0 329074.0 4392.0 7848.0 10/35/10 850.0 100.0 100.0 0.0 7904.0 46.06
registered 100 3705.5 2276.0 10341.0 719.0 661.5 308900.0 8104.0 21096.0 10/110/10 3400.0 400.0 400.0 0.0 21256.0 176.955
disabled 1 85.0 44.0 128.5 7.0 11.0 239581.5 2888.0 3472.0 10/10/10 34.0 4.0 4.0 0.0 3504.0 7.95
disabled 25 699.5 872.5 2883.0 175.0 138.0 271461.0 4336.0 7840.0 10/10/10 850.0 100.0 100.0 0.0 7888.0 54.09
disabled 100 2909.0 3666.5 12197.5 717.5 551.0 260529.0 8040.0 20896.0 10/10/10 3400.0 400.0 400.0 0.0 21056.0 206.21
deny 1 119.0 40.0 168.0 7.0 12.5 175115.5 2896.0 3544.0 10/11/10 34.0 4.0 4.0 0.0 3584.0 8.53
deny 25 999.0 482.5 3020.5 180.5 165.0 259586.5 4384.0 8368.0 10/35/10 850.0 100.0 100.0 0.0 8560.0 83.445
deny 100 3660.0 2230.0 13349.5 715.0 615.0 236591.5 8080.0 22752.0 10/110/10 3400.0 400.0 400.0 0.0 23104.0 341.6
allow 1 113.5 41.0 208.5 7.0 12.5 145213.5 2896.0 3560.0 10/11/10 34.0 4.0 4.0 0.0 3600.0 9.18
allow 25 953.5 62.5 3147.5 176.0 160.0 247954.0 4384.0 8584.0 10/35/10 850.0 100.0 100.0 0.0 8768.0 117.71
allow 100 3798.0 64.0 13020.5 773.5 655.0 239723.5 8080.0 23128.0 10/110/10 3400.0 400.0 400.0 0.0 23424.0 457.945
```

| Scenario | Before completion (µs) | After completion (µs) | Before chunks/s | After chunks/s |
| --- | ---: | ---: | ---: | ---: |
| control-100 | 10668.5 | 9981.0 | 296624.5 | 317710.0 |
| candidate-100 | 11150.5 | 10003.5 | 278258.5 | 318601.5 |
| combined-100 | 10920.0 | 10038.5 | 292615.0 | 314495.5 |
| poll-100 | 11843.5 | 11131.0 | 251431.0 | 275089.0 |
| disabled-1 | 124.0 | 128.5 | 240829.5 | 239581.5 |
| deny-1 | 180.0 | 168.0 | 161997.0 | 175115.5 |
| allow-1 | 205.5 | 208.5 | 145398.0 | 145213.5 |

At 100 sessions candidate-only throughput and completion time were within
1% of the contemporary control. Cancellation took 722 µs versus 701.5 µs
for the control. The control also changed between sweeps, so the earlier
6% throughput difference does not reproduce consistently. Registration
continued to cost one descriptor per session. All groups returned to the
baseline descriptor count and the final median task count remained zero.
The current reader-only warm scan took about 5% longer than its control,
with similar aggregate time and smaller serialized cursors. The small
timing differences do not warrant dropping duplicate-key validation.
