"""Offline external host probe. Input must be a trusted 0.3.0 .crate."""
import argparse
import hashlib
from contextlib import chdir
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
CHECKSUM = "2953a10c6bd7dbe50018829ae2f9ba8b68ca58f313a18ad63e2703658cb702cd"
READERS = ["transcript-codex", "transcript-claude", "transcript-agy"]


def cargo(*args):
    return subprocess.check_output(["cargo", "--offline", *args], text=True)


def probe(mode, package):
    print(mode, flush=True)
    source = 'version = "=0.2.0"' if mode == "baseline" else (
        f'version = "=0.3.0", path = {json.dumps(str(package))}'
    )
    dep = source + ", default-features = false"
    extra = ""
    if mode == "unified":
        Path("addon/src").mkdir(parents=True)
        Path("addon/Cargo.toml").write_text(f"""
[package]
name = "addon"
version = "0.0.0"
edition = "2024"
[dependencies]
agentamer = {{ {dep}, features = ["transcript-content"] }}
""")
        Path("addon/src/lib.rs").write_text("""
use agentamer::transcript::{ContentReader, Transcript};
pub fn read(t: &Transcript) -> ContentReader<'_> { t.content() }
""")
        extra = 'addon = { path = "addon" }'
    Path("Cargo.toml").write_text(f"""
[workspace]
[package]
name = "host"
version = "0.0.0"
edition = "2024"
[dependencies]
agentamer = {{ {dep}, features = {json.dumps(["runtime", "acp", *READERS])} }}
rusqlite = {{ version = "0.39", features = ["bundled"] }}
serde_json = "1"
{extra}
[features]
addon = []
default = {json.dumps(["addon"] if extra else [])}
""")
    graph = cargo("tree", "-p", "agentamer", "-e", "normal,build",
                  "--prefix", "depth", "-f", "{p}|{f}").splitlines()
    packages = tomllib.loads(Path("Cargo.lock").read_text())["package"]
    agent, = [p for p in packages if p["name"] == "agentamer"]
    if mode == "baseline":
        assert agent["checksum"] == CHECKSUM
    else:
        assert "source" not in agent
    for name in ["rusqlite", "libsqlite3-sys"]:
        sql, = [p for p in packages if p["name"] == name]
        print(name, sql["version"])
        assert any(f"{name} v" in row and "bundled" in row.split("|")[1].split(",")
                   for row in graph)
    features = set(graph[0].split("|")[1].split(","))
    assert ("transcript-content" in features) == (mode == "unified")
    print(graph[0], flush=True)
    output = cargo("run", "--locked", "--quiet", "--", mode)
    return features - {"transcript-content"}, graph[1:], output


def isolated_graphs(package):
    # No host SQLite or runtime edges to mask an accidental new dependency.
    for reader in READERS:
        for content in [False, True]:
            features = [reader] + (["transcript-content"] if content else [])
            Path("Cargo.toml").write_text(f"""
[workspace]
[package]
name = "minimal"
version = "0.0.0"
edition = "2024"
[dependencies.agentamer]
path = {json.dumps(str(package))}
default-features = false
features = {json.dumps(features)}
""")
            rows = cargo("tree", "-e", "normal,build", "--prefix", "depth",
                         "-f", "{p}|{f}").splitlines()
            assert set(rows[1].split("|")[1].split(",")) == set(features)
            assert any("libsqlite3-sys v" in r for r in rows) == (reader == "transcript-agy")
            if content:
                assert rows[2:] == previous, reader
            else:
                previous = rows[2:]
        print(reader, "isolated graph unchanged")


def main():
    if not __debug__:
        raise SystemExit("Run without Python optimization to enable assertions")
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        with tarfile.open(args.archive) as archive:
            archive.extractall(root, filter="data")
        package = root / "agentamer-0.3.0"
        manifest = tomllib.loads((package / "Cargo.toml").read_text())
        assert manifest["package"]["version"] == "0.3.0"
        assert manifest["package"]["rust-version"] == "1.95"
        vcs = json.loads((package / ".cargo_vcs_info.json").read_text())["git"]
        assert not vcs.get("dirty")
        head = subprocess.check_output(["git", "-C", ROOT, "rev-parse", "HEAD"], text=True).strip()
        assert vcs["sha1"] == head, "archive checkout mismatch"
        print("archive", hashlib.sha256(args.archive.read_bytes()).hexdigest(), head, flush=True)
        host = root / "host"
        (host / "src").mkdir(parents=True)
        shutil.copy(Path(__file__).with_suffix(".rs"), host / "src/main.rs")
        shutil.copy(package / "tests/agy_schema.sql", host / "src")
        with chdir(host):
            os.environ["CARGO_TARGET_DIR"] = str(root / "target")
            baseline = probe("baseline", package)
            for mode in ["off", "unified"]:
                current = probe(mode, package)
                assert current[:2] == baseline[:2], f"{mode}: dependency graph changed"
                assert current[2] == baseline[2], f"{mode}: consumer output changed"
            isolated_graphs(package)
            print("PASS: native, ACP, cursor restart, metadata and dependency parity")


if __name__ == "__main__":
    main()
