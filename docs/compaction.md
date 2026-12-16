# Native compaction evidence

Run on macOS with installed Codex and Claude executables on PATH, Python 3.9+
and a populated Cargo cache. Both tests are strict. Select a single harness by
appending `codex` or `claude`.

```sh
python3 scripts/compaction.py
```

The driver creates disposable profiles and workspaces. It invokes the native
CLIs under sandbox-exec with an allow-listed environment and network access
restricted to the synthetic HTTP peer on loopback. It generates a small
offline Rust consumer with only the two JSONL features. No user transcripts,
production services, paid generation or global configuration changes are
needed.

## Results

Observed on Apple silicon during RC validation. Both JSONL tests alternated
three ordinary prompts with two manual compactions in the same conversation.
All model responses carried the same artificial usage. Thus any detection
based on a falling input size would have missed both boundaries.

| Runtime | Evidence | Peer calls | Counted generations | Summed input / output | Boundaries |
| --- | --- | ---: | ---: | ---: | ---: |
| Codex 0.178.0 | Real isolated CLI with actual compaction | 5 | 5 | 185 / 15 | 2 |
| Claude Code 2.1.347 | Real isolated CLI with actual compaction | 7 | 3 | 111 / 9 | 2 |
| agy 1.5.31 | Real isolated ACP session, synthetic checkpoint fixture only | See [ACP](real-acp.md) | | | Unverified on real CLI |

* Codex App Server accepted `thread/compact/start` twice, completing each
  operation through the normal turn lifecycle. The rollout contained two
  compacted records and zero legacy context_compacted notifications. Counts
  were two and four requests at the respective boundaries. The duplicate
  legacy representation is tested separately by the Codex synthetic suite.
* Claude print mode with `--resume` accepted `/compact` twice. Two
  compact_boundary records and two isCompactSummary injections yielded two
  full compactions. The primary log had three assistant records. The gateway
  served seven requests in all, so transcript counts do not cover every
  internal model call. The reader retained one and two counted generations
  at the two boundaries. Auxiliary records outside its supported projection
  produced diagnostics. This is partial observation, unsuitable for billing.
* No explicit checkpoint trigger was found in the installed agy ACP help or
  in the supported ACP v1 operations. The isolated MCP workflow does not
  demonstrate native checkpoint formation. See [agy format](agy-format.md)
  for the descriptor and synthetic step 23 tests. A successful restore or an
  application handover does not establish a native checkpoint. No empirical
  high-water mark was used to force one.

For each completed JSONL source the consumer reads one record per poll,
saves its cursor and aggregate at the first boundary, then exits. A fresh
process continues through the second boundary and exits again. A third
finishes the log and checks equality against an independent full scan. A
fourth verifies idle replay produces no events. Each run requires the same
native identity, two distinct boundaries, no counter resets and 37 input
tokens immediately before and after the last boundary. These observations
establish persistence and manual compaction behavior for synthetic replies.
They do not establish automatic thresholds, live context occupancy, real
model summary quality or production behavior.
