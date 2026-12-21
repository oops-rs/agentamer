# Agentamer

## 1. What is Agentamer?

Agentamer is a Rust library for hosting, controlling and observing AI coding
agents through native runtimes and ACP. Launch an executable in a pseudoterminal, supervise its process
group, maintain a screen without an attached viewer, or use a harness's local
protocol. You choose the executable, workspace, permissions and persistence.

## 2. Installation

Add Agentamer to `Cargo.toml`. Rust 1.95 or later is required.

```toml
[dependencies]
agentamer = "0.5.1"
tokio = { version = "1", features = ["rt", "macros", "time", "io-util", "net"] }
```

For synchronous process inspection alone, use
`agentamer = { version = "0.5.1", default-features = false, features = ["process"] }`.
Agentamer does not install agent executables.

## 3. Quick Start

Start with a process you already own. This example runs without an agent,
an account or an async runtime.

```rust
use agentamer::process::{BoundProcess, inspect};

let me = inspect(std::process::id())?;
let binding = BoundProcess::capture(me.identity)?;
assert_eq!(binding.liveness(), Some(true));
println!("{:?}", binding.children_state());
# Ok::<(), std::io::Error>(())
```

To try an interactive session, run `cargo run --locked --example pty_session`
in this checkout. The example launches itself, exchanges a line of text,
resizes the PTY and stops the group.

## 4. Supported Harnesses

| Feature | Native interface | What the host supplies |
| --- | --- | --- |
| `codex` | Local App Server, thread and turn RPC, session hooks, remote TUI resume | Authenticated stream, review policy, trusted commands |
| `claude` | Session launch or resume, observer hooks, Unix inbox | Session UUID, private settings directory, inbox credentials |
| `agy` | Antigravity interactive prompt or resume, workspace settings, conversation path | Approved workspace, private settings directory, UUID for resume |

A different interactive executable can use `pty::Launch` directly. For ACP v1,
use the [terminal-free client](docs/acp.md) with a native stdio executable or
a caller-supplied asynchronous transport.

## 5. Feature Flags

Disable defaults before selecting a subset. Cargo combines features requested
by all dependents.

| Feature | Includes |
| --- | --- |
| No features | Windows native utilities on Windows only |
| `process` | Boot identity, ancestry, liveness and child observations |
| `pty` | `process` plus Tokio PTY or ConPTY sessions |
| `terminal` | `pty` plus emulation, keyboard, scrollback and prompt detection |
| `codex`, `claude`, `agy` | Each adds its adapter to `pty` independently |
| `codex-duplex` | `codex` plus [authenticated loopback RPC](docs/codex-duplex.md) and ordered notifications |
| `runtime` (default) | All six native hosting features |
| `acp` | Async ACP v1, optional host services, explicit session restoration |
| `acp-test-support` | ACP plus a scripted agent for tests |
| `transcript-codex` | Synchronous Codex rollout JSONL |
| `transcript-claude` | Synchronous Claude Code JSONL |
| `transcript-agy` | Read-only SQLite and bounded Protobuf |
| `transcript-content` | Explicit content pages and joint metadata/content scans with any one reader |
| `portable-transcript` | [Host-authorized history, selection and delivery receipts](docs/portable/README.md). No runtime or reader enabled implicitly |
| `transcript-reasoning-summaries` (0.4.0) | Enables content and the explicit provider summary option for supported readers |
| `test-support` | `runtime` plus launch inspection and a test writer |

Keep `test-support` and `acp-test-support` out of production graphs. It exposes launch arguments
and environment values. `harness::Scheme` and `terminal::emulation::Scheme`
refer to the same type when both are enabled.

## 6. Process Lifecycle

Retain the child handle until `wait` or `stop_group` completes. Use
`identity()` to bind the PID to its kernel birth identifier and boot.
`liveness()` returns `None` when evidence is unavailable. `childless()` is
true only for `ChildState::Childless`. A snapshot cannot prevent a subsequent
fork or prove that a session is idle.

```rust,no_run
use agentamer::pty::Launch;
use std::{error::Error, path::Path};

async fn supervise(helper: &Path, work: &Path) -> Result<(), Box<dyn Error>> {
    let mut session = Launch::new(helper).current_dir(work)
        .env_remove("CLAUDE_CODE_MESSAGING_TOKEN").spawn(24, 80)?;
    let owner = session.child.identity()?;
    session.writer.resize(32, 100)?;
    session.child.stop_group().await?;
    assert_eq!(owner.liveness(), Some(false));
    Ok(())
}
```

