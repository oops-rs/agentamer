# Reading agy step content

Enable `transcript-agy` and `transcript-content`. Use `Transcript::content()`
on an explicit root database. The [metadata reader](agy-format.md) describes
the same SQLite guards, schema and recovery requirements. Each call uses a
fresh read-only transaction. Ordinary SQLite coordination may create
-shm and -wal sidecars in the authorized directory. Content pages read steps only. Keep using
`Transcript::poll` for generation usage and trajectory metadata.

## Pages

* Start with `latest` or poll a default cursor. Poll `next` for newer steps,
  including after an empty page. Pass `earlier` to `before` for older ones.
  Both directions return ascending step order. An absent earlier cursor
  means no older step in this snapshot. Check `more` for newer steps.
* One unit of `Limits.records` is a whole SQLite step. Position is twice
  the native index. Index 0 holds the first event and index 1 any result or
  interruption. These pairs stay together even at a one-step limit.
  Cleared or internal rows can have empty blocks. SQLite exposes committed
  rows and pending is false even when a tool is still running.
* The page admits one whole step for progress. The byte budget counts
  metadata plus payload. `bytes_read` also counts up to one lookahead,
  two verification rows and, on reverse reads, one predecessor for the earlier
  edge. Forward reads reuse the already verified predecessor in the same
  SQLite transaction. Each
  is capped by `record_bytes`. Oversized blobs are skipped in SQL.
  SQLite page traffic and root identity checks are outside this count.
* Keep `record_bytes` fixed. The forward cursor verifies the last two
  steps when available. The reverse cursor verifies the first step and
  its predecessor. A changed digest, missing anchor or changed root
  identity requires rebuilding on `Reset`. Same-size edits to skipped
  blobs and changes outside these windows can escape detection. Rescan
  for exact reconciliation. Cursors contain sensitive equality evidence.

## Projection evidence

Compared Senate's agy timeline decoder with embedded protobuf descriptors
in the local agy executable, using the method in the format notes. The
following tag paths describe this private format. Tests use synthetic
databases, including the 65,536-byte user fixture in `transcript_bench.rs`.

* User 19 joins text items 3.1 with newlines, falling back to response 2
  then query 1. Only that query fallback uses Block::Query. A query is
  not evidence of a consumed message. Client message ID is 19. File and directory scopes use
  item 2, path 1 or 2, URI 5 or legacy path 1. Legacy images 5 carry URI
  4 and MIME 2. User media is 9.
* Planner 20 prefers modified response 8 over 1 and message ID 6 over
  provider ID 15. Stop reason 12 is represented as `agy:<enum number>`.
  Media is 20. Thinking, raw thinking and signatures are excluded.
  System message 114 exposes text 1 and media 6. Treat these as sensitive.
* Completed checkpoint 30 projects intent 4, session summary 5 and code
  change summary 6 when present. Error message 24 exposes user error
  3.1 only when visibility 5 is true, falling back to step error 31.1.
* Tool metadata 29 overrides 4 for name and JSON arguments. Original ID
  correlates the call with its result. Result 140.2 exposes output 1,
  media 4, full output URI 7 and typed RunCommand payload 6 with command
  line 6 and working directory 7. For terminal `run_command` steps with
  the exact RunCommand Any type URL, these independent strings appear
  only on the call after raw arguments. Duplicate, wrong-wire or invalid
  UTF-8 cwd fields are skipped when the message framing is valid.
  Step error 31.1 remains separate from output. JSON-only commands,
  edit paths, targets and replacements remain in raw Arguments. There is
  no JSON dependency in this feature pair. No separate stderr is inferred.
* Common Media uses MIME 1 and URI 5, source URI 25 or media ID 8.
  References are opaque. Inline bytes, thumbnails, opaque blobrefs,
  structured results, separate SQL detail columns and child trajectories
  are outside this projection. Nothing follows a reference.
