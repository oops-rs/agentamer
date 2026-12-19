"""macOS only. Synthetic, sandboxed H5 consumer. No endpoint arguments."""
import collections
import http.server
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import signal
import subprocess
import tempfile
import threading
import uuid

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
FIXTURE = runpy.run_path(str(ROOT / "scripts/real-transcripts.py"))
ROUTE = ("codex", "claude", "agy", "codex", "agy", "claude", "codex")
KINDS = ("codex", "claude", "agy")
MARK = re.compile(r"H5[QA][0-9]{3}")


def question(n):
    return f"H5Q{n:03} 只读 🧭"


def answer(n):
    return f"H5A{n:03} verified"


class Peer(http.server.BaseHTTPRequestHandler):
    timeout = 10

    def log_message(self, *_):
        pass

    def do_POST(self):
        size = int(self.headers.get("Content-Length", "0"))
        if not 0 < size <= 2**20:
            self.send_error(413)
            return
        data = json.loads(self.rfile.read(size))
        kind, n = self.server.active
        field = {"codex": "input", "claude": "messages", "agy": "contents"}[kind]
        if kind == "agy" and "tools" not in data:
            self.server.rejected += 1
            self.send_error(404)
            return
        if field not in data:
            self.send_error(404)
            return
        body = json.dumps(data[field], ensure_ascii=False)
        marks = MARK.findall(body)
        if f"H5Q{n:03}" not in marks:
            self.server.aux += 1
            self.send_error(404)
            return
        if n == 99:
            assert marks == ["H5Q099"]
            self.server.interrupted.append(marks)
            self.server.arrived.set()
            self.server.release.wait(15)
            self.close_connection = True
            return
        self.server.calls.append((n, marks))
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        if kind == "agy":
            result = dict(candidates=[dict(content=dict(role="model", parts=[dict(text=answer(n))]),
                                           finishReason="STOP")],
                          usageMetadata=dict(promptTokenCount=12, candidatesTokenCount=3,
                                             totalTokenCount=15), responseId=uuid.uuid4().hex)
            self.wfile.write(f"data: {json.dumps(result)}\n\n".encode())
            return
        events = FIXTURE["codex"]() if kind == "codex" else FIXTURE["claude"](n+1)
        for evt in events:
            wire = json.dumps(evt).replace('"ok"', json.dumps(answer(n)))
            wire = wire.replace("msg_1", f"msg_{n}").replace("resp_1", f"resp_{n}")
            self.wfile.write(f"event: {evt['type']}\ndata: {wire}\n\n".encode())


def isolated(root, kind, port):
    root.mkdir(exist_ok=True)
    cwd = root / "project"
    cwd.mkdir(exist_ok=True)
    url = f"http://127.0.0.1:{port}"
    env = dict(HOME=str(root), PATH="/usr/bin:/bin:/usr/sbin:/sbin", TMPDIR=str(root),
               LANG="en_US.UTF-8", SHELL="/bin/sh", XDG_CONFIG_HOME=str(root/"config"))
    net = f'(allow network-outbound (remote ip "localhost:{port}"))'
    if kind == "codex":
        home = root / ".codex"
        home.mkdir(exist_ok=True)
        env["CODEX_HOME"] = str(home)
        (home / "config.toml").write_text(f"""model_provider="fixture"
model="gpt-5"
cli_auth_credentials_store="file"
check_for_update_on_startup=false
[analytics]
enabled=false
[model_providers.fixture]
name="Synthetic"
base_url="{url}/v1"
wire_api="responses"
request_max_retries=0
stream_max_retries=0
""")
    elif kind == "claude":
        env.update(CLAUDE_CONFIG_DIR=str(root/".claude"), ANTHROPIC_BASE_URL=url,
                   ANTHROPIC_API_KEY="synthetic", CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC="1",
                   DISABLE_AUTOUPDATER="1")
    else:
        env.update(AGY_CLI_FORCE_FILE_TOKEN_STORAGE="true", AGY_CLI_DISABLE_AUTO_UPDATE="true",
                   AGY_LLM_GATEWAY_URL=url, AGY_LLM_GATEWAY_API_KEY="fake",
                   AGY_LLM_GATEWAY_MODELS="gemini-2.5-pro")
        # agy spawns a private language server on a dynamic loopback port.
        net = ('(allow network-outbound (remote ip "localhost:*"))'
               '(allow network-bind network-inbound (local ip "localhost:*"))')
    protected = " ".join(f'(subpath {json.dumps(str(Path.home()/p))})'
                         for p in (".claude", ".claude.json", ".codex", ".gemini",
                                   ".senate", "Library/Keychains"))
    profile = f'''(version 1)(allow default)(deny network*){net}
    (deny file-write*)(allow file-write* (subpath {json.dumps(str(root))}) (literal "/dev/null"))
    (deny mach-lookup (global-name "com.apple.securityd") (global-name "com.apple.secd"))
    (deny file-read* {protected})'''
    return ["/usr/bin/sandbox-exec", "-p", profile], dict(cwd=cwd, env=env)


