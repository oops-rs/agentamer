# Changelog

## Unreleased

- Added the optional terminal-free ACP v1 client, strict session restoration,
  permission callbacks, opt-in host services and live metadata.
- Added a separate scripted ACP test feature and standalone consumer example.
- Added optional metadata-only Codex, Claude Code and agy readers, bounded
  incremental cursors, context summaries and opt-in tool fingerprints.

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
