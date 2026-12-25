# Changelog

## 0.6.2

- `codex::Server::start_with_config` places the dedicated app-server in its own
  Unix process group (matching the existing Windows Job Object containment) and
  exposes `Server::stop_group` (`std::io::Result<()>`) to terminate the server
  and its process group and reap the leader. Dropping `Server` or failing/timing
  out during startup also cleans up the Unix process group.
- Added `harness::HttpServer` and `codex::SessionConfig::add_http_server` (with
  alias `http`) to configure Streamable HTTP MCP servers (`url`,
  `default_tools_approval_mode`, and optional `bearer_token_env_var`) so
  short-lived bearer tokens can travel via `SessionConfig::env` instead of `-c`
  command-line arguments.
- No existing Rust type or signature changes.

## 0.6.1

- `OSC 7501` follows the public
  [program status protocol](https://www.superlogical.com/rex/docs/build/program-status),
  revision 0.4. The earlier private form (`7501;blocked;kind=...;message=...`)
  is no longer read: programs that send it have to use
  `7501;state=blocked:kind=...`.
- The host answers the `7501;?` support query, with or without a viewer.
- Queries and invalid reports no longer silence `OSC 9;4` and `OSC 133` hints.
  After a shell prompt, `OSC 133` marks count again, so the last result does
  not hide that the next command runs.
- Reports with an `id` have their own records. `take_program` gives `blocked`
  or `working` if any record is, so an idle root never hides a busy child.
- `working`, `blocked` and `idle` end with the program, at a shell prompt and
  on a full reset. Hosts that call `Tty::drain` need no change. Others call
  the new `Emulation::program_exited` when the program exits.
- Overlong and cancelled `OSC 7501` sequences no longer reach the viewer.
- No existing Rust type or signature changes.

## 0.6.0

- Read an agy sub-agent conversation with
  `Source::expect_session(child).agy_child_of(parent)`. The host names each
  child and its parent, and the database must record that parent. Reading a
  parent never opens or lists its children, and sub-agent databases stay
  `Unsupported` without this call. `Source::agy_lineage` returns the recorded
  IDs. Child events are marked `sidechain`.
  [Sub-agents](docs/agy-format.md#sub-agent-conversations).
- Known Claude Code and Codex bookkeeping records are now `Kind::Metadata`
  without blocks, instead of `Diagnostic(UnknownRecord)` or `Unsupported`
  placeholders. Codex content also projects MCP calls and viewed images.
  Unlisted types still report `UnknownRecord`. Codex auto-review usage is
  recognized but not counted. Claude images in messages count as messages.
- `ToolCategory` and `Event::tool_category` give Claude, Codex and agy tools
  shared categories for display and counting.
  [Tool categories](docs/transcripts.md#tool-categories).
- Existing cursors stay valid. Records already stored keep their old kind:
  rebuild a projection to apply the new ones. Hosts that count diagnostics
  will see fewer.
- Claude reasoning summaries accept documented model IDs from Claude 4 on
  instead of a fixed list, so new models no longer need a release. This adds
  Claude Opus 5.6 and Sonnet 5.6. The feature and `reasoning_summaries()`
  stay opt-in, and unrecognized IDs stay hidden. Rebuild stored projections
  to fill placeholders already read.
  [Provider requirements](docs/provider-projection.md).
- Live agy follows no longer rescan all consumed steps on every write while
  steps remain unread, including reads bounded by `through`. The first such
  write scans once and maps the pages.
  [Costs](docs/agy-follow-live.md#live-state-and-costs).

## 0.5.2

- Enable `codex-duplex` for authenticated loopback WebSocket connections to
  Codex app-server. The new reader delivers notifications and approval requests
  in wire order, including those received before a matching RPC response.
- Client and server request IDs are tracked independently, with up to 64
  outstanding requests per direction. Hosts decide approvals, verify turn and
  thread identity, and reconcile interrupted requests before retrying.
- The existing sequential client and default features are unchanged.
  See the [duplex guide](docs/codex-duplex.md) for migration and limits.

## 0.5.1

- JSONL continuations verify the first and last 4096 committed bytes.
  Stable mutable files can opt into full-prefix verification per bookmark
  with `Source::verify_jsonl_prefix()`. This can be expensive on long files.
- Resume unchanged 0.5.0 JSONL bookmarks in default mode, upgrading their
  anchors during the poll. If the file grew before upgrade and the old
  windows did not cover the prefix, rebuild on Reset. Metadata also rejects
  shrinkage above a partially consumed edge. See [continuity](docs/transcripts.md).
- No feature default changes. `portable-transcript` remains opt-in.

## 0.5.0

- Added opt-in `portable-transcript` for versioned host-authorized items,
  bounded history selection and per-target delivery receipts. Existing
  runtime and reader defaults are unchanged.
- Inline context requires explicit acceptance of retention and possible
  auxiliary requests. Delivery, access checks, queue ownership, storage
  and reconciliation remain with the host. See [integration](docs/portable/README.md).
- Codex request continuity does not guarantee native history display.
  Claude Code and agy can retain inline history in their transcripts.
  Unknown delivery pauses for reconciliation. Reject unpublished draft
  receipts and revalidate authorization before every send.

## 0.4.1

- Added `terminal::prompt::trust_keys` to encode a person's explicit trust
  or exit choice on Claude Code's numbered and wrapped workspace dialogs.
  The worktree option trusts the whole repository. The function returns
  keystrokes without sending them. `permission_key` is unchanged.
- Claude `expect_session` now skips leading rows until a valid main-session
  ID confirms the source. A conflicting ID returns `SessionMismatch`.
  Pinned reverse reads and seeks can use one extra byte budget to check
  the prefix. See [session scope](docs/content-claude.md#session-scope).
- Codex freeform `apply_patch` calls expose ordered file paths in
  `Block::Diff`. The full input remains in `Block::Arguments`.
- Live agy follows can reuse more SQLite pages during WAL rebuilds,
  reducing repeated reads at the cost of a temporary cache increase.
  [Rebuild limits](docs/agy-follow-live.md#checkpoint-rebuilds).

## 0.4.0

- Codex `expect_session` now scopes headerless **metadata and content**
  reads. The registered thread and unscoped rows are retained, while
  explicit foreign IDs are skipped. Rebuild affected usage and search
  checkpoints to remove previously included foreign evidence.
- Positioned JSONL `Diagnostic(Oversized)` events can now carry `call_id`
  and `tool_name` from a bounded 4 KiB prefix. Treat these fields as hints.
- `AgyFollow` can retain a shared read-only SQLite connection and page
  cache across polls. Clones share these resources. Call `release_cache()`
  when idle to release locks and file handles without losing the checkpoint.
  Live validation can reuse SQLite change information and track WAL overflow
  pages. Restart, partial catch-up and WAL rollover can still require a
  full shape scan. [Resource and consistency limits](docs/agy-follow-live.md).
- Added the opt-in `transcript-reasoning-summaries` feature. Call
  `reasoning_summaries()` explicitly to include supported Codex and Claude
  provider summaries at placeholder positions. Hidden, encrypted, redacted
  and unverified reasoning remains excluded. Metadata reads stay separate.
  [Provider requirements](docs/provider-projection.md).
- Added `poll_both` and `BothCursor` for independent metadata and content
  projections from a shared forward scan, plus JSONL `at_end` and
  `line_boundary`. Added user-text classification and delivery unwrapping
  helpers and `codex_shell_output()` for bounded shell header removal.

## 0.3.2

- Added `ContentReader::poll_agy` with a separate `AgyFollow` continuation.
  It rereads pending and recent agy steps and returns them again when they
  change, and checks the shape of every other consumed step without reading
  blobs. A rewritten type, status, format or payload length, a deleted step
  or a backfill returns Reset. Metadata-only writes do not. Pending steps
  are tracked within a count and `limits.bytes` budget. Older ones and
  unknown statuses are summed, so their later change returns Reset.
  `agy_follow` joins after a rendered step. See
  [following a live database](docs/content-agy.md#following-a-live-database).
- Added `ContentReader::at_line` to resume JSONL content at a line boundary
  checkpointed by the application.
- Added opt-in `ContentReader::reasoning_placeholders` and `Kind::Reasoning`.
  An empty record marks Codex reasoning and Claude thinking without exposing
  text, signatures or sizes. In Claude it takes a content index, so later
  records in that line move up by one. Cursors made with it bind to the
  setting. Off by default, with unchanged cursors.
- Default content output and the 0.3 cursor layouts are unchanged.

## 0.3.1

- Preserved the 0.3.0 default agy content cursor layout, including positional
  serialization. See the [upgrade notes](docs/compatibility.md#upgrading-from-030).
- Added opt-in bounded agy step checks and revalidation of retained content
  windows. The default remains two steps. A width change requires a rebuild.
- Exposed agy step activity, typed command working directories and a Serde
  view of requested tool fields. Added Claude leaf IDs and distinct origins
  for stored and injected summaries. Existing metadata APIs remain separate.
- Documented the need to rebuild potentially misclassified Codex 0.2
  checkpoints and the distinction between physical positions and UI numbering.

## 0.3.0

- Added explicit content pages for selected Codex, Claude and agy sources.
  Combine `transcript-content` with a reader. Existing metadata consumers
  keep the same defaults. See [privacy and limits](docs/content.md).
- Read physical history, the newest page, older pages or incremental appends.
  Native IDs and ordered blocks support application-owned tool correlation.
  Content is sensitive. Attachment references are inert and reasoning bodies
  are excluded.
- Keep content bookmarks separate from 0.2 metadata cursors. On Reset discard
  the affected projection and reconcile from a trusted source. Historical edits
  outside the validation horizon still require a fresh scan.

- Kept metadata cursor encoding and default features. Preserved Codex child
  scope across sparse resume headers, rejected out-of-order agy replay and
  removed partial generation IDs from malformed records.
- Distinguished agy query fallback and Claude error provenance. Avoided an
  extra read of the verified agy predecessor on append. See the
  [0.3 compatibility guide](docs/compat-030.md).

- Accelerated forward and reverse JSONL scans with memchr and scoped
  hardware SHA-256 dispatch to the agy reader on little-endian AArch64
  macOS and Linux. Digest formats and validation windows are unchanged.
  See [performance and build costs](docs/transcript-acceleration.md).

## 0.2.0

- Added the optional terminal-free ACP v1 client, strict session restoration,
  permission callbacks, opt-in host services and live metadata.
- Added a separate scripted ACP test feature and standalone consumer example.
- Added optional metadata-only Codex, Claude Code and agy readers, bounded
  incremental cursors, context summaries and opt-in tool fingerprints.

- Kept the default native runtime unchanged. ACP and each transcript
  reader are independent opt-ins. Only the agy reader adds SQLite.
- ACP starts with a cleared agent environment and disabled host services.
  Reads, writes and terminal creation require individual asynchronous
  authorization separately from tool permissions. Explicit resume policies
  expose fallback and reject ambiguous recovery.
- Windows workspace writes remain disabled. Terminal containment and
  descendant cleanup depend on the platform. Transcript reconciliation
  is bounded and native logs can omit provider requests. Applications
  must retain delivery, history and recovery policies. See the
  [release checklist](docs/release-review.md).

## 0.1.1

- Fixed Windows process inspection and child enumeration to check `win::alive`
  (`GetExitCodeProcess == STILL_ACTIVE`) so exited processes with open kernel
  handles (such as held `Child` or ConPTY handles) are never reported as live
  or childless.
- Skipped the optional local Codex capability test when an older `codex-cli`
  is installed unless `AGENTAMER_REQUIRE_REAL_HARNESSES=1` is set.
- Updated macOS CI runner labels to `macos-latest`.

## 0.1.0

Extracted from `oops-rs/senate` at `29cffb08b91644eb2e25e2d40bed8415fbb0c990`
using the history of `crates/senate-host`.

- Made the crate independently buildable with its own MIT license, manifest and lockfile.
- Replaced host command heuristics and localized summaries with structured
  hook diagnostics and an optional ownership predicate. Removed host-specific
  environment names and Windows job and thread names.
- Added `ChildState`, `BoundProcess::children_state()` and conservative
  `childless()` checks for process supervisors.
- Validated native resume IDs, exposed agy's scoped conversation path and
  distinguished failed and interrupted Claude tool completions.
- Added independent `process`, `pty`, `terminal`, `codex`, `claude` and `agy`
  features alongside the default `runtime` and optional `test-support`.
