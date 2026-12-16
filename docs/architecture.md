# Architecture

## Extraction and module boundaries

Agentamer came from `oops-rs/senate`, subtree `crates/senate-host` at
`29cffb08b91644eb2e25e2d40bed8415fbb0c990`. The last source change before
the split was `32e9300d`. The standalone baseline kept the implementation
intact so the later changes can be measured separately.

- `process` inspects OS identities synchronously. A `BoundProcess` is
  serializable evidence about an instance. It holds no process handle.
- `pty` owns terminal and child resources. `terminal` adds screen state,
  viewer synchronization, input encoding and prompt observations. Terminal
  marker files contain only numeric fields so the terminal slice needs no
  runtime JSON dependency. `Mirror::screen` and `scroll::move_by` intentionally
  expose `vt100::Screen` so hosts can inspect cells and manipulate scrollback
  without copying a second screen model. The vt100 type is part of the public
  API and incompatible changes require a compatibility review.
  Prompt markers use exclusive staging and rename within an absolute,
  caller-owned private directory.
- `harness` prepares native launches. Each adapter depends on `pty`. A
  shared internal `Scheme` keeps harness color defaults independent of
  terminal emulation. Codex adds a local server and RPC client. Claude
  offers hook parsing and Unix inbox framing. agy handles scoped workspace
  settings and conversation metadata.
- `win` exposes Windows process, job, ACL and pipe primitives independently
  of the async runtime.

Localized hook explanations and executable recognition belong to the host.
`HookCoverageReason` keeps reports free of command strings. An optional
ownership predicate can flag drift and duplicate runnable handlers across
user and session layers. A matching predicate cannot establish trust.
The protocol still has to supply the expected source, hash, key when pinned,
enabled state and compatible command metadata.

## Memory and session independence

Agentamer manages native processes, PTYs, native session, thread and
conversation IDs, resume operations, harness protocols and caller-supplied
context injection. It exposes runtime activity, terminal evidence and scoped
transcript source locations. `agy::conversation_db_path` requires an absolute
home and UUID, computes a path without opening it and makes no claim that the
file exists. Agentamer requires no database and never auto-exports transcripts.

The embedding application maps logical agents to native conversations.
It owns persistent storage and event logs, working memory, checkpoints,
semantic retrieval, hibernation policy, cross-harness handoffs, governance and
authorization. Code that injects context must decide what is safe to disclose.

A failed resume does not trigger a fresh launch. Claude and agy validate
hyphenated UUIDs before writing settings. Codex TUI and RPC resume IDs
contain 1–128 ASCII letters, digits, underscores or hyphens and cannot
start with a hyphen. A TUI selector can also be a name. Use
`codex::resume_uuid` for UUID syntax or pass the exact ID from
`Client::start_thread`. Verify readiness and identity after launch.
A successful RPC requires a result. Thread resume requires the exact
requested `thread.id`. Turn start requires `turn.id` and steer accepts
either `turn.id` or `turnId`. IDs must agree when both appear and must
contain 1–128 bytes without whitespace or control characters.

Codex trusts the canonical and raw plain paths for the selected workspace
by default. `codex_trust_keys` and `projects_trust_override` also include
the nearest enclosing Git root and require prior repository approval.
The workspace must be an existing, canonicalizable absolute directory.
Explicit trust keys take precedence over the server's root discovery setting
and must name existing native absolute directories without control characters.

Hook discovery reports its scope. A thread query uses any supplied workspace
to check the reply. If the query fails, coverage is unknown and the scope is
unavailable. Omit the thread ID to request workspace coverage separately.
Only a thread-scoped report can establish coverage for that thread.

## Runtime evidence

| Observation | Evidence available to the host |
| --- | --- |
| Process started | `Launch::spawn` returned a session. Capture the process identity. |
| Runtime ready | Use a native handshake or a known readiness message. A listener address alone says little about authentication. |
| Turn started | A native turn ID or a working report records activity. |
| Turn completed | `Program::Done` can mean OSC 7501 completion or OSC 133 command completion. Check the native result separately. |
| Process exited | `wait` gives the exit status. A lost binding alone gives no exit code. |
| Tool execution result | Claude `Finished` includes a fingerprint over the tool name and recursively key-sorted JSON input, plus failure and interruption flags. Missing legacy flags default to false. |
| Approval requested | A Claude request, pending notice or screen prompt may require input. Screen detection is heuristic. |
| Approval resolved | Correlate a native decision or application receipt with the pending request. A disappearing prompt cannot prove permission was granted. |

