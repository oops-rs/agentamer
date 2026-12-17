"""Run on macOS with Python 3, Cargo and clang. All input is synthetic."""
import argparse
import json
import math
import os
from pathlib import Path
import platform
import sqlite3
import statistics
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
TARGET = HERE / "target"
LIB = TARGET / "count.dylib"
BIN = TARGET / "release/plan-c-bench"
TEXT = "x" * 3900
INSERT = """INSERT INTO steps(idx, step_type, status, metadata, step_payload, step_format)
            VALUES (?,15,3,X'',?,0)"""


def planner(text):
    def length(n):
        assert 128 <= n < 16384
        return bytes([128 | (n & 127), n >> 7])
    body = b"\x0a" + length(len(text)) + text.encode()
    return b"\x08\x0f\x20\x03\xa2\x01" + length(len(body)) + body


def database(path, n, resident=False):
    db = sqlite3.connect(path)
    assert db.execute("PRAGMA journal_mode=WAL").fetchone() == ("wal",)
    db.execute("PRAGMA wal_autocheckpoint=0")
    db.executescript((HERE / "../../tests/agy_schema.sql").read_text())
    db.execute("CREATE INDEX idx_steps_status ON steps(status)")
    db.execute("CREATE INDEX idx_steps_step_type ON steps(step_type)")
    blob = planner(TEXT)
    db.executemany(INSERT, ((idx, blob) for idx in range(n)))
    db.commit()
    if not resident:
        checkpoint(db)
    return db


def checkpoint(db):
    db.commit()
    assert db.execute("PRAGMA wal_checkpoint(TRUNCATE)").fetchone() == (0, 0, 0)


def lines(path, runtime, n):
    stamp = "2025-06-07T08:09:10.123Z"
    session = "1da2c199-0000-4000-a000-000000000001"
    with path.open("w") as stream:
        def emit(**row):
            print(json.dumps(dict(timestamp=stamp, **row)), file=stream)
        if runtime == "codex":
            emit(type="session_meta", payload=dict(id=session, cwd="/work"))
        for i in range(n):
            if runtime == "codex":
                emit(type="response_item", payload=dict(type="message", role="user",
                     content=[dict(type="input_text", text=TEXT)]))
            else:
                emit(type="user", sessionId=session, uuid=str(i),
                     message=dict(role="user", content=TEXT))


def sample(path, runtime, op, n, db, counted):
    if op.startswith("wal-"):
        with tempfile.TemporaryDirectory() as folder:
            fixture = Path(folder).resolve() / "history.db"
            writer = database(fixture, n, resident=True)
            try:
                return worker(fixture, runtime, op[4:], n, writer, counted)
            finally:
                writer.close()
    return worker(path, runtime, op, n, db, counted)


