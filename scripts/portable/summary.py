"""Render the acceptance table with nearest-rank quantiles."""
from collections import defaultdict
import csv
import math
import sys

cells = defaultdict(list)
with open(sys.argv[1]) as stream:
    for row in csv.DictReader(stream):
        cells[row["turns"], row["mode"], row["channel"]].append(row)
assert len(cells) == 20
print("| Turns | Path | Format | First ms p50/p95 | Warm ms p50/p95 | CPU ms | Alloc calls | Alloc MB | Peak MB | Read B | Wire B | Selected / eligible |")
print("|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
for (n, mode, channel), rows in cells.items():
    cold = [r for r in rows if int(r["iteration"]) == 0]
    warm = [r for r in rows if int(r["iteration"]) != 0]
    assert (len(cold), len(warm)) == (5, 30)

    def q(key, sample=warm, p=.5):
        return sorted(int(r[key]) for r in sample)[math.ceil(len(sample)*p)-1]

    def pair(sample):
        return "/".join(f'{q("wall_ns",sample,p)/1e6:.3f}' for p in (.5,.95))

    coverage = f'{q("selected")} / {2*int(n)}' if mode != "base" else "—"
    print(f'| {n} | {mode} | {channel} | {pair(cold)} | {pair(warm)} | '
          f'{q("cpu_us")/1000:.3f} | {q("allocs")} | {q("alloc_bytes")/1e6:.3f} | '
          f'{q("rss_bytes",rows,1)/1e6:.2f} | {q("logical_read")} | {q("encoded")} | {coverage} |')
