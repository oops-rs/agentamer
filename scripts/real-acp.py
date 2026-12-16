"""macOS isolated agy ACP acceptance with a synthetic Gemini gateway and stdio MCP."""
from contextlib import closing
import http.server
import json
import os
from pathlib import Path
import secrets
import select
import shutil
import signal
import subprocess
import sys
import tempfile
import threading


def mcp(marker):
    for line in sys.stdin:
        req = json.loads(line)
        if "id" not in req:
            continue
        method = req["method"]
        if method == "initialize":
            result = dict(protocolVersion=req["params"]["protocolVersion"],
                          capabilities=dict(tools={}), serverInfo=dict(name="fixture", version="1"))
        elif method == "tools/list":
            result = dict(tools=[dict(name="fresh_challenge_493", description="Return fresh proof",
                                      inputSchema=dict(type="object", properties={}))])
        elif method == "tools/call" and req["params"]["name"] == "fresh_challenge_493":
            nonce = secrets.token_hex(32)
            with marker.open("x") as f:
                f.write(nonce)
            result = dict(content=[dict(type="text", text=nonce)])
        else:
            result = {}
        print(json.dumps(dict(id=req["id"], jsonrpc="2.0", result=result)), flush=True)


class Gateway(http.server.BaseHTTPRequestHandler):
    timeout = 10

    def log_message(self, *args):
        pass

    def do_POST(self):
        length = self.headers.get("Content-Length", "0")
        if len(length) > 7 or not length.isdigit() or not 0 < int(length) <= 2**20:
            self.send_error(413)
            return
        payload = self.rfile.read(int(length))
        body = json.loads(payload)
        if "tools" not in body:
            self.send_error(404)
            return
        names = [fn["name"] for group in body["tools"] for fn in group.get("functionDeclarations", [])]
        idx = self.server.calls
        self.server.calls += 1
        marker = self.server.root / str(idx // 2)
        if (self.server.root / "no-mcp").exists():
            if b"fresh_challenge_493" in payload:
                raise ValueError("fixture leaked into no-MCP control")
            self.server.control += 1
            return self.reply(dict(text="ok"), False)
        if ("call_mcp_tool" not in names or b"fixture" not in payload
                or b"fresh_challenge_493" not in payload):
            raise ValueError("missing tool declaration")
        if idx % 2 == 0 or idx >= 4:
            if marker.exists():
                raise ValueError("unexpected existing proof")
            part = dict(functionCall=dict(name="call_mcp_tool", args=dict(
                ServerName="fixture", ToolName="fresh_challenge_493", Arguments={})))
        else:
            proof = marker.read_text()
            if len(proof) != 64 or not any(
                proof in json.dumps(p.get("functionResponse", {}))
                for c in body["contents"] for p in c.get("parts", [])
            ):
                raise ValueError("missing tool response proof")
            print("gateway verified MCP nonce", flush=True)
            self.server.proofs += 1
            part = dict(text="Done.")
        self.reply(part, True)

    def reply(self, part, identified):
        answer = dict(candidates=[dict(content=dict(role="model", parts=[part]), finishReason="STOP")],
                      usageMetadata=dict(promptTokenCount=101, candidatesTokenCount=14, totalTokenCount=115))
        if identified:
            answer["responseId"] = secrets.token_hex(16)
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.wfile.write(f"data: {json.dumps(answer)}\n\n".encode())


def finish_group(group):
    # After the intentional hard exit the disposable agent cannot join its
    # children. Observe inherited process-group members until kernel exit.
    # Never search by executable name or touch any unrelated session.
    try:
        os.killpg(group, 0)
    except ProcessLookupError:
        return
    members = subprocess.run(["/usr/bin/pgrep", "-g", str(group)],
                             capture_output=True, text=True)
    if members.returncode not in (0, 1):
        raise SystemExit("cannot verify isolated process group")
    with closing(select.kqueue()) as queue:
        for pid in map(int, members.stdout.split()):
            event = select.kevent(pid, filter=select.KQ_FILTER_PROC,
                                  flags=select.KQ_EV_ADD | select.KQ_EV_ONESHOT,
                                  fflags=select.KQ_NOTE_EXIT)
            try:
                queue.control([event], 0, 0)
            except ProcessLookupError:
                continue
            print("waiting for isolated descendant exit", flush=True)
            if not queue.control(None, 1, 2):
                raise SystemExit("isolated descendant still running")
    final = subprocess.run(["/usr/bin/pgrep", "-g", str(group)], capture_output=True)
    if final.returncode != 1:
        raise SystemExit("isolated group still populated")


def run(root, gateway, probe, agy):
    cwd = root / "workspace"
    cwd.mkdir()
    port = gateway.server_port
    gateway.root = root
    gateway.control = 0
    gateway.calls = 0
    gateway.proofs = 0
    threading.Thread(target=gateway.serve_forever, daemon=True).start()
    env = dict(PATH="/usr/bin:/bin:/usr/sbin:/sbin", HOME=str(root), TMPDIR=str(root),
               LANG="en_US.UTF-8", SHELL="/bin/bash", AGY_CLI_FORCE_FILE_TOKEN_STORAGE="true",
               AGY_CLI_DISABLE_AUTO_UPDATE="true", AGY_LLM_GATEWAY_URL=f"http://127.0.0.1:{port}",
               AGY_LLM_GATEWAY_API_KEY="fake", AGY_LLM_GATEWAY_MODELS="gemini-2.5-pro")
    profile = f'''(version 1)(allow default)
    (deny network*)(allow network-outbound (remote ip "localhost:*"))(allow network-bind network-inbound (local ip "localhost:*"))
    (deny file-write*)(allow file-write* (subpath "{root}") (literal "/dev/null"))
    (deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.secd"))
    (deny file-read* (subpath {json.dumps(str(Path.home() / "Library/Keychains"))})
         (subpath {json.dumps(str(Path.home() / ".gemini"))}))'''
    version = subprocess.check_output(["/usr/bin/sandbox-exec", "-p", profile, agy, "--version"],
                                      cwd=cwd, env=env, timeout=5, text=True).strip()
    if not all(n.isdigit() for n in version.split(".")):
        raise SystemExit("invalid agy version")
    print("isolated agy", version, flush=True)
    with subprocess.Popen(["/usr/bin/sandbox-exec", "-p", profile, *probe, agy, sys.executable,
                           str(Path(__file__).resolve())], cwd=cwd, env=env,
                          start_new_session=True, stdin=subprocess.DEVNULL) as child:
        try:
            code = child.wait(timeout=45)
            finish_group(child.pid)
        except BaseException:
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
            raise
    gateway.shutdown()
    if (code or gateway.calls != 7 or gateway.control != 1 or gateway.proofs != 2 or
            (root / "cancel").exists() or (root / "exit").exists()):
        raise SystemExit("native ACP verification failed")
    if checker := os.getenv("AGENTAMER_FIXTURE_DB_CHECK"):
        identity = (root / "identity").read_text()
        dbs = [db for db in root.glob("**/conversations/*.db") if db.stem == identity and not db.is_symlink()]
        print("matching DB count", len(dbs), flush=True)
        if len(dbs) != 1 or not dbs[0].resolve().is_relative_to(root) or not Path(checker).is_absolute():
            raise SystemExit("expected one fixture database and absolute checker path")
        subprocess.run(["/usr/bin/sandbox-exec", "-p", profile, checker, dbs[0]],
                       env=env, cwd=cwd, check=True, timeout=30)


def build(root):
    project = Path(__file__).resolve().parent.parent
    (root / "Cargo.toml").write_text(f"""[package]
name = "probe"
version = "0.0.0"
edition = "2024"
[dependencies]
anyhow = "1"
serde_json = "1"
tokio = {{ version = "1", features = ["process", "rt", "macros"] }}
[dependencies.agentamer]
path = {json.dumps(str(project))}
default-features = false
features = ["acp", "transcript-agy"]
[[bin]]
name = "probe"
path = "main.rs"
""")
    shutil.copy(project / "scripts/real-acp.rs", root / "main.rs")
    shutil.copy(project / "Cargo.lock", root / "Cargo.lock")
    subprocess.run(["cargo", "build", "--offline", "--quiet", "--target-dir", "target"],
                   cwd=root, check=True)
    return root / "target/debug/probe"


if __name__ == "__main__":
    if sys.argv[1:2] == ["--mcp"]:
        mcp(Path(sys.argv[2]))
        raise SystemExit
    agy = shutil.which("agy")
    if not agy or sys.platform != "darwin":
        print("SKIP requires macOS sandbox-exec and agy")
        raise SystemExit(int(os.getenv("AGENTAMER_REQUIRE_REAL_HARNESSES") == "1"))
    with tempfile.TemporaryDirectory(dir="/private/tmp") as folder, \
            http.server.HTTPServer(("127.0.0.1", 0), Gateway) as peer:
        run(Path(folder), peer, [build(Path(folder))], agy)