def churn(path, n, db, counted):
    # Keep one live follow and one WAL epoch through all forty commits.
    ids = range(n - 20, n)

    def rewrite(indices, size):
        blob = planner("x" * size).replace(b"\x20\x03", b"\x20\x01", 1)
        db.executemany("UPDATE steps SET status=1,step_payload=? WHERE idx=?",
                       ((blob, i) for i in indices))
        db.commit()

    rewrite(ids, 9000)
    source = path.stat().st_size
    wal = Path(str(path) + "-wal").stat().st_size
    env = os.environ.copy()
    if counted:
        env["DYLD_INSERT_LIBRARIES"] = str(LIB)
    samples = []
    with subprocess.Popen([BIN, path, "agy", "churn", str(n)], text=True, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        for size in (13000, 6000):
            for idx in ids:
                assert proc.stdout.readline().strip() == "ready"
                rewrite([idx], size)
                print("", file=proc.stdin, flush=True)
                row = json.loads(proc.stdout.readline())
                assert row["counted"] == counted and not row["reset"], row
                assert row["records"] == row["pages"] == 1 and row["text"] == size, row
                samples.append(row)
        assert proc.wait() == 0
    result = {k: sum(r[k] for r in samples) for k in
              ("reads", "bytes", "allocations", "requested", "logical", "pages",
               "records", "text", "events", "wall_ns", "cpu_us")}
    return dict(result, source=source, wal=wal, reset=False,
                peak_delta=max(r["peak_delta"] for r in samples),
                rss=max(r["rss"] for r in samples),
                poll_bytes=[r["bytes"] for r in samples])


def worker(path, runtime, op, n, db, counted):
    if op == "churn":
        return churn(path, n, db, counted)
    source = path.stat().st_size
    wal = Path(str(path) + "-wal")
    wal_size = wal.stat().st_size if wal.exists() else 0
    env = os.environ.copy()
    if counted:
        env["DYLD_INSERT_LIBRARIES"] = str(LIB)
    with subprocess.Popen([BIN, path, runtime, op, str(n)], text=True, env=env,
                          stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
        if op not in ("catchup", "pair", "joint"):
            assert proc.stdout.readline().strip() == "ready"
            if op == "rollover":
                checkpoint(db)
                op = "append"
            if op == "append":
                db.execute(INSERT, (n, planner(TEXT)))
            elif op in ("revision", "equal"):
                value = TEXT + "y" if op == "revision" else "y" + TEXT[1:]
                db.execute("UPDATE steps SET step_payload=? WHERE idx=?", (planner(value), n//2))
            elif op == "delete":
                db.execute("DELETE FROM steps WHERE idx=?", (n//2,))
            db.commit()
        output, _ = proc.communicate("\n")
        assert proc.returncode == 0
    result = json.loads(output)
    assert result["counted"] == counted
    if op == "append":
        db.execute("DELETE FROM steps WHERE idx=?", (n,))
    elif op in ("revision", "equal", "delete"):
        db.execute(INSERT.replace("INSERT", "INSERT OR REPLACE"), (n//2, planner(TEXT)))
    if db:
        checkpoint(db)
    if op in ("revision", "delete"):
        assert result["reset"], result
    elif op != "equal":
        expected = {"idle": 0, "restart": 0, "append": 1}.get(op, n)
        assert not result["reset"] and result["records"] == expected + (runtime == "codex"), result
        assert result["text"] == expected * len(TEXT), result
    if counted and op in ("pair", "joint", "catchup"):
        assert result["bytes"] and result["allocations"], result
    return dict(result, source=source, wal=wal_size)


def measure(path, runtime, op, n, db, repeats):
    measured = sample(path, runtime, op, n, db, True)
    warm = [sample(path, runtime, op, n, db, False) for _ in range(repeats)]
    for key in ("records", "events", "text", "reset", "logical", "pages"):
        assert all(row[key] == measured[key] for row in warm)
    wall = sorted(row["wall_ns"] for row in warm)
    return dict(**({"poll_bytes": measured["poll_bytes"]} if op == "wal-churn" else {}),
                runtime=runtime, op=op, steps=n, source=measured["source"], wal=measured["wal"],
                counters={k: measured[k] for k in ("reads", "bytes", "allocations", "requested",
                          "peak_delta", "logical", "pages", "events", "records", "text", "reset")},
                warm=[[r["wall_ns"], r["cpu_us"], r["rss"]] for r in warm], p50_ns=statistics.median(wall),
                p95_ns=wall[math.ceil(.95 * repeats)-1],
                cpu_us=statistics.median(row["cpu_us"] for row in warm),
                rss=statistics.median(row["rss"] for row in warm))


def check_reads():
    with tempfile.TemporaryDirectory() as folder:
        root = Path(folder).resolve()
        binary = root / "check"
        subprocess.run(["cc", HERE/"check.c", "-o", binary], check=True)
        files = [root/name for name in ("test.db", "test.db-wal", "test.db2")]
        for path in files:
            path.write_bytes(b"12345")
        subprocess.run([binary, *files], check=True,
                       env=dict(os.environ, DYLD_INSERT_LIBRARIES=str(LIB)))


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--joint", action="store_true")
    parser.add_argument("--churn", action="store_true", help="measure only large pending step rewrites")
    parser.add_argument("--sizes", nargs="+", type=int, default=[240, 2000, 10000])
    parser.add_argument("--runs", type=int, default=10)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    assert platform.system() == "Darwin" and __debug__
    assert args.runs > 0 and min(args.sizes) >= 8
    TARGET.mkdir(exist_ok=True)
    subprocess.run(["cc", "-O2", "-dynamiclib", HERE/"counters.c", "-o", LIB], check=True)
    check_reads()
    build = ["cargo", "build", "--locked", "--release", "--target-dir", TARGET]
    if args.joint:
        build += ["--features", "joint"]
    subprocess.run(build, cwd=HERE, check=True, env=dict(os.environ, RUSTC_WRAPPER="",
                   CARGO_BUILD_BUILD_DIR=str(TARGET/"build")))
    rows = []
    report = dict(platform=platform.platform(), cold="unknown", rows=rows, warm_fields=["wall_ns", "cpu_us", "rss"],
                  rustc=subprocess.check_output(["rustc", "-V"], text=True).strip(),
                  source_tree=subprocess.check_output(["git", "rev-parse", "HEAD:src"],
                                                      cwd=HERE, text=True).strip())
    for n in args.sizes:
        if args.churn:
            assert n >= 20
            row = measure(None, "agy", "wal-churn", n, None, args.runs)
            rows.append(row)
            print(n, "wal-churn", row["counters"]["bytes"], row["p50_ns"], flush=True)
            continue
        for runtime in ("agy", "claude", "codex"):
            with tempfile.TemporaryDirectory() as folder:
                path = Path(folder).resolve() / ("input.db" if runtime == "agy" else "input.jsonl")
                ops = ["pair", "joint"] if args.joint else ["pair"]
                db = None
                if runtime == "agy":
                    db = database(path, n)
                    ops += ["catchup", "idle", "restart", "append", "revision", "equal", "delete"]
                    ops += ["wal-" + op for op in ("catchup", "idle", "append", "revision",
                                                   "equal", "delete", "rollover")]
                else:
                    lines(path, runtime, n)
                if args.joint:
                    subprocess.run([BIN, path, runtime, "verify"], check=True)
                for op in ops:
                    row = measure(path, runtime, op, n, db, args.runs)
                    c = row["counters"]
                    if op == "joint":
                        for key in ("records", "text", "events"):
                            assert c[key] == rows[-1]["counters"][key]
                    rows.append(row)
                    print(n, runtime, op, c["bytes"], row["p50_ns"], c["reset"], flush=True)
                if db:
                    db.close()
    args.output.write_text(json.dumps(report, separators=(",", ":")) + "\n")


if __name__ == "__main__":
    main()
