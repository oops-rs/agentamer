# Live agy follow validation

Pass each successful `poll_agy` call's `next` directly to the next call.
Serializing a copy for recovery is fine. Deserializing on every iteration
forces a historical scan. Reusing an older continuation or polling two
clones is safe, but only one call gets the saved cache.

## What is checked

The [follow contract](content-agy.md#following-a-live-database) still
applies. A tracked step is always read by index. For
settled rows the evidence remains index, type, status, format and payload
length. Deletion, backfill or a changed shape returns `Reset`. An
equal-length payload replacement or metadata-only edit outside the
tracked set remains invisible. This includes changes to projected
metadata. Use a fresh scan when those edits matter. As before, digests
and SQLite consistency checks assume ordinary SQLite writers and a
trusted database directory. They cannot authenticate files against
tampering. Replacing a database in place outside SQLite can leave its
shared-memory header unchanged. Before reusing a connection, the reader
checks main-file length and modification time, Unix change time where
available, and the WAL header. A mismatch discards the connection and
validation cache. These checks cannot prove continuity for arbitrary
external rewrites. Stop the watcher and rebuild after such a replacement.

## Live state and costs

A live continuation may retain a read-only SQLite connection with its
page cache. It holds no transaction between polls. The auxiliary Rust
cache contains page numbers, counts, child links and per-index shape
digests. Neither cache is serialized.

Keep a live follow only for an active Watch. A shared SQLite lock can
prevent checkpoint-on-close and removal of `-wal` and `-shm` sidecars.
A journal mode change can return `SQLITE_BUSY`. An unlinked file can
continue using disk space on Unix, and other systems can refuse a rename
or deletion. Allow for three open file descriptors, a shared-memory
mapping, and roughly 2 MiB of SQLite page cache in addition to the Rust
maps. Actual use depends on the platform and database.

Call `follow.release_cache()` on the latest continuation when idle. It
releases the idle cache shared by all clones and preserves the checkpoint.
Dropping every clone also releases it. An in-flight poll can still return a
new continuation with its own cache. After release, the next poll rebuilds
validation state from the saved checkpoint. The serialized fields and the
`bytes_read` accounting for fetched tracked and new blobs are unchanged.
Measure SQLite and WAL reads separately.

* On the same connection an unchanged `PRAGMA data_version` lets idle
  and catch-up polls reuse prior validation. The reader checks source
  binding, root identity and tracked rows on every poll.
* On reaching the end in a live WAL epoch, or after a write forces a scan
  while steps remain unread, one SQLite `dbstat` traversal builds the
  steps page map with the step indexes in each leaf. This initialization and the memory cost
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
  traversal. The first write during partial catch-up scans once. Later
  writes use the page map even with steps beyond the page or `through`.
  There is no worst-case constant bound across checkpoints or restarts.

### Checkpoint rebuilds

After a WAL change invalidates the page map, an unrestricted live follow
with a stable WAL snapshot still validates the full prefix. For a prior
steps tree of 512–2,560 non-overflow pages, the connection temporarily
requests that many 4 KiB cache pages plus 32, so the subsequent dbstat
traversal can reuse pages. The prior page count is only a sizing hint.
The old cache setting is restored before retaining the connection. Larger
trees, serialized restarts and polls with `through` retain the usual budget.

In the synthetic macOS Plan C benchmark (`wal-rollover`, 2,000 planner
steps of 3,900 text bytes), database and WAL syscall bytes fell from
16,470,376 to 8,253,800 compared with 0.4.0. Warm process peak RSS rose
from about 9.9 to 18.0 MB. At 10,000 steps rollover still read 82,145,640
bytes. Steady `wal-append` read 82,364 bytes in both versions at both sizes.
These are reads delivered to the process. Cold storage cost is unknown.

## Why an append cannot mask a deletion

A second read-only connection samples the WAL header and committed frame
count with `wal_checkpoint(NOOP)` around snapshot acquisition. The reader
checks the epoch and frame salts, then checks the sample again after
reading the delta. A physical WAL file can include uncommitted frames.
Its length alone never establishes a commit.

The optimization needs an integer rowid alias. Steps above the consumed
edge may be unread. Every old interior child must remain in place. Newly
referenced leaves must have frames. Rewritten leaves supply physical
rowids and counts, while SQLite supplies all row values. Overflow pages
are tracked because a trailing column can live there. During initial traversal, the cell rank in the ordered tree identifies
the step key owning each chain. For rewritten leaves, detach the affected
old chains before rebuilding from current cell pointers, WAL frames and
unchanged links. A page can then be reused by a different step in the same
commit. A write to a still-referenced overflow page also rechecks its owner
even if the leaf was untouched. Unreferenced pages need no shape check.
Missing links, duplicate ownership or inconsistent structure force a scan.
See the [pending step benchmark](plan-c-bench/churn.md).

Rewritten and new leaves must hold as many keys at or below the consumed
edge as the replaced leaves did. All of those keys must
be known tracked keys or match cached shapes. With unique integer keys,
a missing old key would require a compensating backfill, which fails
that membership check. Failure to establish the proof invokes the
original aggregate check. A proven shape mismatch returns `Reset`.
