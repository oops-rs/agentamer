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

cargo package --locked --no-verify --target-dir "$tmp/pkg"
tar -xzf "$tmp/pkg/package/agentamer-0.1.0.crate" -C "$tmp"
lib="$tmp/agentamer-0.1.0"
# Derive the former workspace prefix from the extraction record.
origin=$(sed -n 's|^Extracted from `oops-rs/\([a-z0-9_-]*\)` .*|\1|p' "$lib/CHANGELOG.md")
test -n "$origin"
mkdir -p "$tmp/consumer/src" "$tmp/consumer/tests"
cd "$tmp/consumer"
cp "$lib/Cargo.lock" .
cp "$lib/tests/standalone.rs" tests/
cp "$lib/examples/pty_session.rs" src/main.rs
cat >Cargo.toml <<'TOML'
[workspace]

[package]
name = "consumer"
version = "0.0.0"
edition = "2024"

[features]
default = ["runtime"]
process = ["agentamer/process"]
runtime = ["process", "agentamer/runtime", "dep:anyhow", "dep:tokio"]

[dependencies]
agentamer = { path = "../agentamer-0.1.0", default-features = false }
anyhow = { version = "1", optional = true }
tokio = { version = "1", features = ["rt-multi-thread", "macros", "time"], optional = true }

[dev-dependencies]
tempfile = "3"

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
# Resolve the consumer root once, retaining the archive's dependency versions.
cargo tree -e normal,build --prefix none >tree.txt
if grep -i "^$origin" tree.txt; then
    echo "Unexpected dependency on the original workspace" >&2
    exit 1
fi
cargo test --locked --no-default-features
cargo test --locked --no-default-features --features process
cargo test --locked --test standalone
cargo build --locked --release --bin consumer
bin=target/release/consumer
if [[ -f "$bin.exe" ]]; then bin="$bin.exe"; fi
printf 'Stripped PTY consumer size in bytes: '
wc -c <"$bin"
DYLD_FALLBACK_LIBRARY_PATH="$(rustc --print sysroot)/lib" "$bin"
