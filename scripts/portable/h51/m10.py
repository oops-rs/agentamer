"""Normalize only the pinned, synthetic Senate export into M10 fixture v1 JSONL."""
import hashlib
import json
from pathlib import Path
import sys

inventory = json.loads((Path(__file__).resolve().parents[3] /
                        "docs/portable/h51/inventory.json").read_text())
root = Path(sys.argv[1])
files = {name: (root / name).read_bytes() for name in inventory}
if any(hashlib.sha256(blob).hexdigest() != inventory[name] for name, blob in files.items()):
    raise SystemExit("synthetic fixture digest mismatch")
for name, blob in files.items():
    if not name.endswith("/expected.json"):
        continue
    case = json.loads(blob)
    for step, obs in enumerate(case["steps"]):
        source = str(Path(name).parent / obs["source"])
        print(json.dumps(dict(schema="m10-fixture-v1", case=Path(name).parent.name,
                              runtime=case["harness"], session=case["session_id"], step=step,
                              operation=obs["op"], source=source, sha256=inventory[source],
                              state=obs["native"]["state"], watch=obs["native"]["watch"],
                              documents=obs["search"]["native_documents"],
                              usage=obs["search"]["native_usage_points"]),
                         ensure_ascii=False, sort_keys=True, separators=(",", ":")))
