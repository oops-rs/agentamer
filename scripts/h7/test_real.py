"""Run with python3 -I scripts/h7/test_real.py on macOS."""
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import unittest

probe = runpy.run_path(str(Path(__file__).with_name("real.py")))


class Fixture(unittest.TestCase):
    def test_roles_and_order(self):
        rows = [{"role": who, "content": [{"text": text}]} for who, text in
                [("user", "H7Q1"), ("assistant", "H7A1"), ("user", "H7Q2")]]
        valid = probe["valid_input"]
        self.assertTrue(valid(rows, 2))
        self.assertFalse(valid(rows[::-1], 2))
        self.assertFalse(valid(rows[1:], 2))
        rows[1]["role"] = "user"
        self.assertFalse(valid(rows, 2))

    def test_timeout_reaps_group(self):
        with tempfile.TemporaryDirectory() as root:
            code = """import subprocess, time, os
child = subprocess.Popen(['/bin/sleep', '10'])
with open('group', 'w') as f:
    print(os.getpgrp(), file=f)
time.sleep(10)
"""
            with self.assertRaises(subprocess.TimeoutExpired):
                probe["run_group"]([sys.executable, "-I", "-c", code], {}, root, 1)
            self.assertFalse(probe["alive"](int(Path(root, "group").read_text())))


if __name__ == "__main__":
    unittest.main()
