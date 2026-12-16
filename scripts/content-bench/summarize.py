"""Check balanced samples and print latency medians, p95, logical input and RSS."""
import collections
import csv
import gzip
import math
import statistics
import sys

groups = collections.defaultdict(list)
with (gzip.open if sys.argv[1].endswith(".gz") else open)(sys.argv[1], "rt") as stream:
    for r in csv.DictReader(stream):
        key = r["format"], r["mode"], r["width"], r["op"], r["build"]
        groups[key].append(r)

print("format mode width op build p50_us p95_us read_bytes peak_KiB")
for key, rows in groups.items():
    reps = 51 if key[3] in ("idle", "append", "reset") else 21
    if [(int(r["pass"]), int(r["index"])) for r in rows] != [
            (i, j) for i in range(2) for j in range(reps)]:
        sys.exit(f"unbalanced samples for {key}")
    t = sorted(int(r["ns"])/1000 for r in rows)
    print(*key, round(statistics.median(t), 2), round(t[math.ceil(len(t)*0.95)-1], 2),
          max(int(r["bytes"]) for r in rows), max(int(r["rss"]) for r in rows)//1024)
