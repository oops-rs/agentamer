# Portable transcript · 0.5.0

[Release checks and migration evidence](h51/README.md) · [Earlier H4.1 measurements](h41/README.md)

Enable `portable-transcript` for the pure types and planner. Add one or more
`transcript-{codex,claude,agy}` features for the native ContentRecord adapter.
The core depends on serde and serde_json. It needs no runtime, process, database,
credentials, hooks, network, model or terminal. Nothing sends the plan.

## Capability matrix

The [H5 loopback experiment](h5/README.md) used installed clients, synthetic
stores and scripted replies. All six directions preserved the expected order
in outgoing primary requests. No claim about model attention or TUI parity.

| Destination | Existing session | Transfer of missing items | Visibility and consent |
| --- | --- | --- | --- |
| Codex app-server | Resume the verified thread | Native user/assistant quotes through `thread/inject_items`, then separate real input | Outgoing request continuity accepted. Imported bubbles absent in `thread/read`. Never use a developer instruction channel. |
| Claude Code print mode | Resume the verified session | Inline on the next ordinary prompt | Combined input persisted in JSONL. No separate history import established. |
| agy ACP | Require resume of the verified session | Inline on the next ordinary prompt | SQLite retains input. ACP replay is separate. An auxiliary POST may also carry history. |
| Other ACP or terminal | Verify load and ownership per implementation | Defer unless an explicitly safe channel exists | No general import or takeover promise. No simulated keys. |

Prefer native resume for a continuous target. Skip transfers when existing
coverage suffices. The host must explicitly consent to every destination,
including retention and possible auxiliary processing. Inline additionally
requires `Policy::allow_inline(target)` even with zero selected items.
Keep it false when exposure is unknown. Missing consent yields
`NeedsUserInput`. Never silently fall back to another channel. The feature
does not manage cloud sessions or change harness configuration.

## Minimal host path

1. Bind one authorized view to `HandoffIndex::new(scope)`. Use `apply` for
   verified items. After application filtering use `observe_row` for complete
   Claude rows and `observe` for individual Codex or agy records.
2. Call `select` with the target, its receipt coverage, channel, verbatim
   prompt, budget and immutable policy. Drop the omission iterator when
   unnecessary. The convenience `plan` collects it eagerly using the same code.
3. Hand the selection to `Receipt::begin`. Persist and fence before dispatch.
   Apply observations via `advance`. Treat interrupted output as partial,
   never as permission to run a command or resume work.

## Authorization and ownership

1. The host authorizes access and assigns opaque aliases. Bind a source alias
   to the runtime, account, native session, decoding options and physical
   incarnation. Select a branch using authoritative ancestry. Never guess it
   from timestamps, matching prose or the last leaf. Keep branch membership,
   fork edges and native identities in private host storage. For inherited
   slots, use the selected view's Scope and keep the same logical ID and origin.
2. Keep `Item::V1` as sensitive logical evidence. A Slot identifies a turn,
   order, completion and revision. An Origin records source, generation and
   position/index. Keep a distinct source for concurrent logs. Map a corrected
   slot to the same ID and order with a higher revision. A deleted item may
   become a higher-revision Local tombstone. Reordering requires a new epoch.
   Body::Tool carries a host-correlated call alias and optional output, stderr,
   diff or move. Only call Detail::from_block on independently authorized
   fragments. Use Local for approved host-specific structured data. Never
   serialize credentials, reasoning or attachments into these fields.
   Compaction marks a boundary. Keep its exact provider-specific kind and
   window linkage in host evidence when needed. Serialized inputs are trusted
   host state. Authenticate, size-limit and schema-check them before use.
3. A host may pull the same authorized revisions for display, local search
   policy and handoff independently. The test
   `authorized_local_tool_revisions_are_not_model_input` replaces output and
   file contents in a private map while the serialized handoff stays identical.
   No public Timeline engine, watcher, branch resolver, search index, GUI or
   application-specific backend is included. Future H8–H10 can consume the
   logical ID, turn, revision and scope without deriving history from a prompt.
4. Separately approve each visible string for **this target**. The unit policy
   denies everything. The SDK cannot discover arbitrary secrets in prose or
   prove an author's identity. Only approve verified, inert, secret-free
   user/assistant text. Never recast unverified input as Visible. Exclude
   unsafe provider-specific command, mention and attachment expansions.
   Approval is a fresh host decision, independent of display permission.
   No quote, previous permission or receipt authorizes any action.

## Pull and plan

Claude JSONL projection can produce multiple records per line. Within one
session-scoped page, group adjacent records at the same physical position
with `page.records.chunk_by(|a, b| a.event.position == b.event.position)`.
Submit each complete group to `observe_row` in index order with one source,
generation, slot and mapping. Keep the first index as the logical origin.
Never concatenate pages, sessions or generations to reconstruct a group.
An incomplete or reordered group quarantines the view. Keep a genuine
prompt separately when any part is a host delivery.

