"""Warm wall time plus whole-child CPU and peak RSS. Run on an idle macOS host."""
import csv
import math
from pathlib import Path
import os
import statistics
import sys

root = Path(sys.argv[1])
print("arm,rows,mode,p50_us,p95_us,logical,process_cpu_ms,peak_rss_bytes")
for size in (1, 64):
    for arm in ("release", "bounded", "full"):
        folder = root / arm
        path = folder / f"{size}.csv"
        with path.open("w") as output:
            pid = os.posix_spawn(str(folder / "bench"), ["bench", str(size)], os.environ,
                                 file_actions=[(os.POSIX_SPAWN_DUP2, output.fileno(), 1)])
            _, status, usage = os.wait4(pid, 0)
            if status:
                raise SystemExit(status)
        cpu = round((usage.ru_utime + usage.ru_stime) * 1000, 2)
        rss = usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024)
        with path.open() as f:
            rows = list(csv.DictReader(f))
        for mode in ("idle", "append"):
            samples = [r for r in rows if r["mode"] == mode and int(r["iteration"])]
            times = sorted(float(r["micros"]) for r in samples)
            assert len(times) == 30
            logical, = {int(r["logical"]) for r in samples}
            print(arm, size * 1024, mode, round(statistics.median(times), 3),
                  times[math.ceil(len(times)*.95)-1], logical, cpu, rss, sep=",")
