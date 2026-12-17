"""Export locked pre-optimization, newline, SHA and combined trees for ablate.py."""
from pathlib import Path
import subprocess
import sys

root = Path(__file__).resolve().parents[2]
base = "cde8cf0d9ef12020c13a7cd56d4d092d14d214ae"
lines = "f7044b0478703ae419b773dab7a29b72dcbd48da"

# Hardware-only and combined controls must use the original SHA reader
# with its matching set of 0.3.0 APIs, even on newer checkouts.
release = "a7a1001b10287924884523592c70bb37339fc0af"


def published(path):
    return subprocess.check_output(["git", "show", f"{release}:{path}"], cwd=root)


if len(sys.argv) != 2:
    sys.exit("usage: python3 variants.py EMPTY_DIRECTORY")
target = Path(sys.argv[1]).resolve()
for name, revision in [("base", base), ("lines", lines), ("sha", base),
                       ("both", lines), ("hw", base), ("combined", lines)]:
    dest = target / name
    dest.mkdir(parents=True)
    subprocess.run(["tar", "-xf", "-", "-C", dest], input=subprocess.check_output(
        ["git", "archive", revision], cwd=root), check=True)
    path = dest / "Cargo.toml"
    manifest = path.read_text()
    if name in ("sha", "both"):
        for triple in ["aarch64-apple-darwin", "aarch64-unknown-linux-gnu"]:
            manifest += f'\n[target.{triple}.dependencies]\n'
            manifest += 'sha2 = { version = "0.10.9", features = ["asm"], optional = true }\n'
    if name in ("hw", "combined"):
        shipped = published("Cargo.toml").decode()
        marker = "[target.'cfg(unix)'.dependencies]"
        hardware = shipped[shipped.index("[target.'cfg(all(target_arch = "):shipped.index(marker)]
        manifest = manifest.replace(marker, hardware + marker)
        manifest = manifest.replace("transcript-agy = [", 'transcript-agy = ["dep:sha2-agy", ')
        (dest / "src/transcript/agy.rs").write_bytes(published("src/transcript/agy.rs"))
    path.write_text(manifest)
    for directory in [dest, dest / "scripts/content-bench"]:
        subprocess.run(["cargo", "metadata", "--offline", "--format-version", "1"],
                       cwd=directory, stdout=subprocess.DEVNULL, check=True)
