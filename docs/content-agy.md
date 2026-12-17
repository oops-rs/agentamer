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
  rows. Page `pending` remains false. The per-record `agy_step_pending`
  describes the stored status column. Codes 1, 2, 8, 9 and 11 are pending,
  3 through 7 and 12 are settled. Other codes give None. Settled steps
  can still change. This field says nothing about task success.
* The page admits one whole step for progress. The byte budget counts
  metadata plus payload. With window W, `bytes_read` also counts up to
  one lookahead, W verification rows and, on reverse reads, up to W−1
  predecessors for the earlier edge. Forward reads reuse the verified
  predecessors. Each read is capped by `record_bytes`. Oversized blobs
  are skipped in SQL. SQLite page traffic, index lookups and root
  identity checks are outside this count.

## Choosing a step window

By default each continuation still checks two steps. For a watcher that
must detect completion or a same-size edit three rows back, opt in at
open time. Choose a width from 2 through 64 and keep the product of
width and `record_bytes` within 64 MiB. With the default record limit
the largest width is eight. Keep the record limit fixed. Changing the
width invalidates both cursor bindings. Rebuild each projection separately.

```rust
use agentamer::transcript::*;

fn check_page(path: &std::path::Path) -> Result<(), Error> {
    let source = Source::agy_database(path).agy_step_window(3);
    let transcript = Transcript::open(source)?;
    let view = transcript.content();
    let limit = Limits { records: 3, ..Limits::default() };
    let page = view.latest(limit)?;
    if !page.records.is_empty() {
        // Retain this edge with the corresponding projection.
        let saved = page.next;
        // Later, even if the live edge has advanced far past this page.
        view.verify_agy_steps(&saved, limit)?;
    }
    Ok(())
}
```

`next` covers up to W consecutive stored steps ending at the highest
returned step. `earlier` covers the first step of the page and its preceding
neighbors. Sparse indices are valid. In extended content windows (W > 2)
a full window also checks the immediately preceding index. This catches
insertions between adjacent full pages without hashing another payload.
A short window checks back to the start. The predecessor's body is outside
the window. Default-width cursors retain the original two-row contract.

For a bounded check of older work, retain a nonempty page's `next` and
call `verify_agy_steps` with the same source and limits. It checks only
the recorded window, returns fetched blob bytes and never reads newer
payloads or advances the live cursor. It rejects default, empty and reverse
edges. A saved edge can protect a pending tool even after many appends.
Use pages of at most W steps to cover an entire page. For default W=2
use one-step pages if inter-page gaps matter. A consumer can check a
bounded number of retained edges per refresh. Its storage and detection
delay scale with how many edges it retains and how often it checks them.

On `Reset`, discard the affected projection, reauthorize and rebuild.
Independent checks do not create a frozen snapshot. No revision log exists
in this schema. Changes outside checked ranges, insertions before a full
default window and equal-size edits to skipped blobs can escape detection.
Use a fresh scan for full reconciliation. Keep cursors private.

See [synthetic controls and timings](agy-reconciliation.md).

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
  edit paths, targets and replacements remain in raw Arguments. For
  recognized tools, consumers with serde_json can explicitly read an
  argument object using `serde_json::from_str::<AgyToolArguments>(raw).ok()`.
  Check the tool name and object shape first. Keep decoder errors private.
  The type selects CommandLine, Cwd, Path, Target, Replacement, Query/query,
  URL/url, Prompt and Role. A requested edit does not prove application.
  Keep requested command and directory separate from typed result evidence.
  There is no new JSON dependency. No separate stderr is inferred.
* Common Media uses MIME 1 and URI 5, source URI 25 or media ID 8.
  References are opaque. Inline bytes, thumbnails, opaque blobrefs,
  structured results, separate SQL detail columns and child trajectories
  are outside this projection. Nothing follows a reference.
