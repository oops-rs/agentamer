# H5 isolated consumer

Agentamer H4.1 a133d9e1fcf891e17c5036677b2eb3374451d515, consumer b76515b.
No SDK, manifest or Senate changes. The package still declares 0.4.1.
[Observed markers](observed.txt) come from real local executables with scripted
SSE responses and scratch native stores. No remote model, paid inference,
interactive takeover or TUI display was exercised.

## Reproduce

Use macOS with sandbox-exec, the three executables below on PATH, Python 3,
Rust 2024 support and cached Cargo dependencies. From the candidate root run

```sh
PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH" python3 -I -B scripts/portable/h5/run.py
```

The runner builds a standalone offline path consumer and runs its two tests.
It creates private homes and projects, supplies synthetic credentials, restricts
harness writes to scratch and network to loopback (agy needs dynamic local ports),
and removes the stores on exit. No user-configurable endpoint or transcript.
The client sends no simulated keys or approval. For the original regression
suite use an empty HOME with cached toolchains and crates.

```sh
scratch=$(mktemp -d)
HOME="$scratch" CARGO_HOME="$HOME/.cargo" RUSTUP_HOME="$HOME/.rustup" \
  CARGO_TARGET_DIR="$scratch/target" cargo test --offline --locked --all-features --test portable
```

## Evidence

Each turn starts a new process. Returns require the previous native ID.
The external [host](../../../scripts/portable/h5/host.rs) reads scoped sources
three records per page, matches one native pair against the known fixture,
retains provenance and restores receipts per target. The original question
is held separately from the submitted envelope. Only the known safe fixture
strings can be selected. Never generalize marker matching to arbitrary input.
A single-block requirement failed on Claude. Compare the visible fragments
against frozen input and reconstruct only the original authorized item.

| Destination | Arrivals from | Input path observed | History surface observed |
| --- | --- | --- | --- |
| Codex 0.178.0 | agy, Claude | app-server thread/resume, thread/inject_items with user and assistant messages, then turn/start | Final thread/read listed pairs 1, 4, 7 only. The outgoing input also included pairs 2, 3, 5, 6. |
| Claude Code 2.1.352 | Codex, agy | print mode with session ID then resume, inline quoted history on stdin | Native JSONL included the submitted envelope. No separate imported turns established. |
| agy 1.6.0 | Claude, Codex | Agentamer ACP prompt, require resume on return, inline quoted history | Native SQLite read back. ACP replay emitted two message chunks on return. |

The [loopback peer](../../../scripts/portable/h5/run.py) checks the ordered
list of Q/A markers in input, messages or contents. Every prior pair and the
current question occurred once per accepted main request. This tests outgoing
context only. It cannot establish model attention, provider retention or
what an interactive user sees. One extra agy POST lacking tools was rejected
with 404. An exploratory run accepting such requests saw repeated question
markers across requests. Its purpose is unknown. Assume auxiliary traffic may
also carry history, require authorization for that exposure and block unapproved
routes before enabling a real gateway. No guarantee of one upstream request.

| Turn | Target | Newly selected IDs | H4.1 bytes | Adapter bytes |
| --- | --- | --- | ---: | ---: |
| 1 | Codex | none | 31 | 42 |
| 2 | Claude | 1–2 | 439 | 450 |
| 3 | agy | 1–4 | 753 | 764 |
| 4 | Codex | 3–6 | 859 | 1114 |
| 5 | agy | 7–8 | 439 | 450 |
| 6 | Claude | 5–10 | 1068 | 1079 |
| 7 | Codex | 9–12 | 862 | 1117 |

H4.1 eager and lazy encoded results matched on every turn. Exact coverage
selected 22 history items over seven turns versus 42 by summing all previous
pairs. The host JSON object containing items and prompt totaled 5,016 bytes
versus 4,451 for the planner. The conservative fixture cap was 16,000 bytes.
Production budgeting must reserve actual RPC, existing context, tools and
provider overhead separately. No tokenizer accuracy or speed claim.

## Failure and authority boundaries

A separate real Codex request was held at loopback and interrupted via
turn/interrupt. The terminal event confirmed interruption and thread/read
contained the question once without an answer. Other interruptions, lost ACKs
and permissions use [simulations](../../../scripts/portable/h5/tests.rs).
The two consumer tests cover a missing prompt, busy adoption, identical text
from a third party, revoked access, unavailable input, late ACK, recovery
through serialized TurnUnknown, confirmed interruption, duplicate refusal,
native HistoryGap and a revised local tool result excluded from the frame.
All 14 H4.1 portable integration tests passed including both 100-cycle routes.
Claude tools were disabled. agy permission requests fail the fixture. No real
permission challenge or crash-safe store was tested.

The harness script records successful injection and waits for the scripted
turn to finish before recording acceptance. It aborts on error. Its temporary
receipt files are diagnostic. A production host must bind the immutable
attempt, authorized source revision, workspace, principal, target instance and
generation in a durable compare-and-swap before each send. Recheck after
injection. Pause ambiguous sends across targets until reconciled. Rotate on
uncertain retention, rewind or replacement. Never derive delivery from a
cursor, queue event or compaction. No blanket retry after interruption.

## Senate fit and decisions

Read-only review of Senate a39142031b312428367dccbcf662ba52b77d7e25,
paths under crates/senate-machine/src. Its manifest lines 40–48 and repository
Cargo.lock lines 26–29 still use registry 0.4.1 without portable-transcript.

* daemon/replace.rs lines 245–277, 537–551, 601–631 and 763–820 journal
  seat changes, hand over waiting work and optionally post a person's request.
  daemon/delivery_check.rs lines 513–527 records a sighting. Neither establishes
  exact provider acceptance. Recommend fencing queued work before handover,
  keeping history private until actual delivery and retaining the original
  sender authority. Defer without a prompt and pause active adoption. Decide
  who owns quiescence and durable reconciliation before a consumer change.
* timeline/parse.rs lines 15–34 and timeline/content.rs lines 297–322 separate
  deliveries, continuation and notification copies. Keep this classification
  upstream of portable mapping. Retain a private genuine-prompt sidecar for
  mixed inputs. Quarantine ambiguous origin mappings.
* timeline.rs lines 194–222, 378–403 and 631–679 and daemon/session_timeline.rs
  lines 322–362 own checkpoints, hidden ordinals, late results and resets.
  Keep the reducer and derive both views from authorized source records.
  HandoffIndex lacks a public ordered timeline iterator. No live Senate
  Page, Watch or Search parity claim.

Before further integration decide whether inline persistence and possible
auxiliary exposure are acceptable per destination, whether Codex protocol-only
visibility suffices, and which host component owns fenced delivery. Keep
unsupported channels at NeedsUserInput. Stop at H5.
