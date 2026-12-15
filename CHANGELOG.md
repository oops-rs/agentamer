# Changelog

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
