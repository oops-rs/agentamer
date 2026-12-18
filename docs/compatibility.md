# Compatibility

Agentamer 0.4.1 uses Rust 2024 and has an MSRV of 1.95. The locked graph
is checked with Rust 1.95.0. Use a Tokio runtime with I/O and time enabled
for PTY sessions and async harness operations.

## Operating systems

| Platform | Terminal and process support | Constraints |
| --- | --- | --- |
| macOS | Unix PTY, libproc generation identifiers, boot session UUID and child enumeration | Some inspection requires matching ownership. agy discovery invokes `/usr/sbin/lsof`. |
| Linux | Unix PTY, procfs start ticks and boot ID, child lists across all threads | Requires accessible `/proc`, including `task/<tid>/children` for child observations. Confinement or missing kernel support may limit inspection. |
| Windows | ConPTY, job objects, creation times, Tool Help snapshots | Requires a ConPTY-capable system. The `win` primitives also build without default features. The Claude inbox transport is Unix-only. |

Other Unix systems may support PTYs without process generations. Child
enumeration reports `Unsupported` on targets without an implementation.
OS snapshots are transient. PID and start-time resolution depend on the OS.
The CI targets are Ubuntu 22.04, macos-latest and Windows Server 2022.

## Harness capability checks

**Codex.** The local discovery test exercised `codex-cli 0.178.0` with an
isolated home. It checks strict App Server flags, command hashing and hook
discovery with competing project settings. The version gate accepts 0.x
versions with minor version 178 or higher. Passing the version gate alone
does not prove protocol compatibility. RPC tests use in-memory peers. The
WebSocket helper expects an already trusted local stream and does not verify
`Sec-WebSocket-Accept`. Model access and remote authentication require
separate deployment checks.

**Claude Code.** Tests cover overlay creation, synthetic approval and tool
events, and inbox framing over local Unix sockets. The inbox is undocumented.
Treat nonempty replies as sensitive and silence as inconclusive. Hosts
should verify hook fields and settings behavior against their own CLI.
The Windows inbox returns an unsupported connection error.

**Antigravity (agy).** Tests exercise settings generation, invalid IDs and
path construction without launching the agent. Resume IDs use UUID syntax.
Lock inspection relies on open-file information and advisory locking.
Conversation paths are metadata only. No database schema is assumed.

The portable suite does not certify any installed Claude or agy version.
An executable can read or update its normal profile unless the caller scopes
its environment and verifies how that particular runtime resolves settings.

## Agent Client Protocol

The [ACP v1 matrix](acp.md) is independent of the native harness features.
The [real agent probe](real-acp.md) covers agy 1.5.31 on macOS with a local
synthetic provider. Other ACP agents and Windows and Linux execution need
separate acceptance. Windows workspace writes are disabled. See the
[service limitations](acp-services.md).

## Optional transcript readers

Private formats can change independently of the harness control APIs.
See [Codex](codex-format.md), [Claude](claude-format.md), [agy](agy-format.md)
and [installed binary probes](real-transcripts.md). The agy harness itself
continues to provide paths without opening SQLite.

## Upgrading from 0.1.1

The [registry comparison](rc-compatibility.md) covers active normal feature
graphs, native source and external consumer behavior against published
0.1.1. See [real compaction](compaction.md) and [release gates](release-review.md).
The protocols use independent features. No umbrella flag silently adds
SQLite to a JSONL consumer. One application can enable acp and a single
transcript reader without selecting runtime.

## Upgrading from 0.2.0

The [0.3.0 downstream check](compat-030.md) compares the published version
with the unpacked local package. See [acceptance](acceptance-030.md) and
[application evidence](rc-evidence.md). The new content view is opt-in and
its tests use synthetic inputs. Runtime versions in the format notes are
historical evidence. Native operation still depends on the actual writer.

## Upgrading from 0.3.0

The existing 0.3 Cargo range includes 0.3.1. Update an exact pin explicitly.
Default features, normal dependencies and Rust 1.95 are unchanged. For an
existing lockfile run `cargo update -p agentamer --precise 0.3.1`.

- The default agy step window and content cursor layout remain unchanged.
  Persist trusted cursors with the same feature set and serialization format.
  The standalone binary probe checks agy content cursors in both directions.
  It does not establish compatibility across arbitrary Serde formats or
  changes to the enabled readers.
- [Wider agy windows](content-agy.md#choosing-a-step-window) require fresh
  cursors and separate rebuilds of any stored projections. Only retained
  windows can be checked later. Old edits can escape a rolling window.
- Consumers of content may see an additional working-directory block for
  an agy command, a Claude leaf ID and more specific summary origins.
  Match block variants rather than relying on fixed array lengths. Use
  physical positions, scope tool IDs by branch and choose the leaf in
  the application. Neither summary variant counts as a new compaction.
- If earlier output is cached, replay the affected content to fill new
  fields. Existing 0.3.0 metadata readers need no rebuild just for this
  patch. [Older 0.2 checkpoints](content-codex.md#upgrading-codex-metadata-checkpoints)
  may already contain misclassified child usage.

## Upgrading from 0.3.1 to 0.3.2

The 0.3 Cargo range includes 0.3.2. For an existing lockfile run
`cargo update -p agentamer --precise 0.3.2`. Default features, normal
dependencies and Rust 1.95 are unchanged. All additions are opt-in.

- `ContentCursor`, `ContentPage`, default content records and both cursor
  layouts are unchanged. `check-agy-cursors.sh` exchanges default agy
  cursors with 0.3.0 in JSON and bincode.
- `poll_agy` uses a new `AgyFollow` continuation, which a 0.3.1 reader
  cannot read. Keep it with the same source options, like any cursor.
  It ignores metadata-only writes to settled steps, which a widened
  `poll` window would report as Reset. See
  [following a live database](content-agy.md#following-a-live-database).
- `Kind` gains `Reasoning`. It is `#[non_exhaustive]`, so matches already
  need a wildcard arm. Only `reasoning_placeholders()` produces it, and
  metadata readers never do. Codex and Claude cursors made with it are
  bound to it, so a cursor from the other setting returns Reset. Cursors
  made without it are unchanged.
- `at_line` accepts only a line boundary of the current file. A Codex
  cursor built this way takes its scope from the first session header.

## Upgrading from 0.3.2 to 0.4.0

Set the Cargo dependency requirement to `0.4.0`. The default runtime
and Rust 1.95 minimum are unchanged. Review the [release notes](../CHANGELOG.md#040)
before reusing derived state. Rebuild headerless Codex projections with
the expected session, and handle optional tool labels on oversized
diagnostics. Store a new paired checkpoint for joint reads. Rebuild the
content view when switching reasoning modes.

Keep a live agy follow only while watching. Release its shared connection
with `release_cache()` before changing journal modes or replacing a
database. Serialized follows omit the live cache. See the
[follow documentation](agy-follow-live.md) for validation costs.
