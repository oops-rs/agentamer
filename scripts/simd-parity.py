"""Compare two offline builds against the same synthetic file identities."""
import hashlib
import hmac
import json
import os
from pathlib import Path
import shutil
import sqlite3
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
BASE = "cde8cf0d9ef12020c13a7cd56d4d092d14d214ae"


def build(src, dest):
    if src is None:
        archive = subprocess.check_output(
            ["git", "archive", BASE, "Cargo.toml", "Cargo.lock", "src", "examples"], cwd=ROOT)
        dest.mkdir()
        subprocess.run(["tar", "-xf", "-", "-C", dest], input=archive, check=True)
    else:
        for folder in ("src", "examples"):
            shutil.copytree(src / folder, dest / folder)
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(src / name, dest / name)
    (dest / "src/bin").mkdir(exist_ok=True)
    shutil.copyfile(ROOT / "scripts/simd-parity.rs", dest / "src/bin/parity.rs")
    target = dest / "target"
    subprocess.run(["cargo", "build", "--release", "--offline", "--locked", "--bin", "parity",
                    "--target-dir", target, "--no-default-features", "--features",
                    "transcript-codex,transcript-claude,transcript-agy,transcript-content"],
                   cwd=dest, check=True)
    return target / "release/parity"


def wire(obj):
    return json.dumps(obj, separators=(",", ":"), ensure_ascii=False).encode()


def compare(builds, path, mode, limit, cursors=(None, None)):
    # Feed each executable the other one's checkpoint.
    outputs = [subprocess.check_output([exe, path.stem, path, mode, str(limit)],
                                      input=b"" if c is None else wire(c))
               for exe, c in zip(builds, reversed(cursors))]
    assert outputs[0] == outputs[1], (path, mode, limit, cursors)
    return [json.loads(buf) for buf in outputs]


def binding(path):
    stat = path.stat()
    runtime = {"codex": 0, "claude": 1, "agy": 2}[path.stem]
    session = b"demo" if path.stem == "agy" else b""
    identity = struct.pack("<QQ", stat.st_dev, stat.st_ino)
    msg = bytes([runtime]) + os.fsencode(path.absolute()) + b"\0\1" + session + b"*" * 32
    return hashlib.sha256(msg + identity).digest()


def walk(builds, path, mode, limit, marks=None):
    cursors = (None, None)
    rows = []
    for _ in range(100):
        pages = compare(builds, path, mode, limit, cursors)
        assert isinstance(pages[0], list), pages[0]
        nxt, earlier, more, pending, _, batch = pages[0]
        for cursor in (nxt, earlier):
            if cursor is None:
                continue
            assert bytes(cursor["binding"]) == binding(path)
            if marks is not None:
                for i, digest in cursor["agy"]["steps" if mode == "meta" else "tail"]:
                    assert bytes(digest) == marks[i]
            else:
                state = cursor["jsonl" if mode == "meta" else "json"]
                prefix = path.read_bytes()[:state["offset"]]
                assert bytes(state["anchor"]) == hashlib.sha256(prefix[:512] + prefix[-512:]).digest()
        reverse = mode == "reverse"
        rows = batch + rows if reverse else rows + batch
        if not (earlier if reverse else more):
            return rows, [p[0] for p in pages], pending
        cursors = [p[int(reverse)] for p in pages]
    raise AssertionError("no progress")