`observed_at` provides monotonic nanoseconds within a boot. `ProgramReport`
records the reported `Program` state and its timestamp. `Screen::last_output`
tracks screen activity. A repaint can happen without a new turn. None of the
eight signals establishes business task acceptance. The embedding application
sets acceptance criteria, determines which evidence to trust and arranges
independent review.

## Ownership, cancellation and shutdown

Keep the child and private configuration directory alive for the session.
Move the PTY reader to a drain task and serialize writes. A cancelled write
can be partial. After a timed-out RPC or interrupted frame write, discard
the connection and reconcile state before retrying. `WsReader::next` buffers
partial incoming frames between polls. A dropped RPC future cannot cancel a
turn already accepted by the server.

On Unix, `stop_group` signals the unreaped leader's group with TERM, waits
350 ms, sends KILL and reaps the leader. Once the leader is reaped, group
signalling by its old PID is skipped to avoid targeting a reused PID. Dropping
an unreaped child attempts group cleanup and Tokio kill-on-drop. Processes
that escaped the group may survive. Windows uses a job object and a wait
thread. Explicitly await shutdown for a confirmed result. A normal `wait`
only reports the leader's exit. Codex `Server` owns its own kill-on-drop
child and, on Windows, a job. The Windows server starts suspended until
assigned to the job. Named job creation rejects existing objects. Dropping
a client connection is separate from shutting down that server.

`children_state` checks identity before and after enumeration. macOS uses
a dynamically sized libproc buffer. On Linux a zombie leader proves exit
only when the kernel reports exactly one thread. Otherwise liveness is
unknown and child observation fails. Linux unions per-thread child lists
only when thread IDs agree before and after the scan. Persistent churn
fails observation after three attempts.
Windows excludes children proven older than their recorded parent and keeps
inaccessible candidates. Treat unknown, unsupported or failed observations as
insufficient evidence for hibernation. Enumeration races with forks and exits,
and a childless process can still be working.

## ACP

The optional [ACP client](acp.md) owns one transport, one native session and
one active prompt. It shares Tokio and Unix rustix facilities with native
hosting. The ACP terminal callback captures two pipes. A PTY would change
command behavior and add terminal state that the protocol never requests.
Process inspection cannot replace an owned child handle and wait operation.
Applications needing platform job control can pass streams to start and
retain process ownership. Registration, permission routing, persistence
and business acceptance stay with the application.

The pinned MIT source and [migration inventory](acp-migration.md) provide
the compatibility baseline. A second SDK would require translating the
existing public tool, permission and configuration shapes, auditing another
transport and revalidating replay semantics. This implementation keeps
the small decoded v1 subset under direct test. Future schema evolution
requires explicit review. No external SDK size or performance is inferred.
See [feature comparisons](acp-sizes.md) and [session workloads](acp-perf.md).

## Transcript observation

[Transcript readers](transcripts.md) depend on native file formats only.
The three independent feature gates share a synchronous event and statistics
layer. SQLite is isolated to agy. Contrast full scans with bounded polling
in the [benchmarks](transcript-benchmarks.md) and [consumer builds](transcript-sizes.md).
The [migration guide](senate-migration.md) keeps application policy outside the crate.

## Metadata and future content access

JSONL and database readers feed ordered, metadata-only events. The native
decoders already visit text, tool arguments and output slices transiently
for byte accounting. A future opt-in projection can consume these values
while the decoder owns the record, after identity and access checks. Reuse
the cursor and ordering logic. Keep content outside cursor, aggregate,
diagnostic and ordinary debug representations. The current concatenation
of message blocks loses boundaries, tool wrappers can obscure structured
diffs and agy skips unneeded fields. Capture any authorized structured
selection before those reductions. Such a projection requires new privacy,
retention, resource and compatibility tests. The 0.2.0 metadata API provides none
of the content needed for general full-text search or delivery confirmation.

ACP metadata and native usage can be correlated by caller-selected session
identity. Keep ACP replay separate from live chunks. Even when the identity
survives restore, the file incarnation can change. An invalidated cursor
requires discarding its derived state before rescanning. See the
[combined test](../tests/acp_observer.rs) and [real probe](real-acp.md).
