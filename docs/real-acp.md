# Isolated Antigravity ACP acceptance

Run this opt-in test on macOS with a trusted agy executable on PATH, Python
3.9 or newer, `sandbox-exec`, and dependencies cached by `cargo fetch --locked`.

```sh
AGENTAMER_REQUIRE_REAL_HARNESSES=1 python3 scripts/real-acp.py
```

Missing agy or another OS is a skip unless strict mode is set. Once started,
a failed check always fails the test. Cargo builds the independent Rust client
offline in a temporary workspace with only the Agentamer `acp` feature.
The driver supplies an empty workspace, temporary HOME, disposable file token
storage and a fixed environment with a fake gateway key. The macOS sandbox
restricts TCP to loopback and writes to the temporary tree and /dev/null.
agy starts its own loopback language server, so permitting only the gateway
port was insufficient. The isolated child inherits no user credentials.
The driver discards the test profiles and does not print prompts or proofs.

## What passed

Tested with agy 1.5.31 on Apple silicon. The client launches `agy acp` with
`--process-per-session --disable-telemetry --gemini-dir .gemini --app-data-dir antigravity-cli`.
Absolute values for these profile flags passed initialization but failed
session creation in the control run. Use relative names under the isolated
home for this version.

1. Initialization reported load support. A new session received a stdio
   MCP configuration. The local Gemini gateway observed the native
   `call_mcp_tool` declaration, fixture server and unique tool name.
2. The gateway requested that tool. The client selected the offered
   single-use permission. Only upon receiving `tools/call` did the MCP
   server generate a random 256-bit nonce. The gateway compared the next
   request's function response against the separately recorded nonce
   before returning the final reply. The client observed `EndTurn` and
   joined the session task on shutdown.
3. A fresh agent process loaded the same session with `RequireResume`.
   The client checked identity and absence of fallback. A changed MCP
   argument selected a fresh proof file. A second permission and distinct
   nonce round trip completed successfully. Reusing the first MCP
   configuration would fail the exclusive file creation.
4. In a separate session the client cancelled at the permission request.
   The pending permission resolved as cancelled and the turn stopped with
   `Cancelled`. A final control stopped only a disposable child owned by
   the test during a pending permission. The client observed an error
   closure and a failed session task. Neither control executed the tool.

The gateway expects six tool-bearing model requests, including the two
interrupted controls. Auxiliary requests without tools receive HTTP 404.
No paid model, live account, production transcript, or external agent
service participates. This exercise covers the observed agy version and
these ACP interactions only.

## Optional transcript cross-check

Set `AGENTAMER_FIXTURE_DB_CHECK` to the absolute path of a trusted,
read-only checker. After shutdown, it receives only the temporary database
path matching the new and resumed session ID. It runs under the same
sandbox, before temporary cleanup. No checker is required for ACP.

An independent transcript reader observed four generation records with
101 input and 14 output tokens each, two tools and 128 output bytes on the
synthetic run with distinct gateway response IDs. Omitting the response
IDs yielded four missing-identity diagnostics and zero counted requests.
This demonstrates the difference between successful ACP turns and the
availability of deduplicable usage in the native database.

## Teardown evidence

One repeat completed the protocol assertions but the parent detected a
remaining group member immediately after the forced child exit. It killed
the disposable group and failed that run. The identity and state of that
member were not recorded. The driver now checks only its own fresh process
group, uses macOS kernel exit notifications for any remaining descendants
and fails if the group remains populated. This distinguishes agent exit
from descendant exit without sleeping. It cannot certify descendants that
move into another group. The strict follow-up probe passed including the
independent database check.
