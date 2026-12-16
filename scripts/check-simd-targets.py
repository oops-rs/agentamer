"""Check target selection in external consumer graphs offline. No cross linker required."""
import json
import subprocess
import sys
import tempfile
from pathlib import Path

source = Path(sys.argv[1] if len(sys.argv) > 1 else ".").resolve(strict=True)
targets = {
    "aarch64-apple-darwin", "aarch64-unknown-linux-gnu", "aarch64-unknown-linux-musl",
    "x86_64-pc-windows-gnu", "x86_64-pc-windows-msvc", "aarch64-pc-windows-msvc",
    "x86_64-unknown-linux-gnu", "x86_64-apple-darwin", "aarch64-apple-ios",
}
arm = {"aarch64-apple-darwin", "aarch64-unknown-linux-gnu", "aarch64-unknown-linux-musl"}
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    (root / "src").mkdir()
    (root / "src/lib.rs").write_text("pub use agentamer;\n")
    for resolver in [1, 3]:
        (root / "Cargo.toml").write_text(f"""
[workspace]
resolver = "{resolver}"
[package]
name = "check-targets"
version = "0.0.0"
edition = "2021"
[dependencies.agentamer]
path = {json.dumps(str(source))}
default-features = false
""")
        count = 0
        for target in sorted(targets):
            for features in ["", "runtime", "acp", "transcript-codex", "transcript-claude",
                             "transcript-agy", "runtime,acp,transcript-codex,transcript-claude,transcript-agy,transcript-content"]:
                cmd = ["cargo", "tree", "--offline", "--target", target, "-e", "normal,build",
                       "--prefix", "none", "--format", "{p}|{f}"]
                if features:
                    cmd.extend(["--features", ",".join("agentamer/" + f for f in features.split(","))])
                rows = subprocess.check_output(cmd, cwd=root, text=True)
                want = target in arm and "transcript-agy" in features
                if ("sha2 v0.11." in rows) != want or "sha2-asm v" in rows:
                    sys.exit(f"unexpected SHA backend for resolver {resolver} {target} {features}")
                if ("libsqlite3-sys v" in rows) != ("transcript-agy" in features):
                    sys.exit(f"unexpected SQLite linkage for {target} {features}")
                if not features and ("memchr v" in rows or "sha2 v" in rows):
                    sys.exit(f"unexpected no-feature dependency on {target}")
                count += 1
        print(f"resolver {resolver}: {count} graphs passed")
