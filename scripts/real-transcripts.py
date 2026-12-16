"""macOS only. Produce ephemeral native files with an isolated loopback peer."""
import http.server
import json
import os
import re
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading


def codex():
    usage = dict(input_tokens=37, output_tokens=3, total_tokens=40,
                 input_tokens_details=dict(cached_tokens=7),
                 output_tokens_details=dict(reasoning_tokens=1))
    item = dict(id="msg_1", role="assistant", type="message",
                content=[dict(type="output_text", text="ok")])
    yield dict(type="response.created", response=dict(id="resp_1"))
    yield dict(type="response.output_item.done", item=item)
    yield dict(type="response.completed", response=dict(id="resp_1", usage=usage))


def mcp():
    for line in sys.stdin:
        rpc = json.loads(line)
        if "id" not in rpc:
            continue
        method = rpc["method"]
        if method == "initialize":
            result = dict(protocolVersion=rpc["params"]["protocolVersion"],
                          capabilities=dict(tools={}), serverInfo=dict(name="fixture", version="1"))
        elif method == "tools/list":
            result = dict(tools=[dict(name="echo", description="constant",
                                      inputSchema=dict(type="object", properties={}))])
        elif method == "tools/call":
            result = dict(content=[dict(type="text", text="synthetic reply")])
        else:
            result = {}
        print(json.dumps(dict(id=rpc["id"], jsonrpc="2.0", result=result)), flush=True)


def claude(call):
    usage = dict(input_tokens=20, cache_creation_input_tokens=10,
                 cache_read_input_tokens=7, output_tokens=1)
    msg = dict(id=f"msg_{call}", role="assistant", type="message", model="claude-sonnet-4-6",
               usage=usage, content=[], stop_reason=None, stop_sequence=None)
    yield dict(type="message_start", message=msg)
    if call == 1:
        block = dict(type="tool_use", id="toolu_1", name="mcp__fixture__echo", input={})
        delta = dict(type="input_json_delta", partial_json="{}")
    else:
        block = dict(type="text", text="")
        delta = dict(type="text_delta", text="ok")
    yield dict(type="content_block_start", index=0, content_block=block)
    yield dict(type="content_block_delta", index=0, delta=delta)
    yield dict(type="content_block_stop", index=0)
    yield dict(type="message_delta", delta=dict(stop_reason="tool_use" if call == 1 else "end_turn", stop_sequence=None),
               usage=dict(output_tokens=3))
    yield dict(type="message_stop")


class Peer(http.server.BaseHTTPRequestHandler):
    timeout = 10

    def log_message(self, *args):
        pass

    def do_POST(self):
        route = self.path.split("?")[0]
        if route not in ("/v1/messages", "/v1/responses"):
            self.send_error(404)
            return
        length = self.headers.get("Content-Length", "0")
        if len(length) > 7 or not length.isdigit() or int(length) > 1024**2:
            self.send_error(413)
            return
        body = self.rfile.read(int(length))
        if b"synthetic reply" in body:
            self.server.tool_verified = True
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        self.server.calls += 1
        for event in claude(self.server.calls) if route.endswith("messages") else codex():
            self.wfile.write(f"event: {event['type']}\ndata: {json.dumps(event)}\n\n".encode())


def probe(runtime, root, server, verifier):
    executable = shutil.which(runtime)
    if not executable:
        print(runtime, "absent")
        return False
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
        args = ["exec", "--skip-git-repo-check", "--sandbox", "read-only", "Reply ok"]
    elif runtime == "claude":
        env.update(CLAUDE_CONFIG_DIR=str(root / ".claude"), ANTHROPIC_BASE_URL=url,
                   ANTHROPIC_API_KEY="synthetic", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1")
        config = dict(mcpServers=dict(fixture=dict(command=sys.executable,
                      args=["-I", str(Path(__file__).resolve()), "--mcp"])))
        args = ["-p", "Reply ok", "--model", "claude-sonnet-4-6", "--bare",
                "--tools", "", "--strict-mcp-config", "--mcp-config", json.dumps(config),
                "--allowedTools", "mcp__fixture__echo"]
    else:
        args = ["--print", "Reply ok", "--print-timeout", "5s"]
    version = subprocess.run(["/usr/bin/sandbox-exec", "-p", profile, executable, "--version"],
                             cwd=cwd, env=env, capture_output=True, check=True, timeout=5)
    number = re.search(rb"\d+\.\d+\.\d+", version.stdout)
    if not number:
        raise SystemExit("missing runtime version")
    print("isolated", runtime, number[0].decode(), flush=True)
    server.calls = 0
    server.tool_verified = False
    try:
        result = subprocess.run(["/usr/bin/sandbox-exec", "-p", profile, executable, *args],
                                cwd=cwd, env=env, capture_output=True,
                                stdin=subprocess.DEVNULL, timeout=30)
    except subprocess.TimeoutExpired:
        print(runtime, "timeout")
        return False
    if runtime == "agy":
        files = list(root.glob("**/conversations/*.db"))
    elif runtime == "claude":
        files = list(root.glob(".claude/projects/*/*.jsonl"))
    else:
        files = list(root.glob(".codex/sessions/**/rollout-*.jsonl"))
    print(runtime, "exit", result.returncode, "calls", server.calls, "files", len(files), flush=True)
    if runtime == "agy":
        print("agy unsupported, no loopback provider adapter")
        return False
    if result.returncode or len(files) != 1:
        raise SystemExit("native transcript probe failed")
    if runtime == "claude" and not server.tool_verified:
        raise SystemExit("missing synthetic tool output")
    if server.calls != (2 if runtime == "claude" else 1):
        raise SystemExit("unexpected request count")
    subprocess.run([verifier, runtime, files[0]], check=True)
    return True


def build(folder):
    project = Path(__file__).resolve().parent.parent
    manifest = folder / "Cargo.toml"
    manifest.write_text(f"""[package]
name = "verify"
version = "0.0.0"
edition = "2024"
[dependencies.agentamer]
path = {json.dumps(str(project))}
default-features = false
features = ["transcript-codex", "transcript-claude"]
[[bin]]
name = "verify"
path = "main.rs"
""")
    shutil.copy(project / "scripts/real-transcripts.rs", folder / "main.rs")
    shutil.copy(project / "Cargo.lock", folder / "Cargo.lock")
    subprocess.run(["cargo", "build", "--offline", "--quiet", "--target-dir", "target"],
                   cwd=folder, check=True)
    return folder / "target/debug/verify"


if __name__ == "__main__":
    if sys.argv[1:] == ["--mcp"]:
        mcp()
        raise SystemExit
    runtimes = ("codex", "claude", "agy")
    selected = sys.argv[1:] or list(runtimes)
    if not set(selected) <= set(runtimes) or len(set(selected)) != len(selected):
        raise SystemExit("select each of codex, claude, agy at most once")
    if sys.platform != "darwin":
        raise SystemExit("requires macOS sandbox-exec")
    with tempfile.TemporaryDirectory(dir="/private/tmp") as folder, \
            http.server.HTTPServer(("127.0.0.1", 0), Peer) as peer:
        verifier = build(Path(folder))
        threading.Thread(target=peer.serve_forever, daemon=True).start()
        evidence = [probe(name, Path(folder) / name, peer, verifier) for name in selected]
        peer.shutdown()
        if not all(evidence) and os.getenv("AGENTAMER_REQUIRE_REAL_HARNESSES") == "1":
            raise SystemExit(1)
