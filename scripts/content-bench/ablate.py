"""Compare local checkout variants on identical synthetic data, without a live agent."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

here = Path(__file__).resolve().parent
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--short", action="store_true", help="repeat just tiny and 4 KiB controls")
parser.add_argument("paths", nargs="+", type=Path)
args = parser.parse_args()
roots = [p.resolve(strict=True) for p in args.paths]
if not roots or len(set(p.name for p in roots)) != len(roots):
    raise SystemExit("Pass one or more checkout paths with distinct directory names")
# Each half is traversed in reverse in the second pass, giving ABBA per pair.
cases = [(2048, 32), (4096, 4096), (16, 1048576), (512, 0)]
if args.short:
    cases = cases[:2]
writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow("build pass mode format n width op index ns count bytes rss".split())
with tempfile.TemporaryDirectory() as tmp:
    tmp = Path(tmp)
    bins = {}
    for root in roots:
        project = tmp / root.name / "scripts/content-bench"
        shutil.copytree(here / "src", project / "src")
        (project.parent.parent / "tests").mkdir()
        shutil.copy(here.parents[1] / "tests/agy_schema.sql", project.parent.parent / "tests")
        shutil.copy(root / "scripts/content-bench/Cargo.lock", project)
        manifest = (here / "Cargo.toml").read_text().replace("../..", root.as_posix())
        (project / "Cargo.toml").write_text(manifest)
        for mode in ["metadata", "content"]:
            cmd = ["cargo", "build", "--release", "--locked", "--offline", "--target-dir", str(tmp / "target")]
            if mode == "content":
                cmd += ["--features", "projection,agentamer/transcript-content"]
            subprocess.run(cmd, check=True, cwd=project)
            exe = tmp / f"{root.name}-{mode}"
            shutil.copy(tmp / "target/release/content-bench", exe)
            bins[root.name, mode] = exe
            print(exe.name, exe.stat().st_size, file=sys.stderr)

    for fmt in ["codex", "claude", "agy"]:
        for n, width in cases:
            for mode in ["metadata", "content"]:
                control = None
                expected = None
                for iteration, order in enumerate([roots, roots[::-1]]):
                    for root in order:
                        with tempfile.TemporaryDirectory() as cwd:
                            def run(action):
                                return subprocess.check_output(
                                    [bins[root.name, mode], action, fmt, str(n), str(width), "messages"],
                                    cwd=cwd, text=True, env=dict(os.environ, CONTENT_BENCH_TMP=str(Path(cwd).resolve())))
                            run("generate")
                            data = Path(cwd) / ("demo.db" if fmt == "agy" else "demo.jsonl")
                            digest = hashlib.sha256(data.read_bytes()).digest()
                            if control is None:
                                control = digest
                            if control != digest:
                                raise ValueError("fixture mismatch")
                            rows = list(csv.reader(run(mode).splitlines()))
                            summary = [(r[0], r[1], r[3], r[4]) for r in rows]
                            if expected is None:
                                expected = summary
                            if expected != summary:
                                raise ValueError("operation counts or byte positions changed")
                            writer.writerows([root.name, iteration, mode, fmt, n, width, *row] for row in rows)
                sys.stdout.flush()