The adapter joins all-text Claude parts before removing user reminders.
Nested or unbalanced reminder tags exclude the whole user message.
Working directory and stop metadata stay out of the quote. A non-text
sibling excludes the message even if provider reasoning is hidden from the
projection. Full and micro compaction records contribute only a boundary.
Detect compaction at intake and pause delta sends until retention is
confirmed or a new target is bound. The index does not rotate targets.

The reader
adapter excludes Codex notification copies. Applications must still separate
delivery envelopes, injected context, hooks and automatic continuation before
mapping. Plain user-role text alone cannot prove human origin. Use the host send
manifest to mark exact imported copies. For an inline echo, keep the verified
original prompt separately and ignore its combined echo. Do not strip a
prefix based on text alone. Mirror requires a known original and equal slot
and body. Partial work may be released as Interrupted after review. Pending
and failed items stay local. Mixed content with unrecognized blocks, tool
details, reasoning summaries and attachments is excluded by the reader
adapter, even if the text policy approves. An ambiguous mapping blocks planning.
On reader Reset call reset immediately, discard derived state and cursors,
reauthorize and rebuild. Never reuse a changed source generation within a
view. Preserve prior receipts for audit only. Native cursor limitations
still apply, including equal-size historical agy edits outside the window
and JSONL rewrites with growth. Revalidate mutable data before transferring.

Use Target.instance as a host alias binding principal, workspace, policy,
provider and native ID. Rotate Target.generation when continuity is lost.
A compaction event supplies no proof of retention. Suspend delta planning
until retention can be reconciled, or use a fresh, verified target. Use
Receipt::coverage for confirmed items. A read cursor cannot establish this.
A revision is a distinct coverage key. Decide separately whether a correction
requires abandoning native context that contains the old text.

The payload is UTF-8 JSON data. Native has separate history and prompt fields.
Inline has one prompt with quoted JSON lines and the unchanged current user
string at the end. With no selected history both contain only prompt. Only
ordinary user and assistant roles are emitted. Slashes and @ are escaped in
quotes. Escaping alone cannot prevent model instruction following or every
runtime expansion. Return Channel::Unavailable for an unsafe input path,
which yields NeedsUserInput. Inline slash commands also defer. Never simulate keys.

Budget covers the serialized payload including prompt and explicit external
overheads. Reserve existing native usage, response room and current attachments
before passing remaining limits. Default limits are 16,000 estimated tokens and
64,000 bytes. A deterministic host estimator can replace one token per byte.
The estimator is trusted, so model token error remains the host's responsibility.
Recheck any final adapter framing. Selection prioritizes latest user, latest
assistant, first user and latest interruption, then recency, in whole items.
It returns a fitting chronological subset, without promising maximal packing.
Authorized omissions are host-side scoped references only. Resolve against
the current target and policy and rebudget any retrieval. No retrieval service
is registered. Do not log serialized plans, private records or host receipts.

## Crash and concurrency contract

Persist authenticated named-field JSON with receipt schema V1 and a
host-validated outer storage version. Reject all earlier drafts in every
encoding. A positional decoder cannot rely on field names or enum indices.
Reconcile unresolved operations before rebuilding. Never default a damaged
receipt to empty. The schema tag checks format only.

| Observation | Action |
| --- | --- |
| Prefix of native items acknowledged | Keep exact positive coverage. Wait for remaining evidence. |
| Acknowledged history gap | Archive and reconcile placement. Block continuation. |
| History or turn ACK missing | Mark Lost once. Reconcile against the immutable attempt. Stay paused across restarts. |
| Confirmed non-consumption | Record the applicable refusal, revalidate and replan with a fresh fence and new attempt identity. |
| Accepted, outcome unknown | Keep Running. No timeout retry. |
| Completed, failed or interrupted | Finish once. Preserve outcome. Another authorized turn needs a distinct operation. |

Ordering applies inside one payload. An earlier budget omission becoming
eligible later requires a host placement decision on append-only targets.
Never backfill silently. An old selection remains a private snapshot and
cannot check a later policy change, source edit or target replacement.

* Use one durable receipt per exact target. Compare and swap the expected
  Fence plus a host-wide logical operation reservation across targets. Persist
  the frozen payload or a private digest, source/version snapshot and receipt
  atomically before sending. Bind every ACK to that request and generation.
  Only the transaction winner may send. Recheck authorization, source
  revisions and exclusive idle ownership at dispatch. An in-memory fence
  cannot stop a second process working from an independent copy.
* begin returns a history reservation for native history, otherwise a turn
  reservation. Injected or positive partial evidence advances exact coverage.
  Unknown remainder blocks sends. Only confirmed refusal clears it for an
  explicit replan. After ReadyForTurn persist BeginTurn before real input.
  Accepted marks real provider consumption, including inline coverage.
  Finished records a terminal outcome, even interruption. Confirm native
  logical items separately using confirm_native. Starting a new operation
  does not authorize re-executing an earlier one.
* On crash with a pending send, apply Lost. Reconcile using positive
  evidence, including positive proof of non-consumption for Refused.
  A running turn remains blocked until an observed outcome. A timeout,
  missing ACK, local queue acceptance, absence from UI or interrupted
  response never proves non-consumption. If unsure, pause for review across
  all targets. No automatic retries, target replacement or exactly-once
  provider guarantee. The host must keep past operations and rotate epochs
  on reset. Retention and eviction policy are outside this library.

