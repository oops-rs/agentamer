# Agentamer 0.3 series local acceptance

Agentamer 0.3.0 added opt-in native content without changing the default
runtime. The 0.3.1 gates below compare the patch with both published
baselines. The historical 0.2 review, CI results and real harness probes
describe that version only.

See [reader acceleration](transcript-acceleration.md) for the subsequent
SIMD and hardware SHA compatibility gates.

## Compatibility gates

| Configuration | What to check |
| --- | --- |
| No defaults, content alone | No runtime, SQLite or reader selected |
| Default runtime, process, ACP | Existing APIs and independent feature slices |
| Each transcript reader, content off and on | Identical normal and build dependency trees, old cursor restarts and ordered native evidence |
| All readers with runtime and ACP, no defaults | Production consumer configuration, one bundled SQLite dependency |
| Same configuration with content enabled by a second dependency | No payloads through metadata APIs and no change to the ordinary fixture summaries |
| All features | Test support and combined behavior, including physical page replay and recovery fixtures |

The [external comparison](compat-030.md) starts from crates.io 0.2.0 and
checks the source commit and SHA-256 of the trusted local archive. Run from
a clean checkout with dependencies cached. Use an environment without
harness executables on PATH or inherited credentials for the synthetic
checks. Do not run the optional installed-harness probes for this gate.

```sh
cargo fmt --all -- --check
cargo clippy --offline --locked --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --offline --locked --no-deps --all-features
cargo test --locked --offline
cargo test --locked --offline --all-features
cargo +1.95.0 check --locked --offline --all-features --all-targets
CARGO_NET_OFFLINE=true bash scripts/check-features.sh
cargo package --offline --locked
bash scripts/test-package-consumer.sh
bash scripts/check-agy-cursors.sh target/package/agentamer-0.3.1
python3 scripts/check-030-compat.py target/package/agentamer-0.3.1.crate
RUSTUP_TOOLCHAIN=1.95.0 python3 scripts/check-030-compat.py target/package/agentamer-0.3.1.crate
```

For a separate downstream compilation check, export the pinned Senate
commit into a disposable directory with git archive. Check the three
libraries with the original locked registry dependency. In the **export
only**, replace the single workspace Agentamer dependency with the absolute
path to the unpacked archive, keeping default-features false. Resolve once
offline and repeat with content enabled. No service or CLI needs launching.

```sh
cargo check --locked --offline --lib -p senate-machine -p senate-ipc -p senate-bridge
# After changing the temporary manifest only
cargo check --offline --lib -p senate-machine -p senate-ipc -p senate-bridge
cargo check --locked --offline --lib -p senate-machine -p senate-ipc -p senate-bridge --features agentamer/transcript-content
cargo tree --locked --offline -p senate-machine -e normal -i libsqlite3-sys
```

## Independent findings

| Risk | Failure on the initial candidate | RC regression |
| --- | --- | --- |
| High | A sparse resume header cleared known child scope and changed forward versus reverse evidence | rc_jsonl and codex_transcript retain the child flag, including after restart. The root control stays chargeable |
| High | A late duplicate generation bypassed ordering checks and let later unanchored usage appear after the wrong checkpoint | rc_agy requires Reset before suppressing a crossing repeat. An in-order duplicate still contributes once |
| Medium | Invalid agy model wire left a partially decoded response ID on a diagnostic | rc_agy checks that only the base position and identity survive |
| Consumer migration | A query-only header looked identical to user response text. Claude error categories shared a stop variant | rc_evidence distinguishes query, error class, origin, stop and unsupported fragments. Application arbitration stays downstream |

Additional hardening preserves stop or error evidence after an unsupported
Claude fragment without attaching private payloads to diagnostics.
The agy reader reuses a verified forward predecessor in the same snapshot.
Its same-size penultimate edit control still invalidates the cursor.

See [delivery and recovery evidence](rc-evidence.md), [content limits](content.md)
and [performance controls](content-bench/README.md). A passing local build
does not establish live runtime compatibility, native platform coverage
outside the test host, or production delivery guarantees.
