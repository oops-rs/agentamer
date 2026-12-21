"""macOS only. Supply the built codex_duplex example and the Codex executable."""
import http.server
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import threading

events = runpy.run_path(str(Path(__file__).resolve().parents[1] / "real-transcripts.py"))["codex"]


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
        body = json.dumps(data["input"])
        n = len(self.server.calls) + 1
        if f"H7Q{n}" not in body or n > 4:
            self.server.unexpected += 1
            self.send_error(400)
            return
        self.server.calls.append(n)
        if n == 2:
            assert "H7Q1" in body and "H7A1" in body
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
            subprocess.run(["/usr/bin/sandbox-exec", "-p", profile, str(Path(example).resolve(strict=True))],
                           env=env, cwd=server.work, timeout=190, check=True)
            assert server.calls == [1, 2, 3, 4] and not server.unexpected
            print("synthetic requests", server.calls, "resume context verified")
        finally:
            server.release.set()
            server.shutdown()


if __name__ == "__main__":
    main(*sys.argv[1:])
