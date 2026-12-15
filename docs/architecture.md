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
  runtime JSON dependency.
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

A failed resume does not trigger a fresh launch. Claude validates the session
ID and agy validates the resume UUID before writing settings. Codex
`Client::resume_thread` rejects blank, padded or control-containing IDs and
checks the ID inside any returned `thread`. A response omitting the entire
thread carries no identity proof. The host must verify native readiness and
identity before continuing, including when using the lower-level TUI builder.

## Runtime evidence

| Observation | Evidence available to the host |
| --- | --- |
| Process started | `Launch::spawn` returned a session. Capture the process identity. |
| Runtime ready | Use a native handshake or a known readiness message. A listener address alone says little about authentication. |
| Turn started | A native turn ID or a working report records activity. |
| Turn completed | `Program::Done` can mean OSC 7501 completion or OSC 133 command completion. Check the native result separately. |
| Process exited | `wait` gives the exit status. A lost binding alone gives no exit code. |
| Tool execution result | Claude `Finished` includes a fingerprint and failure and interruption flags. Missing legacy flags default to false. |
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
child and, on Windows, a job. Dropping a client connection is separate from
shutting down that server.

`children_state` checks identity before and after enumeration. macOS uses
a dynamically sized libproc buffer. Linux unions per-thread child lists.
Windows excludes children proven older than their recorded parent and keeps
inaccessible candidates. Treat unknown, unsupported or failed observations as
insufficient evidence for hibernation. Enumeration races with forks and exits,
and a childless process can still be working.
