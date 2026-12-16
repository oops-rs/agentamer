#!/usr/bin/env python3
"""Offline consumer ablation. Run cargo fetch --locked first."""
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
READERS = ["transcript-codex", "transcript-claude", "transcript-agy"]
GROUPS = {
    "default": [],
    "process": ["process"],
    "pty": ["pty"],
    **{reader: [reader] for reader in READERS},
    "readers": READERS,
    "full": ["runtime", *READERS],
}


def output(*args):
    return subprocess.check_output(args, text=True)


def dependencies(edges):
    tree = output("cargo", "tree", "--locked", "--prefix", "none", "-e", edges)
    return {tuple(row.split()[:2]) for row in tree.splitlines()
            if row.split()[0] not in {"agentamer", "probe"}}


def text_size(binary):
    if platform.system() == "Darwin":
        sizes = output("size", "-m", binary)
        return int(re.search(r"Section __text:\s+(\d+)", sizes)[1])
    sizes = output("size", "-A", binary)
    return int(re.search(r"\.text\s+(\d+)", sizes)[1])


def build():
    start = time.perf_counter()
    subprocess.run(["cargo", "build", "--locked", "--release", "--quiet"], check=True)
    return round(time.perf_counter() - start, 3)


def transcript_probe(features):
    code = ["use agentamer::transcript::{Source, Transcript};"]
    for name in READERS:
        if name in features:
            method = name.split("-")[1].replace("agy", "agy_database")
            code.append(f"""
                let source = Source::{method}(black_box("fixture"));
                drop(black_box(Transcript::open(source)
                    .and_then(|reader| reader.context_snapshot())));
            """)
    return "\n".join(code)


def measure(group, features):
    default = group == "default"
    Path("Cargo.toml").write_text(f"""
[workspace]
[package]
name = "probe"
version = "0.0.0"
edition = "2024"
[dependencies.agentamer]
path = {json.dumps(str(ROOT))}
default-features = {json.dumps(default)}
features = {json.dumps(features)}

[profile.release]
lto = "thin"
codegen-units = 1
opt-level = "s"
strip = "symbols"
""")
    Path("src").mkdir()
    main = Path("src/main.rs")
    code = ["use std::hint::black_box;", "fn main() {"]
    if default or set(features) & {"runtime", "process", "pty"}:
        code.append("drop(black_box(agentamer::process::inspect(std::process::id())));")
    if default or set(features) & {"runtime", "pty"}:
        code.append('drop(black_box(agentamer::pty::Launch::new("probe")));')
    if set(features) & set(READERS):
        code.append(transcript_probe(features))
    main.write_text("\n".join([*code, "}"]))
    shutil.copyfile(ROOT / "Cargo.lock", "Cargo.lock")
    output("cargo", "tree")
    normal = dependencies("normal")
    total = dependencies("normal,build")
    if os.environ.get("SHOW_TREE"):
        print(output("cargo", "tree", "--locked", "-e", "normal,build,features"))
    if sum(n == "libsqlite3-sys" for n, _ in total) != int("transcript-agy" in features):
        raise RuntimeError("unexpected SQLite graph")
    if not default and "runtime" not in features and group != "pty":
        assert not {"tokio", "pty-process", "vt100"} & {n for n, _ in total}
    clean = build()
    binary = Path("target/release/probe")
    size, text = binary.stat().st_size, text_size(binary)
    warm = build()
    with main.open("a") as f:
        f.write("\n// force a consumer rebuild\n")
    rebuild = build()
    main.write_text("fn main() { std::hint::black_box(std::process::id()); }")
    build()
    print(group, len(normal), len(total - normal), clean, warm, rebuild, size, text,
          binary.stat().st_size, text_size(binary), flush=True)


    if group == "transcript-agy":
        # Link an embedding app with its own bundled SQLite after all timings.
        with Path("Cargo.toml").open("a") as f:
            f.write('\n[dependencies.rusqlite]\nversion = "0.39"\nfeatures = ["bundled"]\n')
        main.write_text("""
use agentamer::transcript::{Source, Transcript};
fn main() {
    assert!(rusqlite::version_number() > 0);
    assert!(Transcript::open(Source::agy_database("missing.db"))
        .and_then(|t| t.context_snapshot()).is_err());
    assert!(!std::path::Path::new("missing.db").exists());
}
""")
        print(output("cargo", "tree", "-i", "libsqlite3-sys"))
        subprocess.run(["cargo", "run", "--locked", "--release", "--quiet"], check=True)


os.environ["CARGO_NET_OFFLINE"] = "true"
for key in ["CARGO_TARGET_DIR", "RUSTC_WRAPPER", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"]:
    os.environ.pop(key, None)
print(output("rustc", "-Vv"))
print("group normal extra_build clean_s warm_s rebuild_s binary_B text_B control_B control_text_B", flush=True)
for name in sys.argv[1:] or GROUPS:
    with tempfile.TemporaryDirectory() as directory:
        os.chdir(directory)
        try:
            measure(name, GROUPS[name])
        finally:
            os.chdir(ROOT)
