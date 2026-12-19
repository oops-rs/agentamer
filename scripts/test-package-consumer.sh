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
cp "$lib/tests/"{portable.rs,standalone.rs,agy_command.rs,agy_reconcile.rs,codex_scope.rs,claude_branch.rs} tests/
cp "$lib/tests/"{rc_agy.rs,rc_jsonl.rs,rc_evidence.rs,content_jsonl.rs,content_agy.rs,content_resume.rs,agy_follow.rs,acp_host.rs,acp_lifecycle.rs,acp_observer.rs,acp_scripted.rs,codex_transcript.rs,claude_transcript.rs,agy_transcript.rs,agy_schema.sql} tests/
mkdir -p examples
cp "$lib/examples/"{acp_session.rs,content_pages.rs} examples/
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
portable-transcript = ["transcript-content", "agentamer/portable-transcript"]
transcript-content = ["agentamer/transcript-content"]
transcript-codex = ["agentamer/transcript-codex"]
transcript-claude = ["agentamer/transcript-claude"]
transcript-agy = ["agentamer/transcript-agy", "dep:rusqlite"]
readers = ["transcript-codex", "transcript-claude", "transcript-agy"]
runtime = ["process", "agentamer/runtime", "dep:anyhow", "dep:tokio"]

[dependencies]
agentamer = { path = "../agentamer-$ver", default-features = false }
anyhow = { version = "1", optional = true }
tokio = { version = "1", features = ["rt-multi-thread", "macros", "time"], optional = true }

rusqlite = { version = "0.39", features = ["bundled"], optional = true }

[dev-dependencies]
tokio = { version = "1", features = ["test-util"] }
tempfile = "3"
serde_json = "1"

[[example]]
name = "acp_session"
required-features = ["acp-test-support"]

[[example]]
name = "content_pages"
required-features = ["transcript-content", "readers"]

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
import json, os, re, subprocess
from pathlib import Path

ver = os.environ["AGENTAMER_VER"]
metadata = json.loads(Path("metadata.json").read_text(encoding="utf-8"))
root = Path.cwd().resolve()
archive = root.parent / f"agentamer-{ver}"
for rel in ["README.md", "LICENSE", "CHANGELOG.md", "docs/acp.md", "docs/transcripts.md",
            "src/acp.rs", "src/transcript.rs", "examples/observe.rs", "examples/acp_session.rs"]:
    if not (archive / rel).is_file():
        raise SystemExit(f"Missing from package: {rel}")
for file in archive.rglob("*"):
    if file.name.endswith(".csv.gz"):
        raise SystemExit("Unexpected benchmark measurements in crate")
    if file.is_file() and (file.suffix in {".db", ".jsonl", ".sqlite", ".pem", ".key"} or
                           file.name.endswith(("-wal", "-shm")) or file.name == ".env"):
        raise SystemExit("Unexpected runtime artifact")
for page in [archive / "README.md", *(archive / "docs").glob("*.md")]:
    for link in re.findall(r"\]\(([^)#]+)", page.read_text(encoding="utf-8")):
        if "://" not in link and not (page.parent / link).is_file():
            raise SystemExit(f"Missing package link from {page.name}: {link}")
# Check active normal edges, unaffected by the consumer's test dependencies.
for feature in ["runtime", "acp", "transcript-codex", "transcript-claude", "transcript-agy", "acp,readers"]:
    tree = subprocess.check_output([
        "cargo", "tree", "--locked", "--no-default-features", "--features", feature,
        "-e", "normal", "--prefix", "none", "--format", "{p} {f}"
    ], text=True).splitlines()
    names = {line.split()[0] for line in tree}
    flags = next(line.split()[-1].split(",") for line in tree if line.startswith("agentamer "))
    forbidden = {"test-support", "acp-test-support"}
    if feature == "runtime":
        forbidden.update(["acp", "transcript-agy", "transcript-codex", "transcript-claude"])
    if forbidden.intersection(flags):
        raise SystemExit(f"Unexpected Agentamer features under {feature}")
    if feature != "runtime" and {"pty-process", "vt100"}.intersection(names):
        raise SystemExit(f"Unexpected PTY dependencies under {feature}")
    if feature.startswith("transcript-") and "tokio" in names:
        raise SystemExit(f"Unexpected Tokio dependency under {feature}")
    if ("libsqlite3-sys" in names) != (feature in {"transcript-agy", "acp,readers"}):
        raise SystemExit(f"Unexpected SQLite selection under {feature}")
library, = (pkg for pkg in metadata["packages"] if pkg["name"] == "agentamer")
if library["features"].get("default") != ["runtime"]:
    raise SystemExit("Unexpected default features")
sqlite = [pkg["version"] for pkg in metadata["packages"] if pkg["name"] == "libsqlite3-sys"]
if len(sqlite) != 1:
    raise SystemExit("Expected one native SQLite linkage")
allowed = {(root / "Cargo.toml").resolve(), (root.parent / f"agentamer-{ver}" / "Cargo.toml").resolve()}
for package in metadata["packages"]:
    if package["name"].lower().startswith("senate") or (
        package["source"] is None and Path(package["manifest_path"]).resolve() not in allowed
    ):
        raise SystemExit(f"Unexpected workspace dependency {package['name']}")
PY
cargo test --locked --no-default-features
cargo test --locked --no-default-features --features transcript-codex --test codex_transcript
cargo test --locked --no-default-features --features transcript-claude --test claude_transcript
cargo test --locked --no-default-features --features transcript-agy --test agy_transcript
cargo test --locked --no-default-features --features portable-transcript --test portable
cargo test --locked --no-default-features --features portable-transcript,readers --test portable
for combination in readers acp,readers runtime,acp,readers; do
    cargo test --locked --no-default-features --features "$combination" --tests
done
cargo test --locked --no-default-features --features readers,transcript-content \
    --test agy_command --test agy_reconcile --test codex_scope --test claude_branch \
    --test content_jsonl --test content_agy --test content_resume --test agy_follow \
    --test rc_agy --test rc_jsonl --test rc_evidence
cargo run --locked --no-default-features --features readers,transcript-content --example content_pages
cargo test --locked --no-default-features --features process
cargo test --locked --no-default-features --features acp --test acp_lifecycle --test acp_host
cargo test --locked --no-default-features --features acp-test-support --test acp_scripted
cargo run --locked --no-default-features --features acp-test-support --example acp_session
cargo test --locked --test standalone
cargo build --locked --release --bin consumer
bin=target/release/consumer
if [[ -f "$bin.exe" ]]; then bin="$bin.exe"; fi
printf 'Stripped PTY consumer size in bytes: '
wc -c <"$bin"
DYLD_FALLBACK_LIBRARY_PATH="$(rustc --print sysroot)/lib" "$bin"
