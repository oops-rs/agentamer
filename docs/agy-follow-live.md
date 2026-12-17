# Live agy follow validation

Pass each successful `poll_agy` call's `next` directly to the next call.
Serializing a copy for recovery is fine. Deserializing on every iteration
forces a historical scan. Reusing an older continuation or polling two
clones is safe, but only one call gets the saved cache.

## What is checked

The [follow contract](content-agy.md#following-a-live-database) still
applies. The implementation below supersedes the description of an
unconditional shape scan. A tracked step is always read by index. For
settled rows the evidence remains index, type, status, format and payload
length. Deletion, backfill or a changed shape returns `Reset`. An
equal-length payload replacement or metadata-only edit outside the
tracked set remains invisible. This includes changes to projected
metadata. Use a fresh scan when those edits matter. As before, digests
and SQLite consistency checks assume ordinary SQLite writers and a
trusted database directory. They cannot authenticate files against
tampering.

## Live state and costs

A live continuation may retain a read-only SQLite connection with its
page cache. It holds no transaction between polls. The auxiliary Rust
cache contains page numbers, counts, child links and per-index shape
digests. Neither cache is serialized. Drop the continuation to release
the connection and its cached pages. The serialized fields and the
`bytes_read` accounting for fetched tracked and new blobs are unchanged.
Measure SQLite and WAL reads separately.

* On the same connection an unchanged `PRAGMA data_version` lets idle
  and catch-up polls reuse prior validation. The reader checks source
  binding, root identity and tracked rows on every poll.
* On reaching the end in a live WAL epoch, one SQLite `dbstat` traversal
  builds the steps page map. This initialization and the memory cost
  scale with the table. Each map is limited to 262,144 entries.
* A stable WAL append or historical update checks the new committed
  frames and affected step leaves, plus ordinary identity and tracked
  reads. It can inspect up to 4,096 frames of 4,096-byte pages. A leaf
  can hold several steps. A change to a different table also contributes
  WAL frames.
* A missing cache, the first write after an empty or truncated WAL,
  WAL recycling, schema changes, unsupported layouts, some tree splits
  or deletions, a changing snapshot, and exceeded bounds can all require
  the full shape scan. The next page map build can add a second table
  traversal. Writes during partial catch-up can also require rescanning.
  There is no worst-case constant bound across checkpoints or restarts.

## Why an append cannot mask a deletion

A second read-only connection samples the WAL header and committed frame
count with `wal_checkpoint(NOOP)` around snapshot acquisition. The reader
checks the epoch and frame salts, then checks the sample again after
reading the delta. A physical WAL file can include uncommitted frames.
Its length alone never establishes a commit.

The optimization starts from a fully consumed table with an integer
rowid alias. Every old interior child must remain in place. Newly
referenced leaves must have frames. Rewritten leaves supply physical
rowids and counts, while SQLite supplies all row values. Overflow pages
are tracked because a trailing column can live there. A modified known
overflow page forces a scan.

The net increase in leaf cell count must equal the number of keys above
the old edge. All keys at or below that edge in rewritten leaves must
be known tracked keys or match cached shapes. With unique integer keys,
a missing old key would require a compensating backfill, which fails
that membership check. Failure to establish the proof invokes the
original aggregate check. A proven shape mismatch returns `Reset`.
