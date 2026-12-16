"""Compare the same small release consumers across local source trees."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

roots = [Path(arg).resolve(strict=True) for arg in sys.argv[1:]]
if not roots:
    sys.exit("Pass one or more source directories")


def cargo(*args):
    return subprocess.check_output(["cargo", "--offline", *args], text=True)


def measure(root, mode):
    features = [] if mode in ("default", "none") else [mode]
    Path("Cargo.toml").write_text(f"""
[workspace]
[package]
name = "host-cost"
version = "0.0.0"
edition = "2024"
[dependencies.agentamer]
path = {json.dumps(str(root))}
default-features = {json.dumps(mode == "default")}
features = {json.dumps(features)}
[profile.release]
lto = "thin"
codegen-units = 1
opt-level = "s"
strip = "symbols"
""")
    shutil.copy(root / "Cargo.lock", "Cargo.lock")
    # Keep the invocation constant across builds. The probe only links.
    calls = {
        "none": "black_box(std::process::id());",
        "default": "drop(black_box(agentamer::process::inspect(std::process::id())));",
        "acp": 'drop(black_box(agentamer::acp::Config::new("fixture".into())));',
        "transcript-agy": 'use agentamer::transcript::*; drop(black_box(Transcript::open(Source::agy_database(black_box("not-opened"))).and_then(|r|r.context_snapshot())));',
        "transcript-codex": 'use agentamer::transcript::*; drop(black_box(Transcript::open(Source::codex(black_box("not-opened"))).and_then(|r|r.context_snapshot())));',
    }
    Path("src/main.rs").write_text("use std::hint::black_box;fn main(){" + calls[mode] + "}")
    trees = []
    for selection in ("normal", "normal,build"):
        rows = cargo("tree", "-p", "agentamer", "-e", selection, "--prefix", "none",
                     "--format", "{p}|{f}").splitlines()[1:]
        trees.append({row.removesuffix(" (*)") for row in rows})
    cargo("build", "--release", "--locked", "--quiet")
    size = Path("target/release/host-cost").stat().st_size
    print(root.name, mode, len(trees[0]), len(trees[1] - trees[0]), size, flush=True)
    return trees


with tempfile.TemporaryDirectory() as tmp:
    os.chdir(tmp)
    os.environ["CARGO_TARGET_DIR"] = str(Path(tmp) / "target")
    Path("src").mkdir()
    print("variant mode normal build_only binary_bytes")
    for mode in ("none", "default", "acp", "transcript-codex", "transcript-agy"):
        baseline = measure(roots[0], mode)
        for root in roots[1:]:
            observed = measure(root, mode)
            if mode != "transcript-agy" and root.name not in ("sha", "both") and observed != baseline:
                raise SystemExit(f"unexpected dependency change {root.name} {mode}")