def child(cmd, options, data=None):
    with subprocess.Popen(cmd, **options, stdin=-1, stdout=-1, stderr=-1, start_new_session=True) as p:
        try:
            out, err = p.communicate(data, timeout=45)
            if p.returncode:
                raise RuntimeError(f"fixture exit {p.returncode}: {err[-450:]!r}")
            return out
        finally:
            if p.poll() is None:
                os.killpg(p.pid, signal.SIGKILL)


def codex(cmd, options, previous, frame, injected, interrupt=None):
    with subprocess.Popen([*cmd, "app-server"], **options, stdin=-1, stdout=-1,
                          stderr=subprocess.DEVNULL, start_new_session=True) as p:
        terminal = []

        def rpc(method, params, seq=None):
            msg = dict(method=method, params=params)
            if seq:
                msg["id"] = seq
            p.stdin.write((json.dumps(msg)+"\n").encode())
            p.stdin.flush()
            if seq:
                for line in p.stdout:
                    notice = json.loads(line)
                    if notice.get("method") == "turn/completed":
                        terminal.append(notice)
                    if notice.get("id") == seq:
                        if "error" in notice:
                            raise RuntimeError((method, notice["error"]["code"]))
                        return notice["result"]
                raise RuntimeError("missing reply")

        def expired(*_):
            raise TimeoutError("app-server")

        old = signal.signal(signal.SIGALRM, expired)
        signal.alarm(45)
        try:
            rpc("initialize", {"clientInfo": {"name": "fixture", "version": "1"}}, 1)
            rpc("initialized", {})
            args = dict(cwd=str(options["cwd"]), sandbox="read-only", approvalPolicy="untrusted")
            thread = (rpc("thread/resume", dict(threadId=previous, **args), 2) if previous
                      else rpc("thread/start", args, 2))["thread"]
            identity = thread["id"]
            assert not previous or identity == previous
            if frame["items"]:
                rpc("thread/inject_items", dict(threadId=identity, items=frame["items"]), 3)
                injected()
            started = rpc("turn/start", dict(threadId=identity, input=[dict(type="text", text=frame["prompt"])]), 4)
            if interrupt:
                assert interrupt.arrived.wait(10)
                rpc("turn/interrupt", dict(threadId=identity, turnId=started["turn"]["id"]), 6)
            while True:
                event = terminal.pop(0) if terminal else json.loads(p.stdout.readline())
                if event.get("method") == "turn/completed":
                    assert event["params"]["turn"]["status"] == ("interrupted" if interrupt else "completed")
                    break

            turns = rpc("thread/read", dict(threadId=identity, includeTurns=True), 5)["thread"]["turns"]
            visible = MARK.findall(json.dumps(turns))
            p.stdin.close()
            assert p.wait(timeout=10) == 0
            return identity, visible
        finally:
            signal.alarm(0)
            signal.signal(signal.SIGALRM, old)
            if p.poll() is None:
                os.killpg(p.pid, signal.SIGKILL)


