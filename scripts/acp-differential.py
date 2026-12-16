#!/usr/bin/env python3
"""Run the pinned reference tests and compare both ACP clients against one peer."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile

REV = "3f4867694738c580a0ffab9561d5f4d644155e98"
ROOT = Path(__file__).resolve().parents[1]


def run(*args, cwd):
    subprocess.run(args, cwd=cwd, check=True)


def compare(home):
    run("cargo", "test", "--offline", "--locked", "-p", "senate-acp", cwd=home)
    old = home / "crates/senate-acp"
    harness = home / "consumer"
    (harness / "tests").mkdir(parents=True)
    (harness / "Cargo.toml").write_text(f"""
[workspace]
[package]
name = "acp-differential"
version = "0.0.0"
edition = "2024"

[dependencies]
agentamer = {{ path = {json.dumps(str(ROOT))}, default-features = false, features = ["acp"] }}
senate-acp = {{ path = "../crates/senate-acp", features = ["fake"] }}
serde_json = "1"
tokio = {{ version = "1", features = ["rt", "macros", "io-util", "time"] }}
tempfile = "3"
""")
    # Both clients get the same argv-shaped request. The legacy client also
    # accepts an implicit shell line, exercised only by its unmodified suite.
    peer = old / "src/fake.rs"
    raw = peer.read_text()
    old_command = '"command": if rest.is_empty() { "echo hi" } else { rest }'
    assert raw.count(old_command) == 1
    peer.write_text(raw.replace(old_command, '"command":"echo","args":[rest.trim_start_matches("echo ")]'))
    tests = (old / "src/tests.rs").read_text().replace(
        "use crate::fake::{self, FakeOptions};", "use senate_acp::fake::{self, FakeOptions};"
    )
    # Keep all reference assertions. Adapt the API and explicitly grant services
    # for the pinned peer, which only requests a temporary file and echo.
    original = tests.replace("use crate::*;", "use senate_acp::*;")
    current = tests.replace("use crate::*;", "use agentamer::acp::*;")
    current = current.replace("mpsc::UnboundedReceiver", "mpsc::Receiver")
    current = current.replace("PromptOrigin::Senate", "PromptOrigin::Host")
    # Retain the original AutoEdits policy and all reference assertions.
    # The peer may only operate on its fixture file or execute echo with
    # the single synthetic argument in this disposable workspace.
    begin = current.index("        Config {")
    end = current.index("        None,", begin)
    current = current[:begin] + """
        {
            let mut config = Config::new(cwd.clone());
            config.policy = Policy::new(mode);
            config.read_files = true;
            config.write_files = true;
            config.terminal = true;
            config.authorize_host(|request| async move {
                let allowed = match request.action {
                    HostAction::Read { path, .. } => path == request.workspace.join("notes.txt"),
                    HostAction::Write { path, content, .. } =>
                        path == request.workspace.join("notes.txt") && content == "written by fake-acp\\n",
                    HostAction::Terminal { command, args, env, cwd, .. } =>
                        matches!(command.as_str(), "/usr/bin/echo" | "/bin/echo")
                        && args == ["from-terminal"] && env.is_empty() && cwd == request.workspace,
                    _ => false,
                };
                if allowed { HostDecision::Allow } else { HostDecision::Deny }
            });
            if let Some(id) = resume {
                config.session = SessionStart::PreferResume {session_id: id.into()};
            }
            config
        },
""" + current[end:]
    wire = (ROOT / "scripts/acp-differential.rs").read_text()
    for name, source in [("reference", original), ("candidate", current)]:
        config = source.split("let spawned = start(", 1)[1].split("write,", 1)[1]
        config = config.split("        None,", 1)[0].rstrip().removesuffix(",")
        source += f"""
fn wire_config(cwd: std::path::PathBuf, resume: Option<&str>) -> Config {{
    let mode = PermissionMode::Ask;
    {config}
}}
"""
        (harness / f"tests/{name}.rs").write_text(source + "\n" + wire)
    run("cargo", "test", "--offline", "--no-fail-fast", cwd=harness)


if __name__ == "__main__":
    if len(sys.argv) != 2:
        raise SystemExit("usage: acp-differential.py PATH_TO_SENATE")
    with tempfile.TemporaryDirectory() as directory:
        home = Path(directory)
        archive = home / "source.tar"
        run("git", "archive", REV, "-o", str(archive), cwd=sys.argv[1])
        run("tar", "-xf", str(archive), cwd=home)
        compare(home)
