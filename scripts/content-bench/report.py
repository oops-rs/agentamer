"""Summarize contiguous sample groups from run.py."""
import csv
import gzip
import itertools
import math
from pathlib import Path
import sys


def group(row):
    return row["format"], int(row["n"]), int(row["width"]), row["op"]


print("run format n width op p50_us p95_us payload_MiB/s bytes peak_MiB calls peak_live_MiB")
for filename in sys.argv[1:]:
    reader = gzip.open if filename.endswith(".gz") else open
    with reader(filename, "rt") as stream:
        for key, rows in itertools.groupby(csv.DictReader(stream), group):
            samples = list(rows)
            expected = 51 if key[-1] in ("append", "idle", "reset") else 21
            if [int(r["index"]) for r in samples] != list(range(expected)):
                raise ValueError(f"missing samples in {filename} for {key}")
            times = sorted(int(r["ns"]) / 1000 for r in samples)
            p50, p95 = (times[math.ceil(expected * p) - 1] for p in (0.5, 0.95))
            rate = int(samples[0]["count"]) * key[2] / 2**20 * 1e6 / p50
            rss = max(int(r["rss"]) for r in samples) / 2**20
            read = max(int(r["bytes"]) for r in samples)
            calls = live = "-"
            if "calls" in samples[0]:
                calls = max(int(r["calls"]) for r in samples)
                live = f'{max(int(r["peak_live"]) for r in samples) / 2**20:.2f}'
            print(Path(filename.removesuffix(".gz")).stem, *key, f"{p50:.1f} {p95:.1f} {rate:.1f}",
                  read, f"{rss:.1f}", calls, live)
