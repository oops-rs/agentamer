"""macOS only. Supply the built codex_duplex example and the Codex executable."""
import http.server
import json
import os
from pathlib import Path
import runpy
import signal
import subprocess
import sys
import tempfile
import threading
import time

events = runpy.run_path(str(Path(__file__).resolve().parents[1] / "real-transcripts.py"))["codex"]


def alive(group):
    try:
        os.killpg(group, 0)
        return True
    except ProcessLookupError:
        return False


def run_group(command, env, cwd, timeout):
    proc = subprocess.Popen(command, env=env, cwd=cwd, start_new_session=True)
    try:
        if proc.wait(timeout):
            raise RuntimeError("fixture process failed")
        if alive(proc.pid):
            raise RuntimeError("fixture left same-group children")
    finally:
        try:
            os.killpg(proc.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        proc.wait(timeout=5)
        deadline = time.monotonic() + 5
        while alive(proc.pid):
            if time.monotonic() >= deadline:
                raise RuntimeError("fixture group still alive")
            time.sleep(0.02)


def valid_input(items, n):
    markers = [(item.get("role"), part.get("text"))
               for item in items if isinstance(item, dict)
               for part in item.get("content") or [] if isinstance(part, dict)
               and part.get("text") in ("H7Q1", "H7A1", "H7Q2", "H7A2", "H7Q3", "H7Q4")]
    expected = [("user", "H7Q1"), ("assistant", "H7A1"), ("user", "H7Q2"),
                ("assistant", "H7A2"), ("user", "H7Q3"), ("user", "H7Q4")]
    print("synthetic markers", markers, flush=True)
    return markers == expected[:(1, 3, 5, 6)[n - 1]]



class Model(http.server.BaseHTTPRequestHandler):
    timeout = 10

    def log_message(self, *_):
        pass

    def do_POST(self):
        size = int(self.headers.get("Content-Length", "0"))
        if self.path.split("?")[0] != "/v1/responses" or not 0 < size <= 2**20:
            self.send_error(404)
            return
        data = json.loads(self.rfile.read(size))
        n = len(self.server.calls) + 1
        if n > 4 or not valid_input(data.get("input") or [], n):
            self.server.unexpected += 1
            self.send_error(400)
            return
        self.server.calls.append(n)
        if n >= 3:
            (self.server.work / f"arrived-{n}").touch()
            self.server.release.wait(35)
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in events():
            wire = json.dumps(event).replace('"ok"', f'"H7A{n}"')
            wire = wire.replace("msg_1", f"msg_{n}").replace("resp_1", f"resp_{n}")
            self.wfile.write(f"event: {event['type']}\ndata: {wire}\n\n".encode())


def main(example, codex):
    with tempfile.TemporaryDirectory(dir="/private/tmp") as tmp, \
            http.server.ThreadingHTTPServer(("127.0.0.1", 0), Model) as server:
        root = Path(tmp)
        home = root / "provider"
        home.mkdir()
        server.work = root / "workspace"
        server.work.mkdir()
        server.release = threading.Event()
        server.calls = []
        server.unexpected = 0
        (home / "config.toml").write_text(f"""model_provider="fixture"
model="gpt-5"
cli_auth_credentials_store="ephemeral"
check_for_update_on_startup=false
[analytics]
enabled=false
[features]
shell_tool=false
[model_providers.fixture]
name="Synthetic"
base_url="http://127.0.0.1:{server.server_port}/v1"
wire_api="responses"
request_max_retries=0
stream_max_retries=0
""")
        profile = f"""(version 1)(allow default)(deny network*)
        (allow network-outbound (remote ip "localhost:*"))
        (allow network-bind network-inbound (local ip "localhost:*"))
        (deny file-write*)(allow file-write* (subpath "{root}") (literal "/dev/null"))
        (deny file-read* (regex #"^/Users/[^/]+/(\\.codex|\\.claude|\\.senate|\\.aws|\\.ssh|Library/Keychains|\\.config|\\.gemini)(/|$)"))
        (deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.secd"))"""
        env = dict(HOME=tmp, CODEX_HOME=str(home), TMPDIR=tmp, PATH="/usr/bin:/bin:/usr/sbin:/sbin",
                   XDG_CONFIG_HOME=tmp, SHELL="/bin/sh", LANG="en_US.UTF-8",
                   H7_SANDBOX_BINARY=str(Path(codex).resolve(strict=True)))
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            run_group(["/usr/bin/sandbox-exec", "-p", profile, str(Path(example).resolve(strict=True))],
                      env=env, cwd=server.work, timeout=190)
            if server.calls != [1, 2, 3, 4] or server.unexpected:
                raise RuntimeError("unexpected synthetic request sequence")
            print("synthetic requests", server.calls, "resume context verified")
        finally:
            server.release.set()
            server.shutdown()


if __name__ == "__main__":
    main(*sys.argv[1:])
