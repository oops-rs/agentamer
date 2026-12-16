# Moving a Senate ACP consumer to Agentamer

Source audit of Senate `3f4867694738c580a0ffab9561d5f4d644155e98`
(0.38.0). This is a proposed consumer change. The production repositories
remain independent. Agentamer provides transport, session mechanics and
optional local services. Senate retains authority and application state.

See [migration decisions by capability](senate-migration.md) for the
cross-runtime sequence and blockers.

## Public surface and wire compatibility

Add the `acp` feature to the Agentamer dependency in senate-machine and
senate-bridge. Keep their existing runtime features. A temporary local
`use agentamer::acp as senate_acp;` can narrow a review diff. Prefer
`use agentamer::acp::{...};` for the final imports. Pin a release containing
the feature before switching. The original published 0.1.1 lacks it.

| senate-acp surface | Agentamer equivalent and compatibility |
| --- | --- |
| `spawn`, `start`, `Spawned`, `AcpHandle`, `AcpCommand`, `PromptRefused` | Same entry points and typed commands. Drain the bounded receiver concurrently. Handle refusal, closed channels and failed sends, including saturated queues. Join the task during teardown. |
| `Config`, `client::SETUP_TIMEOUT` | Construct with `Config::new(canonical_cwd)`. Set client name/version, setup timeout, MCP list, environment and service grants explicitly. Replace optional resume ID with `SessionStart`. |
| `PROTOCOL_VERSION`, `SessionInfo`, `Modes`, `Mode`, `ConfigOption`, `AvailableCommand`, `PlanEntry` | ACP v1, preserving mode IDs and config option values. Ready adds capabilities and fallback cause. Use default fields for synthetic SessionInfo literals. Avoid forwarding capabilities into logs or IPC. |
| `ToolKind`, `ToolStatus`, `ToolCall`, `ToolContent` | Preserve snake-case kind/status and existing serialized call fields including `raw_output`, externally tagged `Text`, `Diff` and `Terminal`. Blank call IDs are invalid. |
| `PermissionMode`, `Policy`, `Verdict` | Same mode names and CLI aliases. Replace policy struct literals and private trust logic with `Policy::new(mode)` and an optional permission decider. Replace may_write and may_run with separate capability and authorization decisions. Semantics differ below. |
| `PermissionOptionKind`, `PermissionOption`, `PermissionRequest`, `PermissionOutcome`, `Resolver` | Keep option IDs opaque. Preserve ACP selected outcome with `optionId`, cancellation and resolver tags. Validate request shape and answer against offered options. |
| `AcpEvent`, `PromptOrigin`, `StopReason`, `NoticeLevel` | Map Person directly. Translate Senate to Host internally and back to `"senate"` at any legacy serialization boundary. This label is local. It is absent from ACP prompt content. Use metadata for diagnostics. |
| `content_text`, `parse_update`, `parse_config_options` | Protocol helpers remain available. Prefer the live client for validated session and turn routing. |
| `rpc::{RpcError, Incoming, Outgoing, connect, MAX_FRAME}`, `fs::Workspace`, `terminal::{Terminals, Exit}` | Internal implementation. No direct Senate consumer found outside senate-acp. Migrate through client APIs. |
| `fake::{serve, FakeOptions}` | Test-only feature `acp-test-support`. Preserve application-specific command extraction in senate-e2e. The generic fake cannot interpret Senate delivery decorations. |

## Consumer changes

Paths below are relative to `crates/senate-machine/src` unless specified.

* **Interactive and hosted sessions.** In `acp/mod.rs`, preserve preset
  resolution, local listener and registration. Continue passing the existing
  stdio MCP entry with executable, argument vector, `--acp-session`, session
  key and environment array to both new and load. Keep this trusted
  descriptor construction in Senate. Preserve the local `acp:<nonce>` key,
  distinct from the peer ID in `acp/state.rs` and the OS process incarnation.
  Allow pushes only after Ready and successful registration.
* **Resume and handoff.** For exact restoration use
  `SessionStart::RequireResume { session_id }` with the stored peer ID.
  Only install `PreferResume` where Senate already authorizes a fresh
  conversation and handoff. The reference falls back after any load error.
  Restrict fallback to confirmed unsupported or missing sessions. On timeout,
  partial replay, inconsistent identity or ambiguous failure, preserve the
  prior state and return an error. On authorized fresh creation persist the
  new peer ID after Ready, retain the logical session, and inject the existing
  checkpoint and context once. Suppress replay writes between Replaying and
  Ready. Never infer hibernation eligibility from load capability.
* **Managed seats.** Keep `managed/acp.rs` responsible for the child, filtered
  environment, process group or Windows job, bounded answer collection,
  reconnects and registration guard. Use `start(stdout, stdin, config, None)`
  after binding the child. Use New and ReadOnly, cancel unanswered
  permissions and retire a connection when an active caller disappears.
  Preserve `managed/config.rs` and `daemon/managed_acp.rs` name checks,
  per-process `acp:managed-<uuid>` proof and exhaustive operation gate. Never
  convert a managed seat into an inbox recipient.
* **Permissions.** Keep `acp/tui.rs`, `approvals.rs`, `daemon/acp_approvals.rs`,
  `approval_guard.rs`, hosted and remote approval routing in Senate.
  Preserve session ownership, actor verification, live socket checks and
  exactly one accepted answer per connection and permission ID. Validate
  before mapping to the offered option and resolver. Clear pending requests
  on cancellation, close or disconnect. A remote label cannot establish
  identity. Keep `trust_senate_tools` in Senate's launch/config schema.
  The reference checks title prefixes or raw server strings and excludes
  edit and execute. Such strings can be supplied by the peer. Require
  independent server provenance before any opt-in exception. Without that
  evidence ask or deny. A callback replaces the built-in table, so explicitly
  delegate unmatched requests to a separate base policy.
