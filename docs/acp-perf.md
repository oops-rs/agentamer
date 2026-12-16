# ACP duplex performance

These are earlier feature-branch measurements. For the integrated build,
see [RC measurements](rc-perf.md) and [dependency controls](rc-compatibility.md).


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
original 1 108 83 93 6 9 323922 2704 3216 10/10/10 34 3232 7.43
original 10 375 789 870 64 54 347206 3296 5728 10/10/10 340 5760 21.55
original 25 879 1983 2175 158 104 355690 4016 9584 10/10/10 850 9632 44.8
original 100 3174 8758 9790 626 478 325994 7552 29264 10/10/10 3400 29408 173.91
acp 1 90 24 100 7 10 309459 2656 3088 10/10/10 34 3120 7.03
acp 10 339 213 906 70 67 341273 3248 4864 10/10/10 340 4944 21.42
acp 25 733 543 2430 165 120 323182 4080 7536 10/10/10 850 7600 46.42
acp 100 2734 2393 10667 680 540 295926 7616 20640 10/10/10 3400 20816 182.3
callback 1 96 25 98 7 12 301435 2672 3152 10/10/10 34 3184 7.38
callback 10 332 215 933 69 67 334947 3248 4848 10/10/10 340 4912 21.37
callback 25 739 544 2362 163 132 328150 4064 7536 10/10/10 850 7600 45.56
callback 100 2875 2418 11042 718 583 295752 7600 20640 10/10/10 3400 20816 183.04
metadata 1 90 26 100 7 10 297602 2688 3152 10/10/10 34 3184 7.58
metadata 10 348 221 961 73 65 324647 3248 4848 10/10/10 340 4912 21.92
metadata 25 727 542 2355 176 126 326960 4080 7504 10/10/10 850 7568 45.92
metadata 100 2614 2295 10571 712 523 303590 7616 20576 10/10/10 3400 20752 178.6
full 1 83 25 100 7 10 306640 6096 6528 10/10/10 34 6576 8.63
full 10 327 220 959 64 65 324635 6640 8176 10/10/10 340 8240 23.14
full 25 731 557 2356 180 137 328927 7520 10944 10/10/10 850 11008 47.38
full 100 2697 2326 10318 755 548 307624 10976 23952 10/10/10 3400 24128 177.07
```

At 100 sessions the ACP-only run delivered 295,926 chunks/s against 325,994
for the reference. The first remote chunk arrived earlier (2.39 vs 8.76 ms)
but completion took longer (10.67 vs 9.79 ms). Sampling at 3,400 queued
events found 20,640 KiB vs 29,264 KiB RSS. These results include the peer
and the cooperative scheduling of a single executor. The groups differ
in transport, queue bounds and workspace setup. This comparison cannot
isolate which change caused any difference.

At 100 sessions, throughput with the permission callback or metadata stayed
within 3% of the ACP-only sample. Enabling runtime increased idle RSS from
7,616 to 10,976 KiB on this build.

An earlier run with eager workspace initialization exposed one directory
descriptor per session with host callbacks disabled (10/110/10 at 100
sessions). Opening the workspace only when host services require it restored
10/10/10 across all groups and session counts. The table reports the latter
run. These descriptor counts apply only to the in-memory transport.
