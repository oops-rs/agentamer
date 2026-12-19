"""Repeat the populated case with two distinct probe builds per revision."""
import csv
import os
from pathlib import Path
import subprocess
import sys
import tempfile

os.environ["COMPARE_H5"] = "1"
sys.path.insert(0, str(Path(__file__).resolve().parents[1]/"h41"))
# h41/run.py imports fixture from the outer run module.
import importlib.util
spec = importlib.util.spec_from_file_location("matched",Path(sys.path[0])/"run.py")
matched = importlib.util.module_from_spec(spec)
spec.loader.exec_module(matched)

with tempfile.TemporaryDirectory() as tmp:
    tmp = Path(tmp)
    os.environ.update(HOME=str(tmp), CARGO_NET_OFFLINE="true", RUSTC_WRAPPER="",
                      CARGO_TARGET_DIR=str(tmp/"target"))
    fixture = tmp/"fixture"
    matched.fixture(fixture, 100005)
    programs = [matched.build(tmp, name, rev) for name, rev in [
        ("baseline", matched.BASE), ("candidate", sys.argv[1]),
        ("candidate2", matched.BASE), ("baseline2", sys.argv[1])]]
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["round","binary","iteration","channel","ns","cpu_us","hash"])
    expected = {}
    for k in range(8):
        for i in (range(4) if k%2==0 else reversed(range(4))):
            result=subprocess.check_output([programs[i],fixture,"100000","populated","lazy"],text=True)
            for line in result.splitlines():
                row=line.split(",")
                assert expected.setdefault(tuple(row[3:5]),row[16])==row[16]
                writer.writerow([k,i,*row[3:7],row[16]])
            sys.stdout.flush()
