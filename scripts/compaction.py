"""Real, isolated CLI compaction with loopback-only synthetic model replies."""
import http.server
import json
from pathlib import Path
import runpy
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import uuid

driver = runpy.run_path(str(Path(__file__).with_name("real-transcripts.py")))


class Peer(driver["Peer"]):
    def do_POST(self):
        route = self.path.split("?")[0]
        if route not in ("/v1/messages", "/v1/responses"):
            self.send_error(404)
            return
        length = int(self.headers.get("Content-Length", "0"))
        if length > 1024**2:
            self.send_error(413)
            return
        self.rfile.read(length)
        self.server.calls += 1
        n = self.server.calls
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        events = driver["codex"]() if route == "/v1/responses" else driver["claude"](n + 1)
        for event in events:
            data = json.dumps(event).replace("resp_1", f"resp_{n}").replace("msg_1", f"msg_{n}")
            self.wfile.write(f"event: {event['type']}\ndata: {data}\n\n".encode())


def app_server(command, cwd, env):
    with subprocess.Popen(command + ["app-server"], cwd=cwd, env=env, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as child:
        def send(method, params, seq=None):
            req = dict(method=method, params=params)
            if seq:
                req.update(id=seq)
            child.stdin.write((json.dumps(req) + "\n").encode())
            child.stdin.flush()
            if seq:
                for line in child.stdout:
                    msg = json.loads(line)
                    if msg.get("id") == seq:
                        if "error" in msg:
                            raise RuntimeError(method + " rejected")
                        return msg["result"]
                raise RuntimeError("premature EOF")

        send("initialize", {"clientInfo": {"name": "test", "version": "1"}}, 1)
        send("initialized", {})
        identity = send("thread/start", dict(cwd=str(cwd), approvalPolicy="never", sandbox="read-only"), 2)["thread"]["id"]
        for n in range(5):
            params = dict(threadId=identity)
            if n % 2:
                send("thread/compact/start", params, 3 + n)
            else:
                params.update(input=[dict(type="text", text="Reply ok")])
                send("turn/start", params, 3 + n)
            for line in child.stdout:
                msg = json.loads(line)
                if msg.get("method") == "turn/completed":
                    if msg["params"]["turn"]["status"] != "completed":
                        raise RuntimeError("turn failed")
                    break
            else:
                raise RuntimeError("missing turn completion")
        child.stdin.close()
        if child.wait(timeout=10):
            raise RuntimeError("app-server failed")
        return identity


def probe(runtime, root, server, verifier):
    executable = shutil.which(runtime)
    if not executable:
        raise SystemExit(runtime+" absent")
    server.calls = 0
    root.mkdir()
    cwd = root / "project"
    cwd.mkdir()
    port = server.server_port
    url = f"http://127.0.0.1:{port}"

    def home_path(path):
        return json.dumps(str(Path.home() / path))

    profile = f'''(version 1)(allow default)
    (deny network*)(allow network-outbound (remote ip "localhost:{port}"))
    (deny file-write*)(allow file-write* (subpath "{root}") (literal "/dev/null"))
    (deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.secd"))
    (deny file-read* (subpath {home_path("Library/Keychains")})
         (subpath {home_path(".codex")}) (subpath {home_path(".claude")})
         (subpath {home_path(".gemini")}) (literal {home_path(".claude.json")}))'''
    env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(root), TMPDIR=str(root),
               XDG_CONFIG_HOME=str(root / "config"), SHELL="/bin/sh")
    if runtime == "codex":
        home = root / ".codex"
        home.mkdir()
        env.update(CODEX_HOME=str(home))
        (home / "config.toml").write_text(f"""model_provider="fixture"
model="gpt-5"
[analytics]
enabled=false
[model_providers.fixture]
name="Synthetic"
base_url="{url}/v1"
wire_api="responses"
request_max_retries=0
stream_max_retries=0
""")
        identity = app_server(["/usr/bin/sandbox-exec", "-p", profile, executable], cwd, env)
        files = list(home.glob("sessions/**/rollout-*.jsonl"))
    else:
        env.update(CLAUDE_CONFIG_DIR=str(root / ".claude"), ANTHROPIC_BASE_URL=url,
                   ANTHROPIC_API_KEY="synthetic", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
        identity = str(uuid.uuid4())
        for n in range(5):
            args = ["-p", "/compact" if n % 2 else "Reply ok",
                    "--session-id" if n == 0 else "--resume", identity,
                    "--model", "claude-sonnet-4-6", "--bare", "--tools", "", "--strict-mcp-config"]
            result = subprocess.run(["/usr/bin/sandbox-exec", "-p", profile, executable, *args],
                                    cwd=cwd, env=env, stdin=subprocess.DEVNULL,
                                    capture_output=True, timeout=20)
            if result.returncode:
                raise SystemExit("Claude compaction command failed")
        files = list(root.glob(".claude/projects/*/*.jsonl"))
    if len(files) != 1 or files[0].is_symlink() or not files[0].resolve().is_relative_to(root):
        raise SystemExit("expected one isolated regular file")
    rows = [json.loads(line) for line in files[0].read_text().splitlines()]
    if runtime == "codex":
        markers = sum(r["type"] == "compacted" for r in rows)
        echoes = sum(r.get("payload", {}).get("type") == "context_compacted" for r in rows)
    else:
        markers = sum(r.get("subtype") == "compact_boundary" for r in rows)
        echoes = sum(r.get("isCompactSummary") is True for r in rows)
    print(runtime, "calls", server.calls, "markers", markers, "secondary", echoes, flush=True)
    if markers != 2 or (runtime == "claude" and echoes != 2):
        raise SystemExit("two compactions required")
    for n in range(1, 5):
        subprocess.run([verifier, runtime, files[0], identity, root / "cursor", str(n)], check=True)


def build(folder):
    project = Path(__file__).resolve().parent.parent
    (folder / "Cargo.toml").write_text(f"""[package]
name = "compact-check"
version = "0.0.0"
edition = "2024"
[dependencies]
serde_json = "1"
[dependencies.agentamer]
path = {json.dumps(str(project))}
default-features = false
features = ["transcript-codex", "transcript-claude"]
[[bin]]
name = "compact-check"
path = "main.rs"
""")
    shutil.copy(project / "scripts/compaction.rs", folder / "main.rs")
    shutil.copy(project / "Cargo.lock", folder / "Cargo.lock")
    subprocess.run(["cargo", "build", "--offline", "--quiet", "--target-dir", "target"],
                   cwd=folder, check=True)
    return folder / "target/debug/compact-check"


def timeout(*_):
    raise TimeoutError("compaction timeout")


if __name__=="__main__":
    if sys.platform != "darwin":
        raise SystemExit("requires macOS sandbox-exec")
    signal.signal(signal.SIGALRM, timeout)
    with tempfile.TemporaryDirectory(dir="/private/tmp") as path, http.server.HTTPServer(("127.0.0.1", 0), Peer) as peer:
        threading.Thread(target=peer.serve_forever, daemon=True).start()
        verifier = build(Path(path))
        signal.alarm(60)
        for name in sys.argv[1:] or ["codex", "claude"]:
            if name not in ("codex", "claude"):
                raise SystemExit("choose codex or claude")
            probe(name, Path(path)/name, peer, verifier)
        peer.shutdown()
