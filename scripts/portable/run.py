"""Synthetic archive consumer, Python 3.11+, macOS, offline Cargo."""
import csv
import json
import os
import pathlib
import platform
import random
import shutil
import subprocess
import sys
import tempfile

P = pathlib.Path
HERE = P(__file__).resolve().parent
ROOT = HERE.parents[1]
BASE = "a825cb699f02096e1ec43d050cea346bd93d5b18"
assert platform.system() == "Darwin", "RSS units assume macOS"


def run(*args, cwd=ROOT):
    subprocess.run(args, check=True, cwd=cwd)


def build(tmp, variant):
    src = tmp / variant
    src.mkdir()
    if variant == "base":
        archive = tmp / "baseline.tar"
        run("git", "archive", BASE, "-o", archive)
        run("tar", "-xf", archive, "-C", src)
    else:
        run("cargo", "package", "--locked", "--no-verify",
            "--target-dir", tmp / "pkg")
        archive, = (tmp / "pkg/package").glob("agentamer-*.crate")
        run("tar", "-xzf", archive, "--strip-components=1", "-C", src)
    app = tmp / ("test-" + variant)
    (app / "src").mkdir(parents=True)
    shutil.copy(HERE / "bench.rs", app / "src/main.rs")
    shutil.copy(src / "Cargo.lock", app)
    (app / "Cargo.toml").write_text(f'''[workspace]
[package]
name="bench-{variant}"
version="0.0.0"
edition="2024"
[features]
candidate={ '["agentamer/portable-transcript"]' if variant != "base" else '[]' }
[dependencies]
agentamer={{path="{src}", default-features=false, features=["transcript-content","transcript-codex"]}}
libc="0.2"
''')
    flags = ["--features", "candidate"] if variant != "base" else []
    run("cargo", "build", "--offline", "--release", *flags, cwd=app)
    return tmp / "target/release" / ("bench-" + variant)


def fixture(path, n):
    rng = random.Random(526)
    texts = ['English with "quotes"', '中文測試，こんにちは', '👩‍💻 é\n\\ /cmd @ref',
             'fn f(x: &str) { println!("{x}"); }']
    with path.open("w") as f:
        for i in range(n):
            for role in ["user", "assistant"]:
                text = rng.choice(texts)
                if i == n // 2 and role == "assistant":
                    text = "界" * 30000
                row = dict(type="response_item", payload=dict(
                    type="message", role=role, content=text))
                print(json.dumps(row, ensure_ascii=False), file=f)


def oracle(raw, n, channel):
    # Independent JSON decoder. Check attribution, prompt isolation and wire size.
    assert len(raw) <= 16000
    value = json.loads(raw)
    if channel == "native":
        assert value["prompt"] == "本轮 👋"
        assert value["history"][0]["role"] == "user"
        rows = []
        for part in value["history"][1:]:
            row = json.loads(part["text"])
            assert part["role"] == row["speaker"].lower()
            rows.append(row)
    else:
        prefix, sep, current = value["prompt"].rpartition("\nEnd history. Current user message:\n")
        assert sep and current == "本轮 👋"
        rows = [json.loads(line) for line in prefix.split("\n")[1:]]
    ids = [r["item"]["id"] for r in rows]
    assert ids == sorted(set(ids))
    assert {1, 2*n-1, 2*n} <= set(ids)
    assert 2*(n//2+1) not in ids
    for row, i in zip(rows, ids):
        assert row["source"] == row["generation"] == row["item"]["revision"] == 1
        assert row["turn"] == (i+1)//2
        assert row["speaker"] == ("User" if i%2 else "Assistant")
    return len(rows)


def main(out):
    with tempfile.TemporaryDirectory() as d, open(out, "w") as file:
        tmp = P(d)
        os.environ.update(HOME=d, CARGO_NET_OFFLINE="true", RUSTC_WRAPPER="",
                          CARGO_TARGET_DIR=str(tmp / "target"))
        base, core = (build(tmp, name) for name in ("base", "core"))
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow("turns,mode,channel,process,iteration,wall_ns,cpu_us,allocs,alloc_bytes,rss_bytes,logical_read,encoded,estimated_tokens,selected,omitted,checksum".split(","))
        for n in (10, 1000, 10000, 100000):
            path = tmp / "synthetic.jsonl"
            fixture(path, n)
            checks = {}
            wires = {}
            for mode, channel in [("base","none"), ("full","native"), ("delta","native"),
                                  ("full","inline"), ("delta","inline")]:
                print(n, mode, channel, flush=True)
                for proc in range(5):
                    cmd = [base if mode == "base" else core, path, str(n), mode, "7", channel, tmp / "wire"]
                    for line in subprocess.check_output(cmd, text=True).splitlines():
                        row = line.split(",")
                        if mode != "base":
                            assert checks.setdefault(channel, row[-5:]) == row[-5:]
                        writer.writerow([n, mode, channel, proc, *row])
                    if mode != "base":
                        raw = (tmp / "wire").read_bytes()
                        assert wires.setdefault(channel, raw) == raw
                        assert oracle(raw, n, channel) == int(row[-3])
                    file.flush()


if __name__ == "__main__":
    main(sys.argv[1])
