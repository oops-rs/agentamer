# Explicit native content reading

The 0.3.0 content feature is additive to the [0.2 metadata interface](transcripts.md).
To read sensitive text, enable `transcript-content` **and** at least one native
reader, then call `Transcript::content()`. No new crate dependencies are needed.
The flag on its own enables no parser. Rust feature unification can make the
method available to other callers. A method call is still required. No existing
metadata API returns blocks.

```toml
[dependencies]
agentamer = { path = "../agentamer", default-features = false, features = ["transcript-claude", "transcript-content"] }
```

Choose one file in a trusted tree. For a new view, get the latest page,
save its forward edge, then follow the separate earlier edges for backscroll.

```rust
use agentamer::transcript::*;
fn inspect(path: &std::path::Path) -> Result<ContentCursor, Error> {
    let file = Transcript::open(Source::claude(path))?;
    let view = file.content();
    let limit = Limits { records: 48, ..Limits::default() };
    let tail = view.latest(limit)?;
    let live = tail.next;
    for record in tail.records {
        // Consume only allow-listed blocks in an authorized view.
        let _position = (record.event.position, record.event.index);
    }
    if let Some(edge) = tail.earlier {
        let older = view.before(&edge, limit)?;
        // Prepend older.records. Retain older.earlier for subsequent pages.
        drop(older);
    }
    Ok(live)
}
```

