# Downstream compatibility with 0.2.0

Change the Cargo version requirement from `0.2.0` to `0.3.0` explicitly.
Cargo's 0.2 range excludes 0.3. Keep the same reader features and continue
using `Transcript::poll`, `Cursor` and `ContextSnapshot` for metadata.

## Source audit

Compared the crates.io 0.2.0 source (VCS `8293352`) with `48f9895` and its local 0.3.0 successor.
The default remains `runtime`. Native hosting, ACP and the context reducer
are unchanged. The metadata poll limit checks moved into a shared function
with the same bounds. Reader internals changed, including JSONL scanning
and native decoding. No existing public item removal, signature change or
metadata cursor field change was found in the source diff.

The new dependency-free feature `transcript-content` needs a reader to expose the
transcript module. It adds `Transcript::content()`, `ContentReader` with
`poll`, `latest` and `before`, plus `ContentCursor`, `ContentPage`,
`ContentRecord`, `ContentOrigin` and `Block`. Prefer explicit imports if
a glob now collides with a local name. Cargo can enable this API through
another dependency. Fetching payloads still requires an explicit call.
Store content cursors separately and keep payloads out of metadata logs.

The 0.3.0 reader retains a known Codex subagent scope across same-ID
resumes with sparse headers. It rejects late agy generations crossing a
committed step even when their IDs repeat, and discards partially decoded
generation fields on malformed wire data. Existing metadata cursors stay
readable. If an old reader already lost scope or committed inconsistent
order, rebuild from the beginning. A cursor does not repair old totals.
The unreleased 48f9895 content prototype used Text for agy query fallback
and Stop for error categories. See [evidence checks](rc-evidence.md)
before adapting consumers of that prototype.

At Senate `eca8ae4`, the workspace disables defaults and locks registry
0.2.0. The production `senate-machine` dependency requests `runtime`,
`acp`, `transcript-codex`, `transcript-claude` and `transcript-agy`.
It also uses workspace `rusqlite` 0.39 with `bundled`. The bridge adds ACP
and IPC inherits workspace settings. Machine dev dependencies add
`test-support` and `acp-test-support`. E2E also uses ACP test support.
The probe models the production feature union.

## Reproduce

From this checkout with Python 3.12+, a trusted archive built from the clean current Git HEAD and a populated
Cargo cache, run

```sh
python3 scripts/check-030-compat.py target/package/agentamer-0.3.2.crate
```

The temporary host resolves exact registry 0.2.0 and 0.3.0 offline, checks
their pinned checksums, then switches to the unpacked archive. The patch
must match the 0.3.0 normal and build graphs. A second path dependency enables content in the last run.
All runs exercise native ID checks, a Codex command hash, ACP configuration
and the spawn symbol without starting a child agent.

Each reader sees three synthetic requests. The host compares the first
one-record checkpoint byte for byte, resumes the published cursor and
snapshot on the same files, checks EOF and compares the full serialized
summary with both a fresh scan and the baseline. The content-enabled
dependency also calls `latest`. The host checks normal and build dependency
trees and a single bundled SQLite stack. Separate minimal reader graphs
check the effect of toggling content without runtime or host dependencies.

This samples API and wire compatibility on the host target. It does not
build Senate, test live sessions, validate every persisted state or check
other platforms.


## Acceleration follow-up

The [six-build comparison](transcript-acceleration.md) records the
target-specific SHA dependency delta and the Windows resolver control.
The external host still requires exact equality of metadata results.
For normal and build dependencies the checker compares package and
enabled feature sets, allowing the six reviewed pure-Rust packages and
typenum feature on matching agy targets. JSONL now names the existing
memchr package directly. Use [cross-build parity](simd-parity.md) to
verify cursor exchange with the original 0.3.0 candidate.
