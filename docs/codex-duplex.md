# Authenticated Codex app-server RPC

Use `default-features = false, features = ["codex-duplex"]` with Agentamer 0.5.2 or later.
It includes `codex` and adds optional getrandom, httparse and SHA-1 (the
WebSocket accept proof). The ordinary `codex` and `runtime` graphs are unchanged.

Use a dedicated server and a fresh high-entropy token per lease. Give
`Server::start_with_config` the lowercase hex SHA-256 digest of the token's
bytes. Connect to its reported address. Verify the process still owns the
lease before giving the already-connected loopback stream and raw token to
`Duplex::connect_loopback`. The capability proves the client knows the token.
A successful upgrade does not authenticate the peer's process identity.
Do not forward credentials to an arbitrary loopback endpoint. Keep them out
of arguments, logs, error messages, traces and persistent configuration.
Revocation requires closing the connection and ending the lease.

The [runnable example](../examples/codex_duplex.rs) uses a synthetic provider.
A typical host first sends `initialize`, handles intervening traffic, then sends
`initialized` after the successful response. Use the same reader through
`thread/start` or `thread/resume` and all turns. The existing sequential
`client::Client` consumes intervening events, including before `into_split`.

```rust,ignore
use agentamer::harness::codex::duplex::{Duplex, Id, Incoming};
let mut ws = Duplex::connect_loopback(stream, &token, 1 << 20).await?;
ws.request(Id::Integer(1), "initialize", client_info).await?;
loop {
    match ws.next().await? {
        Incoming::ServerRequest { id, .. } => {
            ws.reject(id, -32601, "Unsupported").await?;
            break; // host policy for this example
        }
        Incoming::Notification { method, params } => host.observe(method, params)?,
        Incoming::Response { id, result } => host.complete(id, result)?,
    }
}
```

## Consumer acceptance before replacing a local adapter

- Check the expected server, wrong token, invalid accept proof, frame and
  aggregate message limits, fragmented text, ping and disconnect. The text
  limit is 1 to 16,777,216 bytes. Bound outbound data before serialization.
  There is no automatic logging. Payloads and string IDs are sensitive.
- Drive one reader. Each `next` yields the next application message.
  Integer and string IDs differ. The two directions are independent.
  Keep client IDs unique for the connection. String IDs are limited to 4096
  bytes. Limit outstanding requests to 64 per direction. A further client
  request returns `WouldBlock` before writing. A further server request,
  duplicate pending request, unknown response or malformed input is fatal.
  RPC errors require a numeric code and string message. Only the code is surfaced. Drain promptly even when a
  progress channel is full. A slow reader may be disconnected upstream.
- Reply immediately to server requests, even before the initiating response.
  Use `respond` for method-specific results such as a command approval
  decision and `reject` for RPC errors. The host checks authority and
  effective sandbox, tools and settings. Never grant access by default.
- Validate both thread and turn in the host. Hold early answers provisionally.
  Exercise acknowledgement before and after completion, foreign IDs,
  failed status, missing response and conflicting final answers. Only expose
  a result after the matching start response and terminal status agree.
- Bound connect, all writes, reads and shutdown. Canceling `next` preserves
  fragments and pending pong bytes. A canceled write poisons the connection
  once writing starts. Drop it. Never replay a possibly accepted turn.
  Distinguish a local timeout, an interrupt acknowledgement and a terminal
  event. Interrupt only a verified target. Release the socket, reap the
  dedicated child and independently verify descendant cleanup for the
  host's process boundary, including cancellation during startup.
- Retest an authenticated real process against a loopback model, confirm
  resumed history in model input and compare old and new consumer outcomes.
  Recheck existing proxy and approval subscribers separately.

## Reproduce

Run from the checkout with an isolated HOME, an available offline Cargo
cache and the default target directory. The real probe uses macOS sandbox-exec,
a temporary home, a dedicated loopback server and a local Responses fixture.
It takes an example binary and a trusted Codex executable, no model endpoint.

```sh
cargo test --frozen --no-default-features --features codex-duplex --lib duplex::
cargo test --frozen --release --no-default-features --features codex-duplex --lib duplex::tests::measure_roundtrip -- --ignored --nocapture
cargo test --frozen --no-default-features --features codex-duplex --example codex_duplex
python3 -I scripts/h7/test_real.py
cargo build --frozen --no-default-features --features codex-duplex --example codex_duplex
python3 -I scripts/h7/real.py target/debug/examples/codex_duplex /absolute/path/to/codex
```

The probe requires HTTP 401/403 for the bad token, checks effective read-only
and untrusted policy, and verifies ordered user and assistant markers in the
model requests. It accepts a single final answer (including absent phase for
legacy providers), ignores commentary and fails on error notifications during a turn.
Setup ignores non-turn, non-item notifications, including error notifications.
It still rejects RPC errors and answers server requests before failing.
The fourth round requires disconnect without a terminal result. `Server::start_with_config`
places the dedicated app-server in its own Unix process group (or Windows Job Object)
and exposes `Server::stop_group` for group cleanup (with `Drop` cleanup on startup
timeout or error). This covers neither descendants that leave the group nor killing
the host process itself. The sandbox allows loopback traffic. Use trusted binaries only.

The benchmark alternates established loopback connections, discards 100
warm-up pairs and reports 1,000 raw round trips per arm. Both arms serialize
and parse a small request and reply with the same synthetic peer. The old
arm uses the existing raw WebSocket without correlation. The new arm also
validates and correlates envelopes. The separate sequential helper test
uses identical early event, acknowledgement and trailing marker frames.