def lines(builds, path):
    data = bytearray()
    expected = {}

    def add(text, newline=None):
        if path.stem == "codex":
            obj = dict(type="response_item", payload=dict(type="function_call", name="echo",
                                                         call_id="id", arguments=text))
        else:
            obj = dict(type="user", sessionId="demo", message=dict(content=text))
        expected[len(data)] = text
        data.extend(wire(obj))
        if newline is not None:
            assert newline >= len(data)
            data.extend(b" " * (newline - len(data)))
        data.extend(b"\n")

    for n in (0, 1, 55, 56, 63, 64, 65, 119, 120, 127, 128, 129, 1024):
        add("a" * n)
    for width in (16, 32, 64):
        for delta in (-1, 0, 1):
            add("lane", (len(data) // width + 10) * width + delta)
    for edge in (8191, 16384, 24577, 32767, 65536, 98305):
        add("edge", edge)
    # End at 8192 mod 32768 so the reverse buffers also split the scalar.
    start = len(data)
    add("🍌")
    header = data.index("🍌".encode(), start) - start
    del data[start:]
    add("x" * (131072 - 2 - start - header) + "🍌", 163840 + 8192 - 1)
    assert data[131070:131074] == "🍌".encode()
    path.write_bytes(data)
    for limit in (256, 4):
        for mode in ("meta", "forward", "reverse"):
            rows, _, pending = walk(builds, path, mode, limit)
            assert not pending
            events = rows if mode == "meta" else [r[0] for r in rows]
            assert [e[0] for e in events] == list(expected), (mode, events)
            for event, text in zip(events, expected.values()):
                if path.stem == "codex" and mode == "meta":
                    assert bytes(event[3]) == hmac.digest(b"*" * 32, text.encode(), "sha256")
            if mode != "meta":
                assert [r[1][0][1] for r in rows] == list(expected.values())

    start = len(data)
    add("tail🍌")
    split = data.index("🍌".encode(), start) + 2
    path.write_bytes(data[:split])
    saved = {}
    for mode in ("meta", "forward", "reverse"):
        rows, saved[mode], pending = walk(builds, path, mode, 256)
        assert pending and len(rows) == len(expected) - 1
    with path.open("ab") as f:
        f.write(data[split:])
    for mode in ("meta", "forward"):
        page = compare(builds, path, mode, 256, saved[mode])[0]
        assert len(page[-1]) == 1 and not page[3]
        event = page[-1][0] if mode == "meta" else page[-1][0][0]
        assert event[0] == start
    print(path.stem, "passed")


def agy(builds, path):
    db = sqlite3.connect(path)
    db.executescript((ROOT / "tests/agy_schema.sql").read_text())
    # Usage request IDs use a separate, single-update SHA path in agy.
    request = b"r" * 56
    stats = bytes([16, 8, 48, 24, 90, len(request)]) + request
    generation = bytes([10, len(stats) + 2, 34, len(stats)]) + stats + bytes([18, 1, 0])
    db.execute("INSERT INTO gen_metadata(idx,data) VALUES(0,?)", (generation,))
    marks = {}
    for i, size in enumerate((55, 56, 63, 64, 65, 119, 120, 127, 128, 129)):
        n = size - 49
        payload = bytes([8, 14, 32, 3, 154, 1, n + 2, 18, n]) + b"x" * n
        db.execute("INSERT INTO steps(idx,step_type,status,metadata,step_payload,step_format) "
                   "VALUES(?,14,3,X'',?,0)", (i, payload))
        msg = struct.pack("<5q", 14, 3, 0, len(payload), 0) + payload
        assert len(msg) == size
        marks[i] = hashlib.sha256(msg).digest()[:16]
    db.commit()
    saved = {}
    for mode in ("meta", "forward", "reverse"):
        rows, cursors, _ = walk(builds, path, mode, 2, marks)
        assert len(rows) == len(marks) + 2 * (mode == "meta"), (mode, len(rows), rows[:2])
        if mode == "meta":
            state = cursors[0]["agy"]
            assert bytes(state["recent"][0][0]) == hashlib.sha256(request).digest()[:16]
            msg = struct.pack("<5q", 0, 0, 0, len(generation), 0) + generation
            assert bytes(state["generations"][0][1]) == hashlib.sha256(msg).digest()[:16]
        if mode == "reverse":
            cursors = [p[1] for p in compare(builds, path, mode, 1)]
        saved[mode] = cursors
        unchanged = compare(builds, path, mode, 2, cursors)[0]
        assert isinstance(unchanged, list)
        assert len(unchanged[-1]) == (2 if mode == "reverse" else 0)
    db.execute("UPDATE steps SET step_payload=? WHERE idx=9", (payload[:-1] + b"y",))
    db.commit()
    db.close()
    for mode, cursors in saved.items():
        assert compare(builds, path, mode, 2, cursors)[0] == {"error": "Reset"}, mode
    print("agy passed")


def check(builds, tmp):
    for name in ("codex.jsonl", "claude.jsonl"):
        lines(builds, tmp / name)
    agy(builds, tmp / "agy.db")


if __name__ == "__main__":
    if len(sys.argv) < 2:
        sys.exit("usage: python3 scripts/simd-parity.py TREE [TREE ...]")
    if not __debug__:
        sys.exit("assertions required")
    (ROOT / "target").mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as work:
        tmp = Path(work)
        base = build(None, tmp / "base")
        for i, src in enumerate(sys.argv[1:]):
            print(BASE, "vs", src, flush=True)
            dest = tmp / str(i)
            candidate = build(Path(src), dest)
            check([base, candidate], dest)
