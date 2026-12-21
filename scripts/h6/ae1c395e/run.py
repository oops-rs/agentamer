"""Run only on disposable exports. Never writes into either input checkout."""
from pathlib import Path
import os
import subprocess
import sys

here = Path(__file__).resolve().parent
rc, lib, out = (Path(p).resolve() for p in sys.argv[1:])
out.mkdir()
# Read the exact RC from the local git object database, ignoring working files.
rev = "ae1c395e909a5d9972568b0b3d0912662da3380f"
subprocess.run(["tar", "-xf", "-", "-C", out], input=subprocess.check_output(
    ["git", "-C", rc, "archive", rev]), check=True)
manifest = out / "Cargo.toml"
with manifest.open("a") as f:
    f.write('\n[patch.crates-io]\nagentamer = { path = "../agentamer-h6" }\n')
assert lib == out.parent / "agentamer-h6"
timeline = out / "crates/senate-machine/src/timeline"
with (timeline / "comparison/parity.rs").open("a") as f:
    f.write((here.parent / "recover.rs").read_text())
    f.write((here / "long.rs").read_text())
content = timeline / "content.rs"
for mode in ("bounded", "full"):
    folder = out / mode
    folder.mkdir()
    if mode == "full":
        s = content.read_text()
        for original in ["resolve(home, session, file)?.source", "source"]:
            needle = f"Native::open({original})"
            assert s.count(needle) == 1
            s = s.replace(needle, f"Native::open({original}.verify_jsonl_prefix())")
        content.write_text(s)
    env = dict(os.environ, H6_MODE=mode, H6_OUTPUT=str(folder),
               SENATE_PARITY_DIR=str(folder / "export"))
    args = ["cargo", "test", "--offline", "-p", "senate-machine", "--lib"]
    subprocess.run(args + ["timeline::comparison::parity::h6_", "--", "--nocapture"],
                   cwd=out, env=env, check=True)
    subprocess.run(args + ["timeline::comparison::parity::export", "--", "--ignored", "--exact"],
                   cwd=out, env=env, check=True)
