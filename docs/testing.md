# Testing

## Local checks

From a clean checkout with the locked dependencies available, run

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --all-features
cargo test --locked
cargo test --locked --all-features
cargo test --locked --no-default-features --features process --lib
cargo test --locked --doc
cargo test --locked --no-default-features --features claude,serde_json/preserve_order --lib fingerprint_ignores
cargo run --locked --example pty_session
cargo run --locked --example harness_config
```

CI also checks and lints every individual feature with defaults disabled.
The Clippy configuration permits unwraps in test code. Production code
retains the manifest warnings. The test harness needs permission to inspect
its children, allocate pseudoterminals and bind local Unix sockets on Unix.
The private-parent fixture uses copies of the test executable so other tests
cannot change its expected child count. Linux also holds an exited child
unreaped with `waitid(WNOWAIT)` while checking process and child evidence.
The Linux tests use `cc -pthread` to build a temporary fixture whose main
thread calls `pthread_exit` while a worker remains alive.

## Portable and installed-runtime checks

Most tests use temporary directories, local peers and the test executable
itself. The Codex discovery test skips an absent executable by default.
With Codex installed it uses temporary `HOME`, `CODEX_HOME` and project
directories, checks startup configuration and issues `initialize` and
`hooks/list`. It sends no model turn. To make absence a failure, run

```sh
AGENTAMER_REQUIRE_REAL_HARNESSES=1 cargo test --locked
```

Use a test environment free of user credentials and inherited session
markers. In the Cargo suite the switch requires local Codex discovery only.
The separate scripts below exercise Claude and agy in temporary profiles. See [compatibility](compatibility.md).

## Evidence and failure injection

Keep process start, runtime readiness, turn start, turn completion, process
exit, tool result, approval request and approval resolution separate in
test assertions. For example, a process can start and exit before its first
handshake. A failed tool can finish while a turn continues. Only the
embedding application defines task acceptance, evidence trust, independent
review and memory policy. See the [signal table](architecture.md#runtime-evidence).

| Failure to inject | Test seam and expected observation |
| --- | --- |
| Process crash | End a controlled PTY child with a nonzero status. Check `wait` and the previous binding separately. |
| Backend loss | Close the local peer or terminate a dedicated backend after startup. Check the RPC error and process binding independently. |
| Interrupted launch | Drop an unpublished session. Bound the wait for the child's binding to end, as in `tests/standalone.rs`. |
| Session replacement | Send a different `thread.id` in a fake resume response. Expect a protocol error. Invalid Claude or agy IDs must leave no overlay. |
| Lost connection | Use a duplex peer that stays silent or closes mid-frame. Check timeout or read failure and discard a connection with uncertain writes. |
| Interrupted tool execution | Feed `PostToolUseFailure` with `is_interrupt=true`. Assert both outcome flags and the same request fingerprint. |

## Packaged consumer

```sh
cargo fetch --locked
cargo package --locked
./scripts/test-package-consumer.sh
```

The script runs offline and requires Python 3. It packages the clean checkout, unpacks the archive
outside the repository and creates an independent Cargo workspace. Set
`TMPDIR` outside the checkout. The script rejects `senate*` packages across all
target platforms and uses Cargo metadata to reject local dependencies
outside the consumer and the unpacked crate. It compiles without defaults,
tests the process-only binding and runs the packaged `standalone` tests with
`runtime`. It builds and executes the PTY example as the consumer binary,
printing its stripped size before cleanup. Compare sizes on the same target
and Rust version with identical release settings.

To count unique normal packages including distinct versions and excluding
the root, change the feature in this command as needed.

```sh
cargo tree --locked -e normal --prefix none --no-default-features --features process \
  | awk '$1 != "agentamer" {print $1, $2}' | sort -u | wc -l
```

## ACP

Use a host without production credentials. The example starts a local copy
of itself, uses a temporary directory and exercises in-memory strict resume.

```sh
cargo test --locked --no-default-features --features acp
cargo test --locked --no-default-features --features acp-test-support
cargo run --locked --no-default-features --features acp-test-support --example acp_session
```

The package consumer executes the extracted example and scripted tests.
Separate probes cover [real agy](real-acp.md), [reference parity](acp-migration.md),
[launch and transport behavior](acp-transport.md), [performance](acp-perf.md)
and [build costs](acp-sizes.md).

Run `bash scripts/check-features.sh` for ACP with each reader, all readers,
default runtime combinations, the preserve_order regression, the restored
occupancy test and scoped authorization example. The [agy fixture](real-acp.md)
also verifies the same native conversation through live ACP and SQLite.
Run `python3 scripts/compaction.py` for [real compaction](compaction.md).
The [release checklist](release-review.md) links the remaining comparisons.

## Transcript gates

Run `cargo test --locked --no-default-features --features transcript-codex,transcript-claude,transcript-agy`
and repeat for each feature alone. For an explicitly authorized synthetic file run
`cargo run --locked --all-features --example observe -- codex /absolute/path`
or substitute claude or agy. See [runtime tests](real-transcripts.md),
[differential fixtures](senate-migration.md), [benchmarks](transcript-benchmarks.md)
and [dependency checks](transcript-sizes.md).

For integrated measurements and the full publication sequence see
[release review](release-review.md), [resource ablation](rc-perf.md) and
[registry compatibility](rc-compatibility.md).

## Content feature (0.3.x)

Run `bash scripts/check-features.sh`, then `cargo test --locked --all-features`
and the packaged consumer. The content-specific checks use only synthetic
files and an in-process SQLite writer. See [paging](content.md) and
[raw benchmark reproduction](content-bench/README.md). Use a Git checkout
for the separate benchmark workspace. The published library has no build
dependency on it.

For the 0.3 series use the [synthetic acceptance gates](acceptance-030.md).
The [registry comparison](compat-030.md) requires cached 0.2.0 and 0.3.0
archives. Run `bash scripts/check-agy-cursors.sh` to exchange default JSON
and positional cursors with 0.3.0. This offline probe requires cached
bincode 1.3.3 only in its disposable consumer. To test the unpacked archive
instead of the checkout pass `target/package/agentamer-0.6.1` as its argument.
Use only synthetic bytes. See [agy reconciliation](agy-reconciliation.md)
for the mutation controls. Installed-agent probes remain separate.
