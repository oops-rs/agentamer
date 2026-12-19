"""Report warm samples per phase, keeping initial operations in raw CSV."""
import csv
import math
import os
import sys
from collections import defaultdict

cells = defaultdict(list)
for row in csv.DictReader(open(sys.argv[1])):
    cells[row["turns"], row["case"], row["channel"], row["mode"]].append(row)

assert len(cells) == (84 if os.getenv("COMPARE_H5") == "1" else 92)
print("| Turns | Case | Format | Path | Update ms p50/p95 | Plan ms p50/p95 | CPU ms | Calls | Alloc MB | Retained KB | Live MB | Peak MB | Read B | Wire B | Items |")
print("|---:|---|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
for (n, case, channel, mode), rows in sorted(cells.items(), key=lambda k: (int(k[0][0]), *k[0][1:])):
    warm = [r for r in rows if r["iteration"] != "0"]
    assert len(rows) == 24 and len(warm) == 20

    def q(key, p=.5):
        return sorted(int(r[key]) for r in warm)[math.ceil(len(warm) * p)-1]

    def times(key):
        return "/".join(f"{q(key, p)/1e6:.4f}" for p in (.5, .95))

    peak = max(int(r["peak_rss"]) for r in rows)
    print(f'| {n} | {case} | {channel} | {mode} | {times("update_ns")} | '
          f'{times("plan_ns")} | {q("cpu_us")/1000:.3f} | {q("calls")} | '
          f'{q("allocated")/1e6:.3f} | {q("retained")/1000:.2f} | '
          f'{q("index_process_live")/1e6:.2f} | {peak/1e6:.2f} | '
          f'{q("logical")} | {q("wire")} | {q("selected")} |')
