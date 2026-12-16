#!/usr/bin/env python3
"""Compare isolated, pinned branch exports with the current source. Unix only."""
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory
import json
import os
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
READERS = ['transcript-codex', 'transcript-claude', 'transcript-agy']


def archive(dest, revision):
    dest.mkdir()
    subprocess.run(['tar', '-xf', '-', '-C', dest], input=subprocess.check_output(
        ['git', '-C', ROOT, 'archive', revision]), check=True)
    return dest


def sample(exe, *args):
    with open('sample', 'w+') as output:
        pid = os.posix_spawn(str(exe), ['probe', *map(str, args)], os.environ,
                             file_actions=[(os.POSIX_SPAWN_DUP2, output.fileno(), 1)])
        _, status, usage = os.wait4(pid, 0)
        if status:
            raise SystemExit(f'{exe.name} failed ({status})')
        output.seek(0)
        peak = usage.ru_maxrss // (1024 if sys.platform == 'darwin' else 1)
        return output.read(), peak, round(1000 * (usage.ru_stime + usage.ru_utime), 2)


def readers(tmp):
    control = archive(tmp / 'reader', '11033e6932a7f75075d93147855b3de94242ea90')
    cases = {'control': (control, READERS), 'candidate': (ROOT, READERS),
             'combined': (ROOT, ['acp', *READERS])}
    for group, (src, flags) in cases.items():
        subprocess.run(['cargo', 'build', '--offline', '--release', '--locked', '--quiet',
                        '--example', 'transcript_bench', '--no-default-features',
                        '--features', ','.join(flags)], cwd=src, check=True)
        (tmp / 'target/release/examples/transcript_bench').rename(tmp / group)
    os.environ['BENCH_RSS'] = '1'
    groups = list(cases)
    samples = []
    for i in range(len(groups)):
        for name in groups[i:] + groups[:i]:
            out, peak, cpu = sample(tmp / name)
            print(name, 'peak_KiB', peak, 'cpu_ms', cpu, flush=True)
            print(out, flush=True)
            samples.append((name, out, peak, cpu))
    summarize_readers(samples)


def summarize_readers(samples):
    groups = {}
    for name, out, peak, cpu in samples:
        values = {"peak_KiB": peak, "cpu_ms": cpu}
        for line in out.splitlines():
            if line.startswith("# snapshot "):
                values["snapshot"] = int(line.split()[2])
            elif line.startswith("# retained RSS "):
                values["retained_KiB"] = int(line.split()[3])
            elif line and not line.startswith(("#", "case ")):
                metric, _, usec, *_ = line.split()
                values[metric] = float(usec)
        groups.setdefault(name, []).append(values)
    print("case control candidate combined")
    for metric in groups["control"][0]:
        print(metric, *(median(row[metric] for row in rows) for rows in groups.values()))


def acp(tmp):
    control = archive(tmp / 'client', '9053c609a1d240262063d55825610d13405d63f4')
    cases = {'control': (control, []), 'candidate': (ROOT, []), 'combined': (ROOT, READERS)}
    Path('src').mkdir()
    Path('src/main.rs').write_bytes((ROOT / 'scripts/acp-perf.rs').read_bytes())
    Path('src/rc.rs').write_bytes((ROOT / 'scripts/rc-perf.rs').read_bytes())
    Path('fixture.txt').write_text('fixture')
    Path('Cargo.lock').write_bytes((ROOT / 'Cargo.lock').read_bytes())
    for group, (src, readers) in cases.items():
        Path('Cargo.toml').write_text(f"""
[workspace]
[package]
name = "rc-probe"
edition = "2024"
version = "0.0.0"
[features]
original = []
callback = []
metadata = []
metrics = []
rc = []
[dependencies]
tokio = {{version="1",features=["macros","rt","sync","time","io-util"]}}
serde_json = "1"
[dependencies.adapter]
package = "agentamer"
path = {json.dumps(str(src))}
default-features = false
features = {json.dumps(['acp', *readers])}
[profile.release]
lto="thin"
strip="symbols"
opt-level="s"
codegen-units=1
""")
        subprocess.run(['cargo', 'build', '--offline', '--release', '--quiet', '--features',
                        'metrics,rc' if readers else 'metrics'], check=True)
        (tmp / 'target/release/rc-probe').rename(tmp / group)
    results = {}
    groups = [*cases, 'poll', 'registered', 'disabled', 'deny', 'allow']
    for i in range(len(groups)):
        for name in groups[i:] + groups[:i]:
            for n in [1, 25, 100]:
                out, peak, cpu = sample(tmp / (name if name in cases else 'combined'), n, name)
                results.setdefault((name, n), []).append([*out.split(), peak, cpu])
    print("group n ready_us first_us complete_us cancel_us stop_us chunks_s "
          "idle_KiB queued_KiB fd_start/idle/end backlog idle_tasks queued_tasks end_tasks peak_KiB cpu_ms")
    for (name, n), rows in results.items():
        def summary(col):
            if '/' in str(col[0]):
                assert len(set(col)) == 1
                return col[0]
            return round(median(map(float if isinstance(col[0], float) else int, col)), 3)
        print(name, n, *(summary(c) for c in zip(*rows)))


if __name__ == '__main__':
    with TemporaryDirectory() as d:
        tmp = Path(d)
        os.chdir(tmp)
        os.environ['CARGO_TARGET_DIR'] = str(tmp / 'target')
        if 'readers' in sys.argv or len(sys.argv) == 1:
            readers(tmp)
        if 'acp' in sys.argv or len(sys.argv) == 1:
            acp(tmp)

