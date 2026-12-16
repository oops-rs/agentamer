# Terminal-free ACP sessions

For an independent local consumer, select the client alone. The published
0.1.1 release predates this feature.

```toml
[dependencies]
agentamer = { path = "../agentamer", default-features = false, features = ["acp"] }
tokio = { version = "1", features = ["rt", "macros", "time"] }
```

Use a Tokio runtime with time and I/O enabled. Run the
[complete example](../examples/acp_session.rs) with:

```sh
cargo run --locked --no-default-features --features acp-test-support --example acp_session
```

The example spawns itself as a scripted agent and demonstrates approval,
cancellation, identity and shutdown. Production clients only need `acp`.
A real argv for the isolated profile is documented in the [agy test](real-acp.md).
Agentamer never configures a global server or chooses a provider.

## Session lifecycle

Start with `Config::new(absolute_workspace)`. Supply executable and literal
arguments to `spawn`, or use `start(reader, writer, config, child)` with
AsyncRead and AsyncWrite halves. Passing Some transfers the child to
Agentamer. With None the caller retains process management. The agent
executable starts with a cleared environment by default. Use an absolute
executable and supply only required config.env entries. Explicitly setting
clear_env=false passes the parent's environment and may expose credentials. Host-created
terminal children have a separate cleared environment.

Drain events continuously. Wait for Ready before prompting. The returned
SessionInfo provides the native session ID, capabilities, mode and options.

| SessionStart | Behavior |
| --- | --- |
| New (default) | Request session/new and require a nonempty ID |
| PreferResume { session_id } | Try load when supported. Permit fresh creation only for unsupported load or explicitly identified missing session, before replay |
| RequireResume { session_id } | Fail on unsupported or unsuccessful load. Never call session/new |

For strict restoration set
`config.session = SessionStart::RequireResume { session_id: saved_id };`.
On failure inspect the joined task's inner error with
`error.downcast_ref::<LoadFailure>()`. Each setup RPC defaults to 120 seconds.
A timeout, malformed response, inconsistent identity, ambiguous disconnect,
rejection or partial replay blocks fallback. A successful preferred fallback
reports loaded=false, a distinct ID and a fallback reason. Method-not-found
is unsupported. A resource error -32002 alone is ambiguous. The optional
error.data.sessionId matching the requested ID is a compatibility convention
for a missing session. Only use PreferResume with peers honoring it.

The [session setup contract](https://agentclientprotocol.com/protocol/v1/session-setup)
uses the requested identity and successful load response. No echo is required.
An echoed sessionId and replay update IDs must agree. Stage replay after
Replaying and commit it only on Ready with loaded=true. Abort staged history
on closure. Replaying can occur with zero updates. A peer that falsely
acknowledges restoration cannot be detected without independent evidence.

## Protocol and evidence

| ACP v1 operation | Coverage |
| --- | --- |
| initialize, new, load, text prompt, updates, permission, cancel | Fixtures and isolated agy 1.5.31 |
| stdio MCP injection | Both setup paths, verified by two independent nonce round trips |
| HTTP and SSE MCP descriptors | Validate capability and shape, forward as supplied. Fixture validation only |
| modes, config options, plan, slash command discovery, tool updates | Scripted peer and protocol fixtures |
| workspace reads, Unix writes and terminal requests | Explicit host services, separate [restrictions](acp-services.md) |
| usage_update | Schema and fixtures. Occupancy and capacity only |
| v2 preview, authentication UI, elicitation, session administration, media prompts | Unsupported |

See [v1 initialization](https://agentclientprotocol.com/protocol/v1/initialization),
[prompt lifecycle](https://agentclientprotocol.com/protocol/v1/prompt-turn)
and [wire schema](https://agentclientprotocol.com/protocol/v1/schema).
MCP entries use ACP JSON values to preserve extensions. Supply name,
command, args and env for stdio. HTTP and SSE use type, name, url and
headers. Registration grants no approval. Keep descriptors and session
metadata private.

A successful handle.prompt acknowledges a locally queued request only.
Busy means another turn is outstanding. Closed also covers pre-ready and
queue refusal. No automatic retries. AgentMessage is streamed output.
TurnEnded carries protocol outcome or an error. Closed during a turn
leaves execution uncertain. Updates from other sessions and idle content
are ignored. ACP v1 updates without a turn identifier cannot disambiguate
a late same-session chunk during a later prompt. Cancel sends session/cancel
and cancels pending decisions. It also releases session terminals. Wait for the prompt response or shut down.
Events can contain private text including reasoning. Project immediately
with event.metadata() and avoid logging or storing raw events. See the
[permission and observation mapping](acp-permissions.md).

Interactive clients can retain Ask while limiting host operations to
authorized files. See [host decisions](acp-services.md) and
[the scoped example](../examples/acp_workspace.rs). Leave all three
capability flags at their defaults for a managed session with no host services.

## Limits and shutdown

A connection holds 64 queued commands (one reserved for cancellation or shutdown), 128 events with one reserved for
closure, 64 outstanding client RPCs, 32 pending permissions, 32 concurrent
terminal waiters and up to 256 active tools. Prompts are limited to 1 MiB.
Merged tool snapshots are capped at 128 KiB of serialized data. Limits
are rejection thresholds, not a guarantee of resident memory. Drain
events concurrently. A failed command submission returns false. Event
saturation fails the task with a terminal error. See [framing](acp-transport.md).

Await Spawned::shutdown for orderly cleanup. Dropping every handle or the
event receiver ends the session. Dropping only the Tokio join handle detaches
the task. Aborting it triggers drop cleanup without waiting. Graceful teardown
ends the stream pair, cancels waiters, releases terminal children and waits
up to one second for the owned agent to exit before killing it. Descendants
can outlive the direct child. For stricter containment supervise the process
outside Agentamer. Neither service capabilities nor permission modes sandbox
the executable.
