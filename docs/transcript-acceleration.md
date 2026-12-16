# Transcript scanning and digest dispatch in the 0.3.0 candidate

Baseline cde8cf0, JSONL f7044b0, combined implementation 293cdc9. Local
measurements use the same production sources as the reviewed candidate.
The checkout contains the [parity controls](simd-parity.md). Recheck before
a release. No live transcript or paid provider is needed.

## Decisions

* **Ship memchr.** Codex and Claude select the optional direct dependency.
  Forward scans search for the first LF. Reverse scans search for the last
  LF within the unconsumed slice. Both preserve absolute byte offsets.
  The resolved 2.8.4 was already present through serde_json. No new normal
  package is needed by the JSONL readers.
* **Defer sha2 0.10.9/asm.** The fast control works on this Mac, but even a
  target-specific optional override for Arm64 Darwin and GNU Linux turns it
  on for every matching sha2 consumer. With consumer Cargo resolver 1, the
  Windows GNU build selected sha2-asm 0.6.4 and failed at its explicit
  Windows compile error. Resolver 3 passed. An alias for the same package
  ID cannot isolate the feature. Its build script also invokes cc with
  -march=armv8-a+crypto. The local Zig driver rejected that spelling.
  Using Clang for the assembly step let the GNU Linux Arm64 check pass.
* **Ship hardware SHA-256 via RustCrypto's 0.11.3 dispatch for agy.**
  The optional sha2-agy alias is limited to transcript-agy on little-endian
  AArch64 macOS and Linux. The crate uses cpufeatures and a software fallback
  when SHA2 instructions are unavailable. Other targets keep the existing
  sha2 0.10 path. No global target flags or new C/assembler build step.
  The bundled SQLite toolchain is still required. The AArch64 benchmark
  executable contained sha256h and sha256h2 instructions on inspection.
  This is static evidence. There was no CPU counter tracing.
* Only the agy row marks and generation-ID hashes use the scoped import.
  The five signed little-endian prefix fields, byte sequences, truncation,
  reconciliation windows and mutation checks are unchanged. Shared file
  binding, HMAC, JSONL anchors and harness hashes stay on 0.10. Feature
  unification within the 0.11 family is possible. Application RUSTFLAGS
  forcing a CPU backend can override the library's normal dispatch.

A separate digest stack costs six additional normal packages on eligible
agy targets (sha2, digest, block-buffer, crypto-common, cpufeatures and
hybrid-array) plus typenum's const-generics feature. Offline vendoring
must include the extra lock entries. The locked SHA crate declares Rust
1.88 and the project retains Rust 1.95. For compatibility tests, compare
package/version and feature sets independent of Cargo tree traversal
depth. Permit only this targeted change. The [archive tests](compat-030.md)
also compare serialized output with 0.2.0.

## Reproduce

Use an Apple silicon Mac, Python 3.11+, Git history and a populated
offline cache including sha2-asm 0.6.4 for the experimental variants.
The nested benchmark workspace and raw results stay outside the packaged
library. Run locally from the repository root with no other benchmarks.

```sh
export CARGO_NET_OFFLINE=true
b=scripts/content-bench
d=$(mktemp -d)
python3 "$b/variants.py" "$d"
python3 "$b/ablate.py" "$d"/{base,lines,sha,both,hw,combined} > "$d/results.csv"
python3 "$b/ablate.py" --short "$d"/{combined,base} > "$d/recheck.csv"
python3 "$b/summarize.py" "$d/results.csv"
python3 "$b/cost.py" "$d"/{base,lines,sha,both,hw,combined}
python3 scripts/simd-parity.py "$d"/{base,lines,sha,both,hw,combined}
RUSTFLAGS='--cfg sha2_256_backend="soft"' python3 scripts/simd-parity.py .
python3 scripts/check-simd-targets.py .
```

To reproduce the resolver negative control, create a temporary Cargo
workspace with resolver = "1" and Agentamer as a path dependency from
the sha export with defaults disabled and transcript-agy enabled. Use
`cargo tree --target x86_64-pc-windows-gnu -e normal,build`, then
`cargo check --target x86_64-pc-windows-gnu` with a suitable C toolchain.
Repeat with the combined export. The consumer's workspace controls resolution.

