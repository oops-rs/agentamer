"""Offline consumer compatibility and size control. Use a trusted source checkout."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
READERS = ["transcript-codex", "transcript-claude", "transcript-agy"]
TARGETS = ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"]


def run(*args):
    return subprocess.check_output(args, text=True)


def archive(parent, revision):
    path = parent / revision
    path.mkdir()
    subprocess.run(["tar", "-xf", "-", "-C", path],
                   input=subprocess.check_output(["git", "-C", ROOT, "archive", revision]), check=True)
    return path


def measure(name, source, features):
    # No consumer dependencies while measuring isolated library edges.
    selected = (f'path = {json.dumps(str(source))}' if source else 'version = "=0.1.1"')
    Path("Cargo.toml").write_text(f"""
[workspace]
[package]
name = "probe"
version = "0.0.0"
edition = "2024"
[dependencies.agentamer]
{selected}
default-features = {json.dumps(not features)}
features = {json.dumps(features)}
[profile.release]
lto = "thin"
codegen-units = 1
opt-level = "s"
strip = "symbols"
""")
    shutil.copy(ROOT / "Cargo.lock", "Cargo.lock")
    source_code = ["use std::hint::black_box;", "fn main() {"]
    if not features or "runtime" in features:
        source_code.append("drop(black_box(agentamer::process::inspect(std::process::id())));")
    if "acp" in features:
        source_code.append("""
            let config = agentamer::acp::Config::new(std::env::current_dir().unwrap());
            drop(black_box(agentamer::acp::spawn(black_box(&[]), config)));
        """)
    if set(features).intersection(READERS):
        source_code.append("use agentamer::transcript::*;")
        for reader in ("codex", "claude", "agy_database"):
            source_code.append(f"""
                let source = Source::{reader}(black_box("fixture"));
                drop(black_box(Transcript::open(source).and_then(|r|r.context_snapshot())));
            """)
    Path("src").mkdir()
    Path("src/main.rs").write_text("\n".join([*source_code, "}"]))
    run("cargo", "tree")
    graphs = []
    for target in TARGETS:
        graph = run("cargo", "tree", "--locked", "--target", target, "-p", "agentamer",
                    "-e", "normal", "--format", "{p} {f}", "--prefix", "none")
        graphs.append({line.removesuffix(" (*)") for line in graph.splitlines()[1:]})
    run("cargo", "build", "--release", "--locked", "-q")
    counts = [len({tuple(row.split()[:2]) for row in graph}) for graph in graphs]
    binary = Path(os.environ["CARGO_TARGET_DIR"], "release/probe")
    print(name, *counts, binary.stat().st_size, flush=True)
    if not features:
        # Exercise identical 0.1.1 calls with real defaults as an independent application.
        with Path("Cargo.toml").open("a") as f:
            f.write("""
[dev-dependencies]
tokio = {version="1",features=["rt-multi-thread","macros","time"]}
tempfile = "3"
serde_json = "1"
[features]
default = ["runtime"]
runtime = []
""")
        Path("tests").mkdir()
        Path("examples").mkdir()
        shutil.copy(ROOT / "tests/standalone.rs", "tests")
        shutil.copy(ROOT / "scripts/compat-rc.rs", "tests")
        shutil.copy(ROOT / "examples/harness_config.rs", "examples")
        subprocess.run(["cargo", "test", "--tests", "-q"], check=True)
        subprocess.run(["cargo", "run", "--locked", "--example", "harness_config", "-q"], check=True)
    return graphs


os.environ["CARGO_NET_OFFLINE"] = "true"
for key in ["CARGO_TARGET_DIR", "RUSTC_WRAPPER", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"]:
    os.environ.pop(key, None)
print(run("rustc", "-Vv"))
for feature in READERS:
    counts = []
    for target in TARGETS:
        tree = run("cargo", "tree", "--locked", "--manifest-path", ROOT / "Cargo.toml",
                   "--target", target, "--no-default-features", "--features", feature,
                   "-e", "normal", "--prefix", "none")
        counts.append(len({tuple(row.split()[:2]) for row in tree.splitlines()[1:]}))
    print(feature, *counts)

with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    acp = archive(root, "9053c609a1d240262063d55825610d13405d63f4")
    transcripts = archive(root, "11033e6932a7f75075d93147855b3de94242ea90")
    # One target directory shares dependency compilation. This measures size, not build speed.
    os.environ["CARGO_TARGET_DIR"] = str(root / "target")
    graphs = {}
    for label, path, features in [
        ("published", None, []), ("original-acp", acp, ["acp"]),
        ("original-readers", transcripts, READERS), ("default", ROOT, []),
        ("acp", ROOT, ["acp"]), ("readers", ROOT, READERS),
        ("combined", ROOT, ["acp", *READERS]), ("full", ROOT, ["runtime", "acp", *READERS]),
    ]:
        folder = root / label
        folder.mkdir()
        os.chdir(folder)
        try:
            graphs[label] = measure(label, path, features)
        finally:
            os.chdir(ROOT)
    for baseline, candidate in [("published","default"), ("original-acp","acp"),
                                ("original-readers","readers")]:
        same = graphs[baseline] == graphs[candidate]
        print("same package and feature sets", baseline, candidate, same)
        if not same and baseline == "published":
            raise SystemExit("default dependency graph changed")