* **Host access.** The reference couples writes and command execution
  to every mode except ReadOnly. Agentamer keeps agent permission responses
  independent of host grants. Request the specific services and install an
  async authorizer through `Config::authorize_host`. Use the request’s connection, operation, turn and workspace to scope the decision. No callback means no access. Keep interactive seats in
  Ask and grant reads only under the verified root. Forward exact write
  targets and proposed changes to the host approval UI. Return a decision
  to the original pending operation and discard stale UI answers. Do the
  same for command, argv, cwd and environment if terminal creation is needed.
  A managed ReadOnly seat should also leave writes and terminals disabled.
  Do not use a permission label to infer a service decision. Windows writes
  remain unavailable. See [permissions](acp-permissions.md) and
  [host services](acp-services.md).
* **Delivery.** Preserve `delivery/acp.rs`, daemon delivery and claim recovery.
  Check socket session, expiry, live caller and idle registration before
  submitting. Preserve Accepted, Busy, WrongSession, Answered and NotWaiting
  receipts. Prompt acceptance acknowledges local handoff only. Preserve the
  app's reconciliation of lost responses without blind retries. Neither a
  stop reason nor a tool update proves a task or delivery outcome.
* **IPC and history.** Keep `ipc.rs` AcpLaunch and AcpPermissionChange,
  `config.rs`, `acp/state.rs`, transcript permissions, atomic record updates
  and the explicit JSONL projection in `acp/transcript.rs`. Keep
  `timeline/acp.rs` folding tool results by ID. Never replace historical
  records with serialized raw events. The reference writer records thought
  chunks. Preserve access to prior records under local policy and separately
  authorize any future sensitive content persistence.
* **CLI and lifecycle.** Preserve senate-bridge `cli_session.rs`,
  `cli_completion.rs`, launch arguments and permission mode parsing.
  Keep the review gates for launch overrides, `daemon/auto_resume.rs`
  removal of unsafe flags and AllowAll, and `daemon/hibernation.rs`
  exclusions. Preserve session stop, pause, restore and governance decisions.

## Differential evidence

Run `python3 scripts/acp-differential.py /path/to/senate` on Unix with the
pinned commit and Cargo dependencies available offline. The script uses
a temporary Git archive and separate consumer without altering Senate's
checkout or Agentamer's dependencies. It runs the unmodified reference suite
before adapting the temporary fake to request `echo` with explicit arguments
for both clients. The original AutoEdits test keeps its mode and all
assertions. The negotiation probe uses Ask. A test authorizer accepts the
synthetic notes file and explicit echo command. No unrestricted permission
mode is necessary for either check.

| Difference | Classification | Action |
| --- | --- | --- |
| Wire methods, mode and tool kind strings, rendered fixtures | Compatible | Keep reference field assertions |
| Host callbacks disabled by default, workspace checks, no implicit shell | Intentional safety improvement | Supply exact grants and argv. Do not loosen policy for compatibility |
| No automatic persistent grant, title trust or ambiguous load fallback | Intentional safety improvement | Bind grants to live IDs and provenance. Retain earlier state on failed restoration |
| Prompt origin label, bounded queues and new metadata variants | Requires consumer adaptation | Translate at IPC boundaries, drain events, handle refusal and terminal errors |
| Direct use of internal RPC or filesystem types | Requires consumer adaptation | Use the public client. No such external caller found in this reference |
| Windows write parity | Requires additional Agentamer work | Keep writes unavailable until platform confinement is demonstrated |
| Application-specific fake behavior and ACP hibernation | Deferred capability | Keep policy and acceptance in the embedding application |

On macOS arm64 with Rust 1.100.1, 20/20 unmodified reference tests passed,
then 11/11 consumer tests passed against each implementation. Nine exercise
the original session assertions over in-memory duplex streams, including
replay and unsupported load, streamed thought and message chunks, plans,
commands, tool updates, file round-trip, terminal exit, automatic and remote
permissions, duplicate answers, mode/config changes, busy refusal, cancel
and shutdown. One probes ACP version, advertised capabilities, exact
new/load MCP descriptors, prompt shape, JSON-RPC rejection and task join.
The last compares all four mode strings, ten tool kind values, serialized
tool fields and origin and service differences. These are fixture results.
They do not establish production agent compatibility, descendant cleanup
across platforms or end-to-end Senate acceptance.

## Adoption sequence

1. Add the dependency and compare serialized launch, approval and historical
   timeline fixtures before removing any imports. Keep a reversible adapter.
2. Switch managed and interactive clients separately. Test process death
   during setup, dropped callers, session mismatch, stale remote answers,
   full queues and cancellation during a pending request. Never run two
   owners of a live session in parallel.
3. Run Senate's CLI and `senate-e2e/tests/suite/acp.rs` synthetic cases
   with the existing `src/bin/fake_acp.rs` wrapper. Require the same
   hosted timeline, once-only approvals, pause and restore, checkpoint
   handoff without load capability, local cancellation and scoped delegate
   termination. Adapt the wrapper's shell-line fixture to explicit argv.
   Keep the real-agent test gated separately.
4. Remove the old dependency only after these checks and platform-specific
   process cleanup pass. On rollback close and join the new connection,
   preserve persisted IDs and reconcile claims before resuming the old path.
