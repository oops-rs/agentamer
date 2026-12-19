"""macOS, Python 3.11+, cached cargo dependencies, both commits present locally."""
import csv
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile

P = pathlib.Path
HERE = P(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from run import fixture, run

MATCHED = os.getenv("COMPARE_H5") == "1"
BASE = ("8680de7943d2aa7037136ada4338e03251edffd2" if MATCHED
        else "e31246f439daee28eb882a1a04797d6ab6e593ec")


def build(tmp, name, revision):
    root = tmp / name
    root.mkdir()
    run("git", "archive", revision, "-o", tmp / "source.tar")
    run("tar", "-xf", tmp / "source.tar", "-C", root)
    app = root / "probe"
    (app / "src").mkdir(parents=True)
    bench = (HERE / "bench.rs").read_text()
    if "fn allow_inline" in (root / "src/portable/plan.rs").read_text():
        bench = bench.replace("impl Policy for AllowFixture {",
                              "impl Policy for AllowFixture { fn allow_inline(&self, _:Target)->bool{true}")
    (app / "src/main.rs").write_text(bench)
    shutil.copy(root / "Cargo.lock", app)
    (app / "Cargo.toml").write_text(f'''[workspace]
[package]
name="probe-{name}"
version="0.0.0"
edition="2024"
[features]
new=[]
[dependencies]
agentamer={{path="..",default-features=false,features=["portable-transcript","transcript-codex"]}}
libc="0.2"
''')
    flags = [] if name == "baseline" and not MATCHED else ["--features", "new"]
    run("cargo", "build", "--offline", "--release", *flags, cwd=app)
    return tmp / "target/release" / ("probe-" + name)


def main(out, revision):
    with tempfile.TemporaryDirectory() as d, open(out, "w") as f:
        tmp = P(d)
        os.environ.update(HOME=d, CARGO_NET_OFFLINE="true", RUSTC_WRAPPER="",
                          CARGO_TARGET_DIR=str(tmp / "target"))
        base = build(tmp, "baseline", BASE)
        new = build(tmp, "candidate", revision)
        writer = csv.writer(f, lineterminator="\n")
        writer.writerow(("round,turns,case,mode,iteration,channel,plan_ns,cpu_us,calls,allocated,"
                         "retained,index_process_live,peak_rss,logical,wire,selected,omitted,hash,"
                         "update_ns,update_cpu_us,update_calls,update_allocated").split(","))
        for n in [10, 1000, 10000, 100000, 250000]:
            path = tmp / "fixture"
            fixture(path, n+5)
            for case in (["empty", "sparse", "populated", "revision", "reset"]
                         if n <= 100000 else ["empty"]):
                print(n, case, flush=True)
                expected = {}
                counts = {}
                modes = ["base", "lazy"]
                if not MATCHED and n == 100000 and case in ("empty", "populated"):
                    modes += ["stream", "eager"]
                for k in range(4):
                    for mode in (modes if k%2==0 else modes[::-1]):
                        cmd = [base if mode=="base" else new, path, str(n), case, "lazy" if MATCHED else mode]
                        lines = subprocess.check_output(cmd, text=True).splitlines()
                        assert len(lines)==12
                        for line in lines:
                            row = line.split(",")
                            row[2] = mode
                            key = tuple(row[3:5])
                            digest = row[12:15]+[row[16]]
                            assert expected.setdefault(key, digest)==digest, (key, digest)
                            if row[15]!="-1":
                                assert counts.setdefault(key, row[15])==row[15]
                            writer.writerow([k,*row])
                        f.flush()


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
