"""Check both feature sets in a disposable source tree before the branches land."""
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

acp = Path(__file__).resolve().parents[1]
readers = Path(sys.argv[1]).resolve(strict=True)
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    shutil.copytree(acp / "src", root / "src")
    for name in ["README.md", "Cargo.toml"]:
        shutil.copy(acp / name, root / name)
    shutil.copytree(acp / "examples", root / "examples")
    shutil.copy(readers / "Cargo.lock", root / "Cargo.lock")
    shutil.copy(readers / "src/transcript.rs", root / "src")
    shutil.copytree(readers / "src/transcript", root / "src/transcript")
    manifest = root / "Cargo.toml"
    content = manifest.read_text()
    source = (readers / "Cargo.toml").read_text().splitlines()
    for section, names in [("features", ("transcript-",)), ("dependencies", ("hmac =", "rusqlite ="))]:
        header = f"[{section}]"
        extra = [line for line in source if line.startswith(names)]
        content = content.replace(header, "\n".join([header, *extra]))
    manifest.write_text(content)
    with (root / "src/lib.rs").open("a") as lib:
        lib.write('\n#[cfg(feature = "transcript-codex")]\npub mod transcript;\n')
    (root / "tests").mkdir()
    shutil.copy(acp / "scripts/acp-observer.rs", root / "tests")
    subprocess.run(["cargo", "test", "--offline", "--locked", "--no-default-features",
                    "--features", "acp,transcript-codex,transcript-claude,transcript-agy",
                    "--test", "acp-observer"], cwd=root, check=True)
