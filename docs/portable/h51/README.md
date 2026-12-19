# 0.5.0 local candidate checks

Based on 8680de7943d2aa7037136ada4338e03251edffd2. SDK and manifest
0a86792ab89aac3c216e46b10035f0bf1f05824c. The first verified offline
archive had SHA-256 `34dc49adef286827bef27fb28eddbc8ea2bcbcd7cb33d602f3ac973c108fd1a7`.
Evidence and runner commits also change archive bytes. No registry release.

## Consumer compatibility

The [comparison](../../../scripts/portable/h51/senate.py) exports Senate
c1714c4a2f06552317c701b82f75ee506d2bb5cd from local Git. This was main
at the start. It unpacks the candidate alongside the export and compares
three builds in the same scratch tree. No production checkout changes.

| Build | Actual migration | Result |
| --- | --- | --- |
| Registry 0.4.1 | Existing lock and features | 72 passed, 4 ignored |
| Unpacked 0.5.0 | [Dependency diff](dependency.diff) in workspace manifest and lock | Same 72 passed, 4 ignored |
| Unpacked + portable | [Cumulative diff](portable.diff) adds one machine feature | Same 72 passed, 4 ignored, plus one isolated integration test |

No existing Rust consumer edit was needed to compile or run those tests.
Local paths and removal of registry source/checksum are specific to unpacking.
All three normal graphs contain one rusqlite 0.39.0 and one libsqlite3-sys
0.37.0. Existing acp, runtime, transcript-content, all three readers and
reasoning summaries stay enabled. The [test list](passed.txt) covers Timeline,
delivery and Replace. One ignored parity exporter ran explicitly per build.
All [42 files](inventory.json) matched, including SQLite and expected JSON.
The [M10 contract](m10.md) generates identical normalized records in each build.

The [extra test](../../../scripts/portable/h51/replace.rs) runs only in
the temporary Replace test module. Senate's real reducer splits a synthetic
Codex prompt and delivery. Only the approved prompt enters the payload.
The real handover_kind function downgrades a peer request. The test models
a quiet queue, no prompt, stale wake, one reservation, missing ACK, restart,
reconciliation and interruption. It proves the local transition sequence.
It does not install a daemon barrier or run concurrent live processes.

Senate still needs a transaction joining the queue lease, principal, source
snapshot, target generation and immutable attempt before private delivery.
Reserve before Handover can wake work. Keep Prompt posting and agent_saw
distinct from receipt evidence. A busy adopted target or unknown outcome
must pause. A host must keep the genuine prompt separate from combined
echoes. Retain Senate's policy, reducer, sequence slots and search checkpoints.
No new Timeline API, service, cloud manager or production transport ships.

## Gates and review

On macOS arm64, rustfmt, strict all-target Clippy across default, all, none,
portable alone, metadata and each portable reader, and warnings-as-errors
rustdoc for all and portable passed. Default tests passed 147, all features
366 with three ignored, metadata 48 with one ignored, portable alone 15
including the library test. No-feature builds have no active tests.
Rust 1.95.0 checked all targets and features and passed 14 portable cases
alone and 16 with readers. The standalone package consumer passed offline
including both portable suites. Windows and Linux remain unverified.

The release self-review covered missing opt-in, canonical origins, stale
delivery evidence, retries after refusal, schema rejection and reauthorization.
A stale frozen selection cannot recheck a later consent change. Revalidate
at dispatch. A receipt does not provide cross-target locking. Never convert
a copied receipt, UI sighting or read offset to proof of delivery. Independent
H5.1 delegation returned 403 and the worker was stopped. Earlier reviews do
not cover this change.

[Loopback rerun](observed.txt) reproduced the H5 primary request markers,
interruption and rejected agy auxiliary request. Claude Code was 2.1.353.
No real provider inference, TUI verification or real permission challenge.

## Matched measurements

[First run](concurrent.csv), [repeat](repeat.csv), [warm repeat summary](timings.md)
and [four-build control](control.csv). Both base and lazy labels use lazy
selection. Base is 8680de7, lazy is 0a86792 with synthetic inline consent.
Each sweep alternated four process pairs at 10, 1k, 10k, 100k and 250k turns.
Each cell includes four initial calls and 20 subsequent samples per channel.
The two sweeps each matched 1,008 pairs on payload hash, selected count,
wire bytes, logical reads, allocation count, allocated bytes and retained
bytes. The probe checks fresh rebuilds separately. No cold cache or paid
tokenizer claims.

At 100k populated, native p50/p95 in ms moved from 2.690/2.885 to
2.509/5.025 during other builds. On repeat it moved from 1.750/1.874
to 2.368/2.478. Inline repeat moved from 1.823/2.036 to 2.464/2.647.
The repeat's native median CPU was 1.749 vs 2.370 ms. Both read 248 logical
bytes and allocated 1.049 MB. Process peak was 115.92 vs 116.79 MB.
Reset still reads about 24.29 MB at this size. At 250k empty coverage,
native p50 moved from 0.155 to 0.159 ms with roughly 249 MB peak.

The focused control alternated four builds in forward and reverse order
over eight rounds, 40 warm samples per binary and channel. Binaries 0 and
2 are H5, 1 and 3 are the candidate. Native medians were 2.350, 1.795,
2.349 and 2.070 ms respectively. Native p95 ranged from 2.355 to 2.490 ms.
The slowdown did not reproduce consistently. Keep the populated-tail risk
open. These measurements cannot isolate an optimizer or scheduling effect.

## Reproduction

Run from a clean local Git checkout with populated caches and a fresh target
directory. Use an absolute path for the read-only Senate repository. The
H5 runtime probe has its own isolation instructions in [H5](../h5/README.md).

```sh
export CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup"
export HOME="$(mktemp -d)" CARGO_NET_OFFLINE=true RUSTC_WRAPPER=""
export CARGO_TARGET_DIR="$HOME/target"
out="$HOME/evidence"
cargo package --offline --locked
bash scripts/test-package-consumer.sh
python3 -B scripts/portable/h51/senate.py "$SENATE_REPO" \
  "$CARGO_TARGET_DIR/package/agentamer-0.5.0.crate" "$out"
export COMPARE_H5=1
python3 -B scripts/portable/h41/run.py "$HOME/run.csv" 0a86792
python3 -B scripts/portable/h41/summary.py "$HOME/run.csv"
python3 -B scripts/portable/h51/control.py 0a86792 > "$HOME/control.csv"
```