## 7. Terminal Management

Spawn inside Tokio with I/O and timers enabled. Drain the reader concurrently
for long sessions. `Tty::drain` maintains the screen and answers terminal
queries even without a viewer. `Tty::join` returns a mirror, change receiver
and mode and keyboard preambles. Encode keys using the current cursor mode.
Give `prompt::watch` an absolute path to a private directory you own.

```rust
use agentamer::terminal::keys;

let mut input = Vec::new();
for key in keys::parse("down enter")? {
    key.encode(false, &mut input);
}
assert_eq!(input, b"\x1b[B\r");
# Ok::<(), String>(())
```

## 8. Runtime Configuration

`harness::command` sets terminal defaults and removes selected inherited
session markers. Use absolute paths for workspaces and private settings
directories. Give each Claude or agy launch a fresh directory. Keep it until
exit and remove it on any failure. Configuration files are created
exclusively. An earlier file can remain if a later write fails.

- Claude requires a hyphenated UUID for new and resumed sessions.
  Use `claude::session_with_config` to add lifecycle hooks, a stdio MCP
  server or inbox acceptance.
- `agy::session` preserves the user's allow, ask and deny rules.
  Use `agy::session_with_permissions` only with a complete replacement.
- Codex `Server::start` and `codex::resume` trust only the selected workspace
  by default. Handle the `io::Result` from resume. For an approved repository,
  call `config.trust_git_root(true)` before `Server::start_with_config`.
  To pin the same approved paths on both sides, pass them to
  `SessionConfig::trust_keys` and `codex::resume_with_trust`.
  A hook override trusts the exact command supplied.

```rust
use agentamer::harness::codex::SessionConfig;

let mut config = SessionConfig::default();
config.hook("Stop", "stop", "my-host observe", 10);
assert_eq!(config.overrides().count(), 1);
```

## 9. Compatibility

CI targets macOS, Linux and Windows. OS inspection facilities and native
harness protocols vary. See [compatibility](docs/compatibility.md) for
platform limits and the scope of local validation.

## 10. Security and Credentials

- Authorize the executable, working directory and repository root before
  generating trust overrides. Quote hook commands for the target shell.
- Launches inherit the host environment. Remove secrets and explicitly scope
  profile paths before spawning. A settings overlay alone does not isolate
  a third-party executable from its normal profile.
- Codex `SessionConfig::env` and `env_remove` configure the app-server process.
  Stdio MCP server environment overrides appear in process arguments via
  `-c`, so keep secrets out of those values.
- Keep tokens out of arguments, MCP overrides, terminal logs and diagnostics.
  `Launch` has no `Debug` implementation. Treat raw replies and approval labels
  as sensitive. Use the WebSocket client only on a trusted local stream.
- Authenticate peers and verify effective settings before granting access.
  A terminal hint or a completed turn cannot establish task acceptance.
  See [architecture](docs/architecture.md) for ownership and cancellation.

## 11. Examples

```sh
cargo run --locked --example pty_session
cargo run --locked --example harness_config
```

[PTY session](examples/pty_session.rs) uses a controlled child.
[Harness configuration](examples/harness_config.rs) builds temporary overlays
and in-memory overrides without starting any agent.

## 12. Testing

```sh
cargo test --locked
cargo test --locked --all-features
cargo test --locked --no-default-features --features process --lib
```

The [standalone tests](tests/standalone.rs) use a fake executable. When Codex
is installed, a separate test checks local discovery without starting a model
turn. See [testing](docs/testing.md) for strict discovery and the offline
consumer test.

## 13. License

[MIT](LICENSE) © 2026 Wendell Wang.

## Host authorization

ACP starts with no host services and a cleared child environment.
Enable only the needed capabilities and supply a separate async decision
for each operation. [Interactive writes](examples/acp_workspace.rs) use
the default Ask policy. [The session example](examples/acp_session.rs)
covers stdio, permissions, cancellation and strict resume.

## Read-only native transcripts

Enable `transcript-codex`, `transcript-claude` or `transcript-agy` with
defaults disabled to observe selected files without launching an agent.
See [incremental reading and usage semantics](docs/transcripts.md).
For sensitive message and tool data see [opt-in content](docs/content.md).
Existing observations remain metadata-only. For mutable agy steps, choose
a [verification window](docs/content-agy.md#choosing-a-step-window) before
opening the source. The default remains two steps.
