"""Build a standalone consumer and measure only synthetic data in fresh directories."""
import argparse
import os
from pathlib import Path
import shutil
import tomllib
import subprocess
import sys
import tempfile

here = Path(__file__).resolve().parent
parser = argparse.ArgumentParser()
parser.add_argument("repo", type=Path)
parser.add_argument("mode", choices=["metadata", "enabled", "reference", "content"])
parser.add_argument("--format", choices=["codex", "claude", "agy"])
parser.add_argument("--tools", action="store_true")
parser.add_argument("--smoke", action="store_true")
parser.add_argument("--allocations", action="store_true")
args = parser.parse_args()
sizes = [(256, 4096), (4096, 4096), (25600, 4096), (100, 1048576)]
if args.tools:
    sizes = [(100, 1048576)]
with tempfile.TemporaryDirectory() as build:
    project = Path(build) / "scripts/content-bench"
    (Path(build) / "tests").mkdir()
    shutil.copytree(here / "src", project / "src")
    # Keep transitive resolutions pinned for both old and candidate path crates.
    # Reader features and target dependencies can change between snapshots.
    # Prefer the lock that belongs to the implementation under test.
    source_lock = args.repo / "scripts/content-bench/Cargo.lock"
    version = tomllib.loads((args.repo / "Cargo.toml").read_text())["package"]["version"]
    if source_lock.is_file():
        lock = source_lock.read_text()
    elif version == "0.2.0":
        # This release predates the standalone workload and uses the old graph.
        lock = subprocess.check_output(
            ["git", "show", "cde8cf0d9ef12020c13a7cd56d4d092d14d214ae:scripts/content-bench/Cargo.lock"],
            text=True, cwd=here)
    else:
        lock = (here / "Cargo.lock").read_text()
    entry, = (p for p in tomllib.loads(lock)["package"] if p["name"] == "agentamer")
    def header(v):
        return f'name = "agentamer"\nversion = "{v}"'
    (project / "Cargo.lock").write_text(lock.replace(header(entry["version"]), header(version), 1))
    shutil.copy(here.parents[1] / "tests/agy_schema.sql", Path(build) / "tests")
    manifest = (here / "Cargo.toml").read_text().replace("../..", args.repo.resolve().as_posix())
    if version == "0.2.0":
        # Cargo also checks features on inactive edges. This historical
        # control has no content API, even for an unused feature.
        if args.mode in ("content", "enabled"):
            parser.error("0.2.0 supports only the metadata and reference controls")
        manifest = manifest.replace('projection = ["agentamer/transcript-content"]', 'projection = []')
    (project / "Cargo.toml").write_text(manifest)
    target = here / "target"
    command = ["cargo", "build", "--locked", "--release", "--target-dir", target]
    if args.mode in ("content", "enabled"):
        command += ["--features", "projection,agentamer/transcript-content"]
    if args.allocations:
        command += ["--features", "allocations"]
    subprocess.run(command, cwd=project, check=True)
    binary = target / "release/content-bench"
    print("format,n,width,file_bytes,op,index,ns,count,bytes,rss" + (",calls,peak_live,live" if args.allocations else ""))
    for fmt in [args.format] if args.format else ["codex", "claude", "agy"]:
        for n, width in sizes[:1] if args.smoke else sizes:
            with tempfile.TemporaryDirectory() as root:
                def run(action):
                    return subprocess.check_output(
                        [binary, action, fmt, str(n), str(width), "tools" if args.tools else "messages"], cwd=root,
                        env=dict(os.environ, CONTENT_BENCH_TMP=str(Path(root).resolve())), text=True
                    )
                run("generate")
                size = sum(p.stat().st_size for p in Path(root).iterdir())
                mode = "metadata" if args.mode == "enabled" else args.mode
                for row in run(mode).splitlines():
                    print(fmt + ("-tools" if args.tools else ""), n, width, size, row, sep=",")
                sys.stdout.flush()
