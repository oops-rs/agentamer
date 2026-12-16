# Isolated Antigravity ACP acceptance

Run this opt-in test on macOS with a trusted agy executable on PATH, Python
3.9 or newer, `sandbox-exec`, and dependencies cached by `cargo fetch --locked`.

```sh
AGENTAMER_REQUIRE_REAL_HARNESSES=1 python3 scripts/real-acp.py
```

Missing agy or another OS is a skip unless strict mode is set. Once started,
a failed check always fails the test. Cargo builds the independent Rust client
offline in a temporary workspace with just `acp` and `transcript-agy`.
The driver supplies an empty workspace, temporary HOME, disposable file token
storage and a fixed environment with a fake gateway key. The macOS sandbox
restricts TCP to loopback and writes to the temporary tree and /dev/null.
agy starts its own loopback language server, so permitting only the gateway
port was insufficient. The client explicitly inherits only the driver's disposable environment.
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
   `Cancelled`. A control stopped only a disposable child owned by
   the test during a pending permission. The client observed an error
   closure and a failed session task. Neither control executed the tool.
5. A session without an MCP descriptor received a synthetic text response
   without a response ID. The gateway checked that the fixture tool was absent.
   The reader reported one MissingIdentity diagnostic and no counted requests
   or tool calls. The cancellation control also rejected a late decision.

The gateway expects seven model requests with tool declarations, including the
two interrupted controls and the no-MCP control. Auxiliary requests without
tools receive HTTP 404. No paid model, live account, production transcript or
external agent service participates.

## Native cross-check

The same consumer opens the selected UUID database after both
successful shutdowns. It asserts session identity, serialized one-row cursor
round trips, idle polling and equality with a fresh snapshot. It expects two
generations after creation and four after restoration, each with 101 input
and 14 output tokens. The two successful tool calls return 128 bytes in total.
The provider sends independent random response IDs. ACP replay never adds to
these counts. The checker accepts an explicit source reset across a runtime
restart only after verifying the complete database independently. On agy
1.5.31 the pre-restore cursor returned Reset even though the native session
ID matched. A rescan recovered the four generations. Consumers must discard
the old aggregate before rescanning. Reset does not establish compaction,
a new conversation or any specific underlying storage mutation.

An additional trusted read-only checker can run via AGENTAMER_FIXTURE_DB_CHECK
on the same temporary file before cleanup. Supply an absolute executable
path. The default test needs no separate checkout or checker.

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
