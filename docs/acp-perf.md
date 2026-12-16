# ACP duplex performance

Run on Unix with an explicit reference checkout. The script creates a temporary
Cargo consumer outside both repositories. It resolves cached dependencies
offline and links either the reference crate or Agentamer, never both.

```sh
python3 scripts/acp-perf.py /absolute/path/to/senate
```

Every sample uses a fresh process and a single-thread Tokio runtime.
Each row reports the median of five samples for each metric independently.
Group order rotates by one per pass. Descriptor counts must agree across
all five repetitions. Each session
has independent 64 KiB in-memory pipes for inbound and outbound traffic.
There are no agent subprocesses, credentials, network operations or model
calls. Measuring process startup or orphan cleanup requires a separate
stdio test. The only sampling subprocess is a synchronous local ps for the
probe's own RSS. A zero RSS sample indicates unavailable process inspection.

* The reference uses senate-acp at 3f486769. The acp group enables only
  Agentamer's ACP feature. The callback group installs a custom permission
  decider returning Ask. The metadata group also derives and consumes the
  metadata view of every event read. Both compare independently to acp.
  The full group links with runtime and acp, exercising only the ACP API.
* ready starts before configuration and start and ends on Ready after
  initialize and session/new. Each session then performs 16 sequential
  prompts while the other sessions run concurrently. first and complete
  start at prompt submission and end at the first remote message chunk and
  successful TurnEnded respectively. Each response contains 32 chunks
  of 1,024 bytes followed by a permission request that the host cancels.
  Throughput counts remote chunks across the complete timed rounds.
* After a separate round holds 34 events per session undrained, the probe
  samples RSS, drains and asserts completion. The backlog count includes
  TurnStarted, 32 chunks and PermissionRequested. It stays below saturation.
  RSS includes the synthetic peer, buffers, runtime and allocator caches.
  Comparing idle with queued includes intervening prompt processing.
* A final prompt waits for cancellation. cancel measures from Cancel to
  TurnEnded with Cancelled. stop covers Shutdown to joining both the client
  and the peer. Times use the upper median in microseconds across sessions
  or prompts. CPU and peak resident memory are whole-process wait4 samples.
  File descriptor counts use /dev/fd at startup, Ready and shutdown and
  include enumeration overhead.

## Measurements

Apple M2 Max, macOS 27.2.1, Rust 1.100.1 aarch64-apple-darwin, release,
thin LTO, one codegen unit, opt-level s and stripped symbols. The machine
was shared with other builds. The initial single-pass comparison showed 41,489 chunks/s
for 25 ACP sessions and 296,352 with the callback. This large difference
motivated rotating the order and rebuilding the five binaries before
starting any measurements. Treat remaining small differences as noise
unless independently reproduced on an isolated host.

```text
group n ready_us first_us complete_us cancel_us stop_us chunks_s idle_KiB queued_KiB fd_start/idle/end backlog peak_KiB cpu_ms
original 1 101 80 89 6 8 332099 2672 3200 10/10/10 34 3216 6.97
original 10 383 781 854 63 46 365814 3280 5648 10/10/10 340 5680 20.19
original 25 788 1939 2136 147 87 367145 4032 9584 10/10/10 850 9632 42.82
original 100 2993 8241 9056 618 416 348518 7520 29216 10/10/10 3400 29376 162.61
acp 1 87 25 100 7 10 296111 2704 3168 10/10/10 34 3200 7.02
acp 10 348 208 910 62 58 350009 3296 4896 10/10/10 340 4960 19.95
acp 25 722 521 2243 172 123 351353 4080 7568 10/10/10 850 7616 43.17
acp 100 2594 2107 9289 675 485 336916 7616 20592 10/10/10 3400 20736 161.36
callback 1 82 23 102 7 10 314135 2656 3088 10/10/10 34 3136 6.75
callback 10 321 211 907 65 65 344183 3232 4816 10/10/10 340 4880 20.76
callback 25 709 524 2273 163 110 347853 4064 7488 10/10/10 850 7552 43.33
callback 100 2581 2141 9498 698 517 331361 7552 20544 10/10/10 3400 20720 163.69
metadata 1 87 23 97 7 12 321263 2656 3136 10/10/10 34 3168 7.6
metadata 10 327 214 924 70 64 335931 3232 4880 10/10/10 340 4944 21.27
metadata 25 706 530 2303 167 116 340661 4080 7552 10/10/10 850 7600 44.63
metadata 100 2507 2151 9398 649 432 336108 7536 20608 10/10/10 3400 20768 160.83
full 1 88 25 100 7 9 308860 6096 6560 10/10/10 34 6592 8.12
full 10 328 218 936 67 61 337425 6688 8288 10/10/10 340 8352 22.3
full 25 736 528 2300 161 116 343289 7568 10960 10/10/10 850 11024 45.02
full 100 2603 2167 9668 701 495 327175 10992 24000 10/10/10 3400 24176 166.2
```

At 100 sessions the ACP-only run delivered 336,916 chunks/s against 348,518
for the reference. The first remote chunk arrived earlier (2.11 vs 8.24 ms)
but completion took longer (9.29 vs 9.06 ms). Sampling at 3,400 queued
events found 20,592 KiB vs 29,216 KiB RSS. These results include the peer
and the cooperative scheduling of a single executor. The groups differ
in transport, queue bounds and workspace setup. This comparison cannot
isolate which change caused any difference.

At 100 sessions, throughput with the permission callback or metadata stayed
within 2% of the ACP-only sample. Enabling runtime increased idle RSS from
7,616 to 10,992 KiB on this build.

An earlier run with eager workspace initialization exposed one directory
descriptor per session with host callbacks disabled (10/110/10 at 100
sessions). Opening the workspace only when host services require it restored
10/10/10 across all groups and session counts. The table reports the latter
run. These descriptor counts apply only to the in-memory transport.