## Six-way experiment

Apple M2 Max, aarch64-apple-darwin, stable Rust 1.100.1, release builds.
base is the preserved RC. lines changes only LF search. sha and both are
the rejected 0.10 asm override without and with memchr. hw is the scoped
0.11 backend alone. combined is the selected implementation. All cases use
the same driver. Identical synthetic file bytes are checked with SHA-256
before timing. Each build runs in a new process for each workload. The
second pass reverses build order, yielding ABBA per pair. The driver
checks record counts, read counters, ordered text, tool results, latest and
preceding pages, append and reset. Page sizes are 64 records or eight wide
records. Metadata runs exclude the content projection feature.

Each replay or page median pools 42 timings. Idle, append and reset pool
102. See scripts/content-bench/results for 56,160 raw samples, the reverse
order recheck and size measurements. Use summarize.py for nearest-rank p95.
Files were recently generated. OS caches were warm and host load varied.
These are measurements of these fixtures only.

| Median ms | base | lines | sha | both | hw | combined |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Codex content replay, 4 KiB | 20.374 | 14.637 | 20.706 | 14.312 | 20.599 | 14.711 |
| Claude content replay, 4 KiB | 16.174 | 10.283 | 16.057 | 10.216 | 16.239 | 10.199 |
| Codex metadata replay, 4 KiB | 18.532 | 12.751 | 18.536 | 12.947 | 18.841 | 13.738 |
| Claude metadata replay, 4 KiB | 15.785 | 9.975 | 15.727 | 9.919 | 15.790 | 10.014 |
| agy metadata replay, 4 KiB | 60.957 | 64.299 | 19.048 | 18.585 | 18.886 | 21.303 |
| agy content replay, 4 KiB | 11.938 | 12.202 | 11.090 | 11.627 | 11.294 | 11.680 |
| agy content idle, 1 MiB | 6.478 | 6.557 | 1.549 | 1.484 | 1.430 | 1.461 |
| agy content append, 1 MiB | 9.834 | 9.942 | 2.342 | 2.247 | 2.148 | 2.164 |

The regular and wide cases contain 4,096 × 4 KiB and 16 × 1 MiB of text.
Narrow agy content replay saves little because only retained edges need
hashing. The idle wide-row comparison reads 2,097,182 bytes in every build
and the append reads 3,145,773. Median wide content replay fell by 20.9%,
22.2% and 65.8% for Codex, Claude and agy respectively. The same sequence
for tiny payloads (2,048 × 32 B) gave 5.4%, 6.6% and 2.9%. For 512
alternating messages and results, cycling 16 to 65,537 bytes, reductions
were 36.8%, 47.4% and 18.8%. Width zero in CSV denotes this mixed case.

Outliers matter. For 4 KiB agy metadata the combined run's idle p95
rose from 262 to 613 µs and append p95 from 316 to 784 µs. A fresh
combined/base/base/combined run gave idle p50/p95 186/245 versus 203/246 µs
and append 187/359 versus 212/272 µs. Replay medians were 18.72 versus
60.16 ms. The 4 KiB append tail still warrants monitoring. Do not
extrapolate throughput wins to all short operations.

## Linked size and no-feature control

Independent path consumers use opt-level s, thin LTO, one codegen unit and
symbol stripping. The no-feature case references no library symbol and is
a deliberate dead-code control. The other cases link process inspection,
ACP configuration or reader snapshots. No startup cost is inferred.
No features stayed at zero normal/build dependencies on this Mac and
322,832 bytes. Default stayed at 52 normal plus one build-only package
and 323,824 bytes. ACP stayed at 22 normal and zero build-only with a
16-byte size difference. Codex transcript stayed at 22 plus one and
479,824 bytes. agy transcript moved from 27 plus six to 33 plus six and
1,471,120 to 1,471,264 bytes. The rejected override also increased the
default consumer's graph to 53 plus four. Build-only counts are additional
packages reached with build edges enabled.
