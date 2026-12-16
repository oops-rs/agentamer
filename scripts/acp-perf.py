#!/usr/bin/env python3
"""Isolated Unix duplex benchmark. Supply an explicit reference checkout."""
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import sys
import tempfile

root = Path(__file__).resolve().parents[1]
reference = Path(sys.argv[1]).resolve(strict=True) / 'crates/senate-acp'
groups = ['original', 'acp', 'callback', 'metadata', 'full']
print("group n ready_us first_us complete_us cancel_us stop_us chunks_s "
      "idle_KiB queued_KiB fd_start/idle/end backlog peak_KiB cpu_ms", flush=True)
with tempfile.TemporaryDirectory() as tmp:
    os.chdir(tmp)
    Path('src').mkdir()
    Path('src/main.rs').write_bytes((root / 'scripts/acp-perf.rs').read_bytes())
    os.environ['CARGO_TARGET_DIR'] = tmp + '/target'
    for group in groups:
        orig = group == 'original'
        flags = [] if orig else ['acp']
        if group == 'full':
            flags.append('runtime')
        Path('Cargo.toml').write_text(f"""
[workspace]
[package]
name = "acp-probe"
edition = "2024"
version = "0.0.0"
[features]
original = []
callback = []
metadata = []
rc = []
metrics = []
[dependencies]
tokio = {{version="1",features=["macros","rt","sync","time","io-util"]}}
serde_json = "1"
[dependencies.adapter]
package = "{'senate-acp' if orig else 'agentamer'}"
path = {json.dumps(str(reference if orig else root))}
default-features = false
features = {json.dumps(flags)}
[profile.release]
lto="thin"
strip="symbols"
opt-level="s"
codegen-units=1
""")
        args = ['cargo', 'build', '--offline', '--release', '--quiet']
        if group in ('original', 'callback', 'metadata'):
            args.extend(['--features', group])
        subprocess.run(args, check=True)
        shutil.copy('target/release/acp-probe', group)
    results = {}
    for i in range(len(groups)):
        for group in groups[i:] + groups[:i]:
            for n in (1, 10, 25, 100):
                with open('sample', 'w+') as sample:
                    pid = os.posix_spawn('./' + group, ['probe', str(n)], os.environ,
                                         file_actions=[(os.POSIX_SPAWN_DUP2, sample.fileno(), 1)])
                    _, status, usage = os.wait4(pid, 0)
                    if status:
                        raise SystemExit(f"{group} {n} failure {status}")
                    sample.seek(0)
                    row = sample.read().split()
                peak = usage.ru_maxrss // (1024 if sys.platform == 'darwin' else 1)
                cpu = round(1000 * (usage.ru_stime + usage.ru_utime), 2)
                results.setdefault((group, n), []).append([*row, peak, cpu])


def summarize(col):
    if '/' in str(col[0]):
        assert len(set(col)) == 1
        return col[0]
    return statistics.median(map(float if isinstance(col[0], float) else int, col))


for (group, n), rows in results.items():
    print(group, n, *map(summarize, zip(*rows)))
