#!/usr/bin/env bash
# Run with a populated Cargo cache. All dependencies come from the archive
# or the local registry cache. No parent workspace participates.
set -euo pipefail
cd "$(dirname "$0")/.."
root=$(pwd -P)
tmp=$(mktemp -d "${TMPDIR:-/tmp}/agentamer-consumer.XXXXXXXX")
trap 'rm -rf "$tmp"' EXIT
tmp=$(cd "$tmp" && pwd -P)
case "$tmp/" in "$root/"*) echo "Choose a TMPDIR outside the checkout" >&2; exit 1;; esac
export CARGO_NET_OFFLINE=true
unset CARGO_TARGET_DIR

ver=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -n 1)
cargo package --locked --no-verify --target-dir "$tmp/pkg"
(cd "$tmp" && tar -xzf "pkg/package/agentamer-$ver.crate")
lib="$tmp/agentamer-$ver"
mkdir -p "$tmp/consumer/src" "$tmp/consumer/tests"
cd "$tmp/consumer"
cp "$lib/Cargo.lock" .
cp "$lib/tests/standalone.rs" tests/
cp "$lib/tests/acp_scripted.rs" tests/
mkdir -p examples
cp "$lib/examples/acp_session.rs" examples/
cp "$lib/examples/pty_session.rs" src/main.rs
cat >Cargo.toml <<TOML
[workspace]

[package]
name = "consumer"
version = "0.0.0"
edition = "2024"

[features]
default = ["runtime"]
process = ["agentamer/process"]
acp = ["agentamer/acp", "dep:tokio"]
acp-test-support = ["acp", "agentamer/acp-test-support", "dep:anyhow"]
observe = ["agentamer/transcript-codex"]
runtime = ["process", "agentamer/runtime", "dep:anyhow", "dep:tokio"]

[dependencies]
agentamer = { path = "../agentamer-$ver", default-features = false }
anyhow = { version = "1", optional = true }
tokio = { version = "1", features = ["rt-multi-thread", "macros", "time"], optional = true }

[dev-dependencies]
tempfile = "3"
serde_json = "1"

[[example]]
name = "acp_session"
required-features = ["acp-test-support"]

[[bin]]
name = "consumer"
required-features = ["runtime"]

[profile.release]
lto = "thin"
codegen-units = 1
opt-level = "s"
strip = "symbols"
TOML
cat >src/lib.rs <<'RS'
// Verify that downstream crates can expose the library even with no features.
pub use agentamer;

#[cfg(all(test, windows, not(feature = "process")))]
#[test]
fn native_primitives_remain_available() {
    assert_ne!(agentamer::win::parent_id(), 0);
}

#[cfg(feature = "process")]
pub fn current() -> std::io::Result<agentamer::process::BoundProcess> {
    use agentamer::process::{BoundProcess, inspect};
    BoundProcess::capture(inspect(std::process::id())?.identity)
}

#[cfg(all(test, feature = "process"))]
#[test]
fn live_binding() -> std::io::Result<()> {
    assert!(current()?.live());
    Ok(())
}
RS
cat >>src/lib.rs <<'RS'
#[cfg(all(test,feature="observe"))]
#[test]
fn transcript_only() {
    use agentamer::transcript::*;
    let f = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(f.path(), concat!(r#"{"type":"session_meta","payload":{"id":"fixture"}}"#, "\n")).unwrap();
    let reader = Transcript::open(Source::codex(f.path()).expect_session("fixture")).unwrap();
    assert_eq!(reader.context_snapshot().unwrap().session_id.as_deref(), Some("fixture"));
}
RS
# Resolve the consumer root once, retaining the archive's dependency versions.
cargo tree --all-features --target all -e normal,build --prefix none >tree.txt
if grep -i '^senate' tree.txt; then
    echo "Unexpected Senate dependency" >&2
    exit 1
fi
# Only the consumer and the extracted crate may come from local paths.
cargo metadata --format-version 1 --locked --all-features >metadata.json
py_bin=python3
if ! "$py_bin" -c 'import sys' >/dev/null 2>&1; then
    py_bin=python
fi
AGENTAMER_VER="$ver" "$py_bin" - <<'PY'
import json, os
from pathlib import Path

ver = os.environ["AGENTAMER_VER"]
metadata = json.loads(Path("metadata.json").read_text(encoding="utf-8"))
root = Path.cwd().resolve()
allowed = {(root / "Cargo.toml").resolve(), (root.parent / f"agentamer-{ver}" / "Cargo.toml").resolve()}
for package in metadata["packages"]:
    if package["name"].lower().startswith("senate") or (
        package["source"] is None and Path(package["manifest_path"]).resolve() not in allowed
    ):
        raise SystemExit(f"Unexpected workspace dependency {package['name']}")
PY
cargo test --locked --no-default-features
cargo test --locked --no-default-features --features observe
cargo test --locked --no-default-features --features process
cargo check --locked --no-default-features --features acp
cargo test --locked --no-default-features --features acp-test-support --test acp_scripted
cargo run --locked --no-default-features --features acp-test-support --example acp_session
cargo test --locked --test standalone
cargo build --locked --release --bin consumer
bin=target/release/consumer
if [[ -f "$bin.exe" ]]; then bin="$bin.exe"; fi
printf 'Stripped PTY consumer size in bytes: '
wc -c <"$bin"
DYLD_FALLBACK_LIBRARY_PATH="$(rustc --print sysroot)/lib" "$bin"
