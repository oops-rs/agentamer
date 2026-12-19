"""Offline comparison. Pass a local Senate repo, .crate archive and new evidence directory."""
from pathlib import Path
import difflib
import hashlib
import json
import os
import subprocess
import sys
import tempfile

REV = "c1714c4a2f06552317c701b82f75ee506d2bb5cd"
HERE = Path(__file__).resolve().parent
repo, archive, out = (Path(p).resolve() for p in sys.argv[1:])
if not __debug__:
    raise SystemExit("assertions required")
out.mkdir()
with tempfile.TemporaryDirectory() as temp:
    root = Path(temp).resolve()
    src = root / "senate"
    src.mkdir()
    subprocess.run(["git", "-C", repo, "archive", REV, "-o", root/"src.tar"], check=True)
    subprocess.run(["tar", "-xf", root/"src.tar", "-C", src], check=True)
    subprocess.run(["tar", "-xf", archive, "-C", root], check=True)
    env = {k: os.environ[k] for k in ["PATH", "CARGO_HOME", "RUSTUP_HOME", "CARGO_TARGET_DIR"]}
    env.update(HOME=temp, TMPDIR=temp, CARGO_NET_OFFLINE="true", RUSTC_WRAPPER="")
    manifest = src / "Cargo.toml"
    machine = src / "crates/senate-machine"
    machine_toml = machine / "Cargo.toml"
    lock = src / "Cargo.lock"
    before = {p:p.read_text() for p in (manifest, machine_toml, lock)}
    reference = None
    baseline_features = None
    for mode in ["baseline", "dependency", "portable"]:
        print(mode, flush=True)
        if mode == "dependency":
            manifest.write_text(before[manifest].replace('agentamer = { version = "0.4.1"',
                'agentamer = { path = "../agentamer-0.5.0", version = "=0.5.0"'))
        if mode == "portable":
            machine_toml.write_text(before[machine_toml].replace('    "transcript-content",',
                '    "transcript-content",\n    "portable-transcript",', 1))
        def cargo(*args, **extra):
            return subprocess.check_output(["cargo", *args], cwd=src, text=True, env=env|extra)
        tree = cargo("tree", "-p", "senate-machine", "--offline", "-e", "normal",
                     "--prefix", "none", "--format", "{p} {f}")
        deps = sorted(set(" ".join(line.split()[:2])
                          for line in tree.splitlines() if line.startswith(("agentamer ", "rusqlite ", "libsqlite3-sys "))))
        assert len(deps)==3 and ("agentamer v0.4.1" if mode=="baseline" else "agentamer v0.5.0") in deps
        features = next(line for line in tree.splitlines() if line.startswith("agentamer "))
        enabled = set(features.split()[-1].split(","))
        if baseline_features is None:
            baseline_features = enabled
            assert "portable-transcript" not in enabled
        assert enabled == baseline_features | ({"portable-transcript"} if mode=="portable" else set())
        assert "libsqlite3-sys v0.37.0" in deps and "rusqlite v0.39.0" in deps
        print(deps,features.replace(str(root),"<scratch>"),flush=True)
        if mode != "baseline":
            diff = "".join("".join(difflib.unified_diff(before[p].splitlines(True),
                p.read_text().splitlines(True), "a/"+str(p.relative_to(src)), "b/"+str(p.relative_to(src)), n=0))
                for p in before)
            (out/(mode+".diff")).write_text(diff)
        else:
            assert lock.read_text()==before[lock]
        tests = ["test","--locked","-p","senate-machine","--lib"]
        report = cargo(*tests,"--","timeline::","daemon::replace::","daemon::delivery_check::")
        print(report.split("test result:")[-1],flush=True)
        names = sorted(line for line in report.splitlines() if line.startswith("test ") and line.endswith(" ... ok"))
        assert all(any(group in line for line in names) for group in ("timeline::","daemon::replace::","daemon::delivery_check::"))
        folder = out/mode
        folder.mkdir()
        export = cargo(*tests,"timeline::comparison::parity::export","--","--ignored","--exact",
                       SENATE_PARITY_DIR=str(folder))
        assert "1 passed" in export
        inventory = {str(p.relative_to(folder)):hashlib.sha256(p.read_bytes()).hexdigest()
                     for p in sorted(folder.rglob("*")) if p.is_file()}
        assert sum(name.endswith("expected.json") for name in inventory)==5
        if reference is None:
            reference = names, inventory
            (out/"inventory.json").write_text(json.dumps(inventory,indent=2)+"\n")
            (out/"passed.txt").write_text("\n".join(names)+"\n")
        assert reference==(names,inventory), mode
        print(len(inventory),"matching files",flush=True)
        if mode=="portable":
            path = machine / "src/daemon/replace.rs"
            source=path.read_text().rstrip()
            assert source.endswith("}")
            path.write_text(source[:-1]+(HERE/"replace.rs").read_text()+"}\n")
            result=cargo(*tests,"daemon::replace::tests::portable_handoff","--","--exact")
            assert "1 passed" in result
            print(result)
