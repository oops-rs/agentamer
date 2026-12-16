#!/usr/bin/env python3
"""Build isolated ACP release probes. See docs/acp-sizes.md."""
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
BASE = "ce658020a881c97e58dd6efa8c305fa1e98a63d0"
TARGETS = ["aarch64-apple-darwin", "x86_64-unknown-linux-gnu", "x86_64-pc-windows-msvc"]
DISABLED = ["none", "process", "default"]
GROUPS = ["senate", *["base-" + x for x in DISABLED], *DISABLED,
          "acp", "custom", "metadata", "runtime-acp"]


def run(*args):
    return subprocess.check_output(args, text=True)


def graph(package, target):
    common = ["cargo", "tree", "--locked", "-p", package, "--target", target]
    def deps(edges, *flags):
        tree = run(*common, "-e", edges, "--prefix", "none", *flags)
        return {tuple(row.split()[:2]) for row in tree.splitlines()[1:]}
    direct = deps("normal", "--depth", "1")
    normal = deps("normal")
    total = deps("normal,build")
    tree = run(*common, "-e", "normal,build", "--format", "{p} {f}")
    if os.environ.get("SHOW_TREE"):
        print(target, tree)
    return (len(direct), len(normal - direct), len(total - normal)), tree.splitlines()[1:]


def build():
    start = time.perf_counter()
    subprocess.run(["cargo", "build", "--locked", "--release", "--quiet"], check=True)
    return round(time.perf_counter() - start, 3)


def text_size(binary):
    if platform.system() == "Darwin":
        sizes = run("size", "-m", binary)
        return int(re.search(r"Section __text:\s+(\d+)", sizes)[1])
    sizes = run("size", "-A", binary)
    return int(re.search(r"\.text\s+(\d+)", sizes)[1])


def probe(mode):
    if mode == "none":
        return "use agentamer as _; fn main() { std::hint::black_box(std::process::id()); }"
    if mode in ("process", "default"):
        return "fn main() { drop(std::hint::black_box(agentamer::process::inspect(std::process::id()))); }"
    namespace = "senate_acp" if mode == "senate" else "agentamer::acp"
    policy = "Policy::new(PermissionMode::Ask)"
    if mode == "custom":
        policy += ".with_decider(|_: &PermissionRequest| Verdict::Ask)"
    config = """
    let config = Config {
        cwd, mcp_servers: vec![], policy, resume: None,
        client_name: "probe".into(), client_version: "0".into(),
    };
    """ if mode == "senate" else """
    let mut config = Config::new(cwd);
    config.policy = policy;
    """
    observe = "let _ = black_box(event.metadata());" if mode == "metadata" else ""
    return f"""
use {namespace}::*;
use std::hint::black_box;
fn main() {{
    let cwd = std::env::current_dir().unwrap();
    let policy = {policy};
    {config}
    if let Ok(mut session) = spawn(black_box(&[]), config) {{
        if let Ok(event) = session.events.try_recv() {{
            {observe}
            drop(black_box(event));
        }}
        drop(black_box(session));
    }}
}}
"""


def measure(group, base, graphs):
    mode = group.removeprefix("base-")
    path = base if mode != group else ROOT
    package = "agentamer"
    features = []
    lock = path / "Cargo.lock"
    if mode == "senate":
        package = "senate-acp"
        senate = Path(os.environ["SENATE"]).resolve()
        print("Senate", run("git", "-C", senate, "rev-parse", "HEAD").strip())
        path = senate / "crates/senate-acp"
        lock = senate / "Cargo.lock"
    elif mode == "process":
        features = ["process"]
    elif mode not in DISABLED:
        features = ["acp"] + (["runtime"] if mode == "runtime-acp" else [])
    Path("Cargo.toml").write_text(f"""
[workspace]
[package]
name = "probe"
version = "0.0.0"
edition = "2024"
[dependencies.{package}]
path = {json.dumps(str(path))}
default-features = {json.dumps(mode == 'default')}
features = {json.dumps(features)}
[profile.release]
lto = "thin"
codegen-units = 1
opt-level = "s"
strip = "symbols"
""")
    Path("src").mkdir()
    main = Path("src/main.rs")
    main.write_text(probe(mode))
    shutil.copyfile(lock, "Cargo.lock")
    run("cargo", "tree")
    counts = []
    for target in TARGETS:
        count, tree = graph(package, target)
        counts.append("/".join(map(str, count)))
        if mode in DISABLED:
            if (mode, target) in graphs and graphs[mode, target] != tree:
                raise RuntimeError(f"{mode} graph changed on {target}")
            graphs[mode, target] = tree
    if os.environ.get("GRAPH_ONLY"):
        print(group, *counts, flush=True)
        return
    cold = build()
    binary = Path("target/release/probe")
    size, text = binary.stat().st_size, text_size(binary)
    warm = build()
    with main.open("a") as f:
        f.write("\n// force a consumer rebuild\n")
    rebuild = build()
    print(group, *counts, cold, warm, rebuild, size, text, flush=True)


os.environ["CARGO_NET_OFFLINE"] = "true"
for key in ["CARGO_TARGET_DIR", "RUSTC_WRAPPER", "RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS"]:
    os.environ.pop(key, None)
print(run("rustc", "-Vv"))
print("group mac linux windows cold_s warm_s rebuild_s binary_B text_B", flush=True)
graphs = {}
with tempfile.TemporaryDirectory() as base:
    archive = subprocess.check_output(["git", "-C", ROOT, "archive", BASE])
    subprocess.run(["tar", "-xf", "-", "-C", base], input=archive, check=True)
    for name in sys.argv[1:] or GROUPS:
        if name not in GROUPS:
            raise ValueError(name)
        with tempfile.TemporaryDirectory() as directory:
            os.chdir(directory)
            try:
                measure(name, Path(base), graphs)
            finally:
                os.chdir(ROOT)
