"""Render raw run.json files as Markdown."""
import json
import sys

for path in sys.argv[1:]:
    report = json.load(open(path))
    print(f"\n### {path.split('/')[-1]}\n")
    print(f"Source tree `{report['source_tree']}` on {report['platform']} with {report['rustc']}.\n")
    print("| Steps | Source | Operation | Logical B | Read B | Calls | Allocs | Requested B | Peak Δ B | CPU ms | RSS MB | p50 ms | p95 ms |")
    print("|---:|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|")
    for row in report["rows"]:
        c = row["counters"]
        logical = "—" if c["reset"] else c["logical"]
        status = " (reset)" if c["reset"] else ""
        print(f"| {row['steps']} | {row['runtime']} | {row['op']}{status} | {logical} | "
              f"{c['bytes']} | {c['reads']} | {c['allocations']} | {c['requested']} | "
              f"{c['peak_delta']} | {row['cpu_us']/1e3:.3f} | {row['rss']/1e6:.2f} | "
              f"{row['p50_ns']/1e6:.3f} | {row['p95_ns']/1e6:.3f} |")