For historical replay use `view.poll(&ContentCursor::default(), limit)`.
To resume JSONL content where the application's own checkpoint stopped,
call `view.at_line(offset, limit)` with a byte offset at a line boundary:
zero, or just after a newline. The returned forward cursor is the same
kind `poll` returns, bound to the bytes before it. A Codex scope comes
from the first session header, as for a reverse seek. For Claude, use
`expect_session` so the reader can confirm the root before the seek boundary.
A conflicting main-session ID returns `SessionMismatch`. For agy use
[`poll_agy`](content-agy.md#following-a-live-database).
For JSONL, `view.at_end(limit)` seeks to the byte after the last newline,
or zero if there is none. It scans the unfinished suffix backwards in bounded
chunks of up to `min(limit.bytes, 8192)` bytes, so a long suffix can take more than one byte budget. Cold Codex seeks
also inspect a bounded first line for scope. `cursor.line_boundary()` returns
a byte offset only for a complete edge. Store the opaque cursor for validation.
An offset imported with `at_line` binds to today's bytes, with no proof that
the previous file matched.

For live reads use the last committed forward cursor. Process one bounded
page, persist the cursor atomically with application changes, then poll
again while more is true. When caught up, wait for the host's next refresh.
Each page is owned. Drop it before requesting more to bound retained memory.
Ordinary page cursors hold no open resources. A [live agy follow](agy-follow-live.md)
can retain a read-only connection and cached pages between calls.
Cancel between calls and run blocking work off any asynchronous executor.

The [standalone consumer](../examples/content_pages.rs) creates synthetic
sources, pairs calls and results across pages, checks an attachment and
error followed by a clean stop, and reads a sparse SQLite step. Run it with

```sh
cargo run --locked --no-default-features --features transcript-content,transcript-codex,transcript-claude,transcript-agy --example content_pages
```

## Joint forward scans

Use `view.poll_both(&BothCursor::default(), limit)` when the same consumer
needs both projections. Keep the returned `next` with both sets of derived
state. Poll again while `more` is true, even if one projection was empty.
If either projection fails, the whole poll fails and neither cursor advances.
In-band diagnostics still belong to their individual projections.
JSONL shares the line scan, envelope and JSON tree. SQLite merges steps and
generations in one read transaction and shares each buffered step. The two
decoders can still classify that step differently. This API does not track
revisions like `poll_agy`.

Use `page.metadata.events` for accounting. Cumulative values are recorded
provider counters without rebasing. Use `page.content.records` for display.
Positions identify physical evidence. Within-unit indexes, item counts and
page boundaries can differ. Each inner continuation also works with its
standalone reader. To resume a joint poll use only the paired continuation,
never splice independently advanced cursors. On reset rebuild both views.
The outer `bytes_read` counts logical input once. See the
[measurements](plan-c-bench/README.md) for syscall bytes and fallback costs.

## Ordering, coverage and identity

* Content is physical evidence in native source order, including duplicate
  UUIDs, mirrors and branch records. The metadata path separately reconciles
  usage and compaction representations. Never feed a content stream to a
  billing counter. Keep the two cursor types separate.
* Position is the JSONL record's byte offset or twice the agy step index.
  Index orders projected events within that unit. Use the source incarnation
  plus this pair as a replay key. Index can differ from metadata projection.
  Replaying an uncommitted page against the same bytes is deterministic.
  Timestamps never resolve ties. Scope call IDs to the selected session
  and branch. Keep an application-owned map of unresolved IDs or request
  earlier pages. A result may have no available call. Never fabricate it.
* `ContentOrigin` identifies Codex event notifications and Claude attachments.
  ClaudeSystem and ClaudeAssistantError distinguish the sources of errors.
  Block::Query marks agy query fallback. Block::ErrorClass and Block::Stop
  carry separate evidence. A message can also be mirrored by a notification. A physical
  record alone cannot prove authorship, delivery or successful work.
  Preserve sidechains and parent links when reconstructing a branch.
  Model, turn, cwd and parent associations absent from a record may require
  earlier history. No global reconstruction or implicit index is built.
* Use `expect_session` to bind a known ID and check `next.session_id()`.
  A Codex reverse seek inspects a bounded first line for thread identity
  and subagent scope. Without a usable header this information can be
  unknown. Without a header, an explicit Codex `expect_session` supplies
  the scope, including on a page of entirely filtered rows. Records with
  a different thread ID are skipped. An incompatible session header still
  fails validation. Pinned Claude reads skip the prefix before the first
  matching main-session record. Later rows may omit the ID and sidechain
  IDs can differ. See [Claude scope](content-claude.md#session-scope).
  Pinning identity never replaces access control over the whole file.
* Read [Codex](content-codex.md), [Claude Code](content-claude.md) and
  [Antigravity](content-agy.md) for supported private formats. The evidence
  in this iteration is synthetic and source-derived. No personal profiles,
  production data, live agents or paid model calls participated.

## Limits and recovery

Limits are in source units, not projected messages. Defaults are 256
lines or steps, a 16 MiB byte target and 8 MiB per record. Keep record_bytes
fixed. For JSONL allow at least record_bytes + 2 bytes to include delimiters.
An insufficient window can return InvalidLimits. JSONL uses the shared
forward scanner, and a reverse scan reads from the right in chunks up to
32 KiB, joining only a spanning line. Cold Codex seeks additionally inspect
at most one header within the same per-record limit. bytes_read counts
logical forward bytes and fetched reverse chunks, excluding continuity
anchors and unused buffer reads. SQLite limits include bounded verification
and lookahead work described in the format notes.

A physical record stays whole. Pages stop after reaching 16,384 projected
blocks or the JSONL event cap of 65,536, allowing the last unit to finish.
Content JSON trees with over 4,096 array entries and object fields in total
are diagnosed as oversized before block expansion. Claude also caps direct
content arrays at 256. Compacted replacement history stays outside the
projection. Large byte budgets can produce larger in-memory strings and
vectors. Measure actual costs with the [release controls](content-bench/README.md).

An unterminated line waits for a newline, including split UTF-8. Idle
polls can reread an incomplete fragment. Invalid terminated records advance
with positioned diagnostics. Oversized lines drain in bounded windows.
A tool diagnostic may include a call ID and name from the first 4 KiB.
Treat them as hints from incomplete input. Recovery can reread this prefix
outside the logical byte count. No prefix is stored in the cursor.
A reverse page may be empty while earlier is present. Follow earlier until
None for history, including across long unfinished tails. Poll next to
continue forward. During a long tail the forward cursor may first need
bounded steps to locate the original record start. Check more even on an
empty page. A forward drain bookmark belongs to poll, a reverse drain
bookmark to before. Treat unexpected cursor direction as InvalidCursor.

Persist only trusted versioned state. On Reset discard both edges and
derived state for that source, reauthorize and rebuild. A missing file,
busy database or failed read leaves the caller's cursor unchanged.
JSONL checks identity, length, equal-length modification time and SHA-256
anchors over the first and preceding 4096 committed bytes, counting overlap
once. For stable mutable files, `Source::verify_jsonl_prefix()` covers all
bytes up to each edge at linear cost per edge. See [H6](h6/README.md)
for upgrade, reverse paging and concurrency limits. SQLite rechecks adjacent
row digests. The [agy reader](content-agy.md) can extend its default
two-step window and separately verify saved forward edges. Arbitrary old in-place edits, timestamp preservation and
backfills outside the reconciliation window require a fresh scan. Polling
different pages is not a single frozen snapshot.

## Privacy and integration

Only caller-selected sources are opened. Attachment references, commands
and diffs are inert untrusted data. Hidden reasoning, embedded media bytes
and replacement histories are excluded. To keep native numbering without
the text, `view.reasoning_placeholders()` adds an empty `Kind::Reasoning`
record at each Codex reasoning line and Claude thinking or redacted
thinking block. It has no blocks, size, fingerprint or status. A Claude
placeholder takes a content index, so later records from that line move
up by one: a line that reads `[(Message, 0)]` reads `[(Reasoning, 0),
(Message, 1)]` with placeholders. Keep the setting fixed for a projection
and rebuild it to change. Codex and Claude cursors made with placeholders
are bound to them, and using one with the other setting returns Reset. agy keeps its fixed two indexes per step
and has no placeholder. For explicitly authorized provider summaries see
[summary mode and its exclusions](provider-projection.md). For user-role
text, `unwrap_user_request` handles the agy delivery wrapper and
`plain_user_text` classifies a joined message after application-specific
envelopes have been handled. These hints never establish authorship.

No network, telemetry, transcript
writes, automatic indexing or durable storage is provided. SQLite can
create or coordinate WAL sidecars even on read-only connections. Use a
trusted directory and a consistent isolated copy if even sidecar creation
is forbidden. Never use immutable access to a live WAL store.

Block and record Debug omit payloads. There is no Serialize implementation
for either. Cursors hold location, identity and integrity data only. IDs
and digests are still private. Never print individual strings from blocks
unredacted, follow a URL, or execute a command supplied as transcript data.
The caller owns rendering, correlation, retention, search permissions,
and any decision to treat an observation as evidence.
