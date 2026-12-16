# Isolated native transcript smoke tests

The optional macOS driver requires Python 3, installed CLIs on PATH,
`/usr/bin/sandbox-exec`, a trusted local checkout, and dependencies already
cached by `cargo fetch --locked`. Run from a clean environment.

```sh
AGENTAMER_REQUIRE_REAL_HARNESSES=1 python3 scripts/real-transcripts.py codex claude
python3 scripts/real-transcripts.py agy
```

By default the driver attempts all three probes. Strict mode fails on
any absent, timed out or unsupported selected harness, including agy.
Parser mismatches fail regardless of strict mode. The existing Cargo
discovery test remains separate.

The script builds an offline temporary Rust consumer without default
features. Each CLI starts with an allow-listed environment, disposable
home and empty project. macOS sandbox rules restrict writes to its own
temporary tree and /dev/null, block profile and Keychain access and
permit outbound traffic only to the synthetic peer's loopback port.
The fake peer sends fixed SSE responses and never logs submitted prompts.
Claude also runs an isolated stdio MCP echo server. The driver removes
the profiles after testing and reports counts only. No cloud model or
production transcripts are required.

## Evidence on Apple silicon

- Codex CLI 0.178.0 produced one rollout. A single fake Responses request
  yielded both `token_usage_record` and `event_msg.token_count` on adjacent
  ordinals. Expected normalized input is 37, including 7 cached tokens,
  and output is 3, including 1 reasoning token.
- Claude Code 2.1.347 in bare print mode persisted two assistant records
  with different message IDs and UUID-shaped requestRef values. The
  second request contained the synthetic MCP result. Each request had
  20 uncached, 10 creation and 7 read tokens. The final SSE update
  replaced the initial output count of 1 with 3. The recorded tool
  result omitted is_error, so its native status stays unknown even
  though the peer independently observed the expected 15-byte reply.
- Antigravity CLI 1.5.31 exposed no provider override in its CLI help.
  With network isolation and no credentials, print mode exited 1,
  produced no conversation database and made zero fake provider calls.
  The cause of the exit is unverified. This is **not** real agy acceptance.

The standalone consumer verified one normalized request with 37 input
and 3 output tokens for Codex and two requests totaling 74 input and
6 output tokens for Claude, plus tool correlation, cache counts, session
identity presence and an empty second poll. A separate Claude control
without MCP produced one assistant message and one provider request.

These tests exercise installed runtimes writing real files under synthetic
inputs. They do not establish provider billing, production context limits,
real compaction behavior, or compatibility with other releases.

## Independent agy ACP control

A subsequent isolated ACP probe using agy 1.5.31 on this Mac produced a
native database with two completed synthetic MCP calls. With response IDs
in the local gateway replies, the reader counted four requests, latest
101 input and 14 output, two tool invocations, 128 result bytes and zero
diagnostics. Omitting response IDs gave four MissingIdentity diagnostics
and zero counted requests. The separate ACP worktree supplies
`scripts/real-acp.py`. Set AGENTAMER_FIXTURE_DB_CHECK to an executable
wrapper invoking the built observe example with arguments agy and the
provided database path. This test did not exercise a real checkpoint.
