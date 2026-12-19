"""Measure planner stages only in a fresh archive of the H4 baseline."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from run import fixture, run

BASE = "e31246f439daee28eb882a1a04797d6ab6e593ec"


def instrument(path):
    source = path.read_text()
    # Keep std::time and profiling output entirely outside the shipped SDK.
    for before, addition in [
        ("let mut candidates = Vec::new();", "let profile=std::time::Instant::now();"),
        ("let priority = [latest", """let scan=profile.elapsed().as_nanos();
        let candidate_bytes=candidates.capacity()*std::mem::size_of_val(&candidates[0]);"""),
        ("let omitted = candidates", "let prepare=profile.elapsed().as_nanos();"),
        ("let (bytes, tokens) = fits(&best", """let end=profile.elapsed().as_nanos();
        eprintln!("{scan},{},{},{candidate_bytes},{}",prepare-scan,end-prepare,
            omitted.capacity()*std::mem::size_of::<Omission>());"""),
    ]:
        assert source.count(before) == 1
        source = source.replace(before, addition + before)
    path.write_text(source.replace("let omitted = candidates", "let omitted:Vec<_> = candidates"))


def main():
    with tempfile.TemporaryDirectory() as d:
        tmp = Path(d)
        os.environ.update(HOME=d, CARGO_NET_OFFLINE="true", RUSTC_WRAPPER="",
                          CARGO_TARGET_DIR=str(tmp / "target"))
        run("git", "archive", BASE, "-o", tmp / "base.tar")
        run("tar", "-xf", tmp / "base.tar", "-C", tmp)
        instrument(tmp / "src/portable/plan.rs")
        app = tmp / "app"
        (app / "src").mkdir(parents=True)
        shutil.copy(tmp / "scripts/portable/bench.rs", app / "src/main.rs")
        shutil.copy(tmp / "Cargo.lock", app)
        (app / "Cargo.toml").write_text('''[workspace]
[package]
name="h41"
version="0.0.0"
edition="2024"
[features]
candidate=[]
[dependencies]
agentamer={path="..",default-features=false,features=["portable-transcript","transcript-codex"]}
libc="0.2"
''')
        fixture(tmp / "fixture", 100000)
        run("cargo", "build", "--release", "--offline", "--features", "candidate", cwd=app)
        result = subprocess.run([tmp / "target/release/h41", tmp / "fixture",
                                 "100000", "delta", "8", "native", tmp / "wire"],
                                capture_output=True, text=True, check=True)
        print("scan_ns,render_ns,omissions_ns,candidate_capacity_bytes,omission_capacity_bytes")
        print(result.stderr, end="")


if __name__ == "__main__":
    main()