def session(tmp, exe, server):
    timeline, states, ids = [], {}, {}
    server.calls, server.aux, server.rejected = [], 0, 0
    last = {}
    for n, kind in enumerate(ROUTE, 1):
        root = tmp / kind
        sandbox, options = isolated(root, kind, server.server_port)
        binary = shutil.which(kind)
        assert binary
        previous = ids.get(kind)
        if not previous:
            version = child([*sandbox, binary, "--version"], options)
            print(kind, re.search(rb"[0-9]+\.[0-9]+\.[0-9]+", version)[0].decode(), flush=True)
        server.active = kind, n

        def host(step, **kw):
            request = dict(step=step, n=n, instance=KINDS.index(kind)+1, receipt=states.get(kind), **kw)
            result = json.loads(child([*sandbox, exe], options, json.dumps(request).encode()))
            if "receipt" in result:
                states[kind] = result["receipt"]
                (root/"receipt").write_text(json.dumps(states[kind]))
            return result

        plan = host("plan", timeline=timeline)
        frame = plan["frame"]
        keys = [k["id"] for k in plan["keys"]]
        assert keys == list(range(last.get(kind, 0)*2+1, (n-1)*2+1))
        current = frame["prompt"]
        visible = None
        replay = None
        if kind == "codex":
            identity, visible = codex([*sandbox, binary], options, previous, frame,
                                      lambda: host("injected"))
            files = list((root/".codex/sessions").glob("**/rollout-*.jsonl"))
        elif kind == "claude":
            identity = previous or str(uuid.uuid4())
            args = ["-p", "--resume" if previous else "--session-id", identity, "--bare",
                    "--model", "claude-sonnet-4-6", "--tools", "", "--strict-mcp-config"]
            reply = child([*sandbox, binary, *args], options, current.encode())
            assert answer(n).encode() in reply
            files = list((root/".claude/projects").glob(f"*/{identity}.jsonl"))
        else:
            info = host("acp", id=previous, prompt=current, agy=binary)
            identity, replay = info["id"], info["replay"]
            files = [root/".gemini/antigravity-cli/conversations"/f"{identity}.db"]
        assert not previous or previous == identity
        assert len(server.calls) == n and server.calls[-1][0] == n, server.calls
        marks = server.calls[-1][1]
        expected = [f"H5{role}{i:03}" for i in range(1, n) for role in "QA"]+[f"H5Q{n:03}"]
        print(json.dumps(dict(turn=n, kind=kind, resumed=bool(previous), selected=keys,
                              h4_bytes=plan["h4_bytes"], frame_bytes=plan["frame_bytes"],
                              model=marks, codex_turns=visible, acp_replay_chunks=replay)), flush=True)
        assert marks == expected, (kind, collections.Counter(marks), expected)
        host("accepted")
        assert len(files) == 1
        result = host("read", root=str(root), path=str(files[0]), prompt=current, id=identity)
        timeline.extend(result["pair"])
        print("native records", result["records"], "prior envelopes", result["echoes"], flush=True)
        ids[kind], last[kind] = identity, n
    assert len(timeline) == len(ROUTE)*2
    print("complete", len(server.calls), "auxiliary model bodies rejected", server.aux, "agy no-tools rejected", server.rejected)


def cancel(tmp, server):
    # A fresh scratch thread. Hold the first request until cancellation.
    server.active = "codex", 99
    server.arrived, server.release = threading.Event(), threading.Event()
    server.interrupted = []
    sandbox, options = isolated(tmp/"cancel", "codex", server.server_port)
    try:
        _, visible = codex([*sandbox, shutil.which("codex")], options, None,
                           dict(items=[], prompt=question(99)), None, server)
        assert server.interrupted == [["H5Q099"]]
        print("codex interrupted once, thread/read markers", visible)
    finally:
        server.release.set()


def build(tmp):
    app = tmp / "app"
    (app / "src").mkdir(parents=True)
    shutil.copy(HERE / "host.rs", app / "src/main.rs")
    shutil.copy(HERE / "tests.rs", app / "src/tests.rs")
    shutil.copy(ROOT / "Cargo.lock", app)
    (app / "Cargo.toml").write_text(f'''[workspace]
[package]
name="h5"
version="0.0.0"
edition="2024"
[dependencies]
agentamer={{path={json.dumps(str(ROOT))},default-features=false,features=["acp","portable-transcript","transcript-codex","transcript-claude","transcript-agy"]}}
serde_json="1"
tokio={{version="1",features=["macros","rt"]}}
''')
    env = dict(PATH=os.environ["PATH"], HOME=str(tmp), CARGO_HOME=str(Path.home()/".cargo"),
               RUSTUP_HOME=str(Path.home()/".rustup"), CARGO_NET_OFFLINE="true",
               RUSTC_WRAPPER="", CARGO_TARGET_DIR=str(tmp/"target"))
    subprocess.run(["cargo", "build", "--quiet", "--offline"], cwd=app, env=env, check=True)
    subprocess.run(["cargo", "test", "--quiet", "--offline"], cwd=app, env=env, check=True)
    return tmp / "target/debug/h5"


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("assertions required")
    with tempfile.TemporaryDirectory(dir="/private/tmp") as d:
        folder = Path(d)
        exe = build(folder)
        with http.server.HTTPServer(("127.0.0.1", 0), Peer) as peer:
            threading.Thread(target=peer.serve_forever, daemon=True).start()
            try:
                session(folder, exe, peer)
                cancel(folder, peer)
            finally:
                peer.shutdown()