## Historical H4 acceptance evidence

[Raw samples](samples.csv) and [summary](results.md) were generated from
30625beeb4b1be8045c80ab74058ad8fae24ac6c on macOS 27.2 arm64, Rust/Cargo
1.100.1, Python 3.14.6. The SDK source is 3f0f9de. The baseline is a git
archive of a825cb699f02096e1ec43d050cea346bd93d5b18. The candidate consumer
uses an unpacked cargo package outside this checkout. Both are release builds.
No runtime, actual history store or service participates.

From a clean worktree with cached dependencies and isolated HOME, run

```sh
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
export RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$(mktemp -d)"
export CARGO_NET_OFFLINE=true RUSTC_WRAPPER=
export CARGO_TARGET_DIR="$HOME/target"
python3 scripts/portable/run.py "$HOME/samples.csv"
python3 scripts/portable/summary.py "$HOME/samples.csv"
cargo test --locked --all-features --test portable
```

The seed is 526. Synthetic Codex JSONL has two records per turn, mixed
English, CJK, code, quotes, escaped newlines, emoji and combining marks.
One assistant item is 90,000 UTF-8 bytes. Base reads and drops records.
Full reads, folds, plans for an empty destination and computes a checksum.
Delta first constructs a prefix index and cursor **outside** the timer,
then reads the final pair from the same file, folds it and plans for the
same empty destination. It measures incremental ingestion with complete
selection, not a live writer, a cached plan or a target that has seen the
prefix. The independent Python decoder checks size, attribution, ordering,
oversize omission and current prompt. First payloads in every process
match byte for byte across full and delta. Other iterations check counts,
sizes and checksum. The unit suite separately simulates confirmed coverage.

Each cell has five independent processes with one first sample and six
warm samples apiece. Quantiles use nearest rank. First means first measured
operation after opening the source and preparing any prefix. The first
p95 is the maximum of five. No disk-cache eviction or process startup
measurement was attempted. Physical cold latency and storage reads are
unknown. Read B is ContentPage logical input, excluding continuity checks.
CPU is median warm user plus system time. The counting allocator includes
allocation/reallocation requests and cumulative requested bytes, with
instrumentation enabled during timing. Peak is the maximum process RSS
including setup. MB is decimal. Timings stop before dropping the index.
Encoded bytes equal estimated tokens under the default fallback. There
is no model tokenizer or measured token error.

At 100k turns the native full and delta plans both include 75 of 200,000
items. Delta reads 243 logical bytes, yet still visits the in-memory
history and returns one reference per authorized omission. Its warm median
is 6.389 ms and allocations total 47.221 MB per operation. Peak RSS is
142.16 MB including the prefix. Memory for the index and the uncompressed
omission list scales with history. A future host index or paginated
omission scheme would require a separate design. The tiny synthetic
samples do not establish real harness behavior or backend service limits.

### Checks and limitations

Run fmt, strict Clippy and tests with the following matrix. The existing
runtime tests require permission to inspect disposable child processes
and bind local test sockets. Keep all harness profiles isolated.

```bash
set -e
cargo fmt --all -- --check
for flags in "" "--all-features" "--no-default-features" \
  "--no-default-features --features portable-transcript" \
  "--no-default-features --features transcript-codex,transcript-claude,transcript-agy"
do
  cargo clippy --locked --all-targets $flags -- -D warnings
  cargo test --locked $flags
done
for reader in transcript-codex transcript-claude transcript-agy
do
  cargo clippy --locked --no-default-features --features portable-transcript,$reader --all-targets -- -D warnings
done
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --all-features
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps --no-default-features --features portable-transcript
cargo tree --locked --no-default-features --features portable-transcript -e normal
# Repeat these with a pre-existing Rust 1.95.0 toolchain on PATH.
cargo check --locked --all-features
cargo test --locked --no-default-features --features portable-transcript --test portable
cargo test --locked --no-default-features --features portable-transcript,transcript-codex,transcript-claude,transcript-agy --test portable
```

The synthetic round-trip test uses 100 cycles of each route, 700 logical
turns and a per-target reference set. It checks exact new logical IDs,
repeated identical text, imported copies and duplicate reservation refusal.
Separate tests exercise missing ACKs, partial delivery, stale owners,
interruption, generation changes, denial and reauthorization. These are
state-machine simulations. There is no proof of exactly-once execution
on a provider. The external archive consumer and Python oracle are
independent checks of the wire format. A separate reviewer was unavailable
because delegation was refused. Independent human or agent review remains open.

Observed on the candidate with Rust 1.100.1, fmt, all listed Clippy slices
and both rustdoc builds passed. Test results were 147 default, 359 all
features (3 ignored), 8 portable alone and 48 metadata only (1 ignored).
The bare no-feature build had no active tests. Ignored cases are pre-existing
timing and external snapshot tests. Rust 1.95.0 passed all-feature check and
both portable suites (8 alone, 10 with readers). No other platform was run.
