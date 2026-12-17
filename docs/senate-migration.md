# Senate adoption and differential checks

## Plan C validation

The Senate references `8e226571` and `02681471` are on the local
`feat/native-reader-retirement` branch. The original measurements use
`8e226571`. The second revision extends the headerless fixture.

Use [joint polling](content.md#joint-forward-scans) to rebuild search
documents and usage together. Keep the reducer, authorization and durable
checkpoint in Senate. Use placeholders for search, including empty ones
for redacted blocks. Rebuild on parser revision changes. Keep live Watch
state in memory between refreshes for [agy acceleration](agy-follow-live.md).
See [reader measurements](plan-c-bench/README.md) for the cost of losing
the live cache and the first append after a checkpoint.

During migration, `poll_agy(&follow, Some(native_high), limits)` can stop
before the actual table end. While later rows exist, the reader cannot
prove deletion coverage by comparing the whole tree to the consumed count.
A changed database during partial catch-up can therefore require a full
scan of consumed step shapes on each changed poll, even after reaching
`native_high`. Keep the bound while synchronizing with a native snapshot.
Once Watch owns the stream, drain to the actual end with `None` and reuse
the live continuation. Call `release_cache()` when Watch becomes idle.

In a temporary Senate checkout the workspace Cargo patch pointed at this
local crate. All 61 enabled Timeline tests passed. For the synthetic
60-turn `timeline::comparison::measure_paths` run, native and combined
full digests matched for all nine combinations. The Agentamer-only path
matched their search digests and their page and Watch digests excluding
reasoning. The following are the harness's truncated digests.

| Runtime | Search | Page excluding reasoning | Watch excluding reasoning |
| --- | --- | --- | --- |
| Codex | 885f84f432d3fec9 | 5bb2cf86b9a5cf35 | 479eefffcc2a1cec |
| Claude | 62f34085869dd758 | ee7d6172e84a59da | 6a68183bc635544a |
| agy | d4e8af05c1f834e7 | 8de251544a8ff959 | 97923b43d072eefc |

The host comparison uses standalone readers with placeholders. It does
not measure joint search integration. The lifecycle snapshots separately
exercise the following intentional differences.

* The registered Codex ID in the headerless fixture matches none of its
  three rows. The scoped reader returns an empty page with that session.
  The old native reader displayed all three. In the updated five-row
  fixture the scoped reader retains only rows two and four, the registered
  prompt and the unscoped prompt, in order. The sparse child fixture
  preserves the parent's scope across resume.
* The host leaves reasoning slots empty. Claude redacted blocks reserve
  a position, shifting later document IDs relative to the native fixture.
  Its model-less thinking block cannot qualify for [summary mode](provider-projection.md).
  agy reserves a slot without exposing planner thinking.
* JSONL resets on the tested same-size edits. The middle rewrite combined
  with growth can evade both readers. Different preceding resets explain
  different stale views. For mutable sources use a stable fresh scan.
* Tracked agy revisions replace the step. Deletion invalidates the follow.
  Settled equal-length and metadata-only edits remain outside coverage.

To reproduce the separate joint check, export the five synthetic scenarios
from Senate with `SENATE_PARITY_DIR` set to a new absolute directory. Run
`cargo test -p senate-machine --lib timeline::comparison::parity::export -- --ignored --exact`.
With that environment variable still set, run in Agentamer

```sh
cargo test --locked --no-default-features --features transcript-codex,transcript-claude,transcript-agy,transcript-reasoning-summaries --test plan_c_parity -- --ignored
```

This compares each of 37 snapshots with independent reads while restarting
the joint reader after every physical unit. The historical notes below
refer to earlier contracts.

## Historical reference

This is a migration plan. No production adapter or IPC change is part of this release.
The reference is Senate `3f4867694738c580a0ffab9561d5f4d644155e98`, under
`crates/senate-machine/src`. Its workspace already uses Agentamer 0.1.1 with
defaults disabled and rusqlite 0.39 bundled. Enable transcript features
explicitly and keep one SQLite native library. Leave ACP records in Senate.

## Content follow-up for Roadmap 04 (0.3.0)

The original table below describes 0.2. For the [content candidate](content.md)
the read-only reference was eca8ae4b. Start by shadowing timeline/codex.rs,
timeline/claude.rs and timeline/agy.rs with the standalone
[page consumer](../examples/content_pages.rs). Include native IDs, page
order, edits, results and gaps in comparisons. Preserve the existing IPC
slots and application turn accumulator. Use the notification origin to
avoid rendering duplicate messages. Resolve relative paths only under
authorized workspace rules. The caller retains incomplete tool maps across
pages and chooses its own retention, frame budget and search index revision.

Keep timeline/parse.rs responsible for envelope classification and sender
attribution. Projected user, injected and queued content can supply candidate
text for delivery_check. Require positive matching and independent claim
reconciliation in the original session. A missing record, truncated tail
or Reset is inconclusive. For daemon/claude_recovery.rs retain the
freshness clock, transient classification, clean end-turn veto, sidechain
filter, retry guard and terminal cross-check. Replay must not trigger a
second delivery or prompt. Verify branch selection, unpaired results, errors,
diff rendering, missing IDs, unsupported records and rotation against the
current consumer before any cutover. Keep agy structured tool fallbacks and
inline-media limitations explicit. No production adapter is included.

## Content follow-up for live agy and resumed JSONL

The read-only reference is Senate `a7b3c78b` on `feat/transcript-031`,
under `crates/senate-machine/src/timeline`. It reopens or rejoins agy
content pages, hashes every settled step itself to notice rewrites outside
the content window and falls back to native reads for resumed JSONL
searches and reasoning slots. With this release:

* **agy Watch and search.** Keep one `AgyFollow` per reader instead of
  `AgyReader.edge`. Start a fresh scan with `AgyFollow::default()` and a
  Watch or reopened index with `agy_follow(Some(high), limits)`, where
  `high` is the native high-water index. Joining reads step shapes only.
  In `Watch::read_changes` call `poll_agy(&follow, Some(high), limits)`
  after the native batch has fixed `high`, while `more` is true. Group the
  records by `position / 2`: the revised prefix covers pending and recent
  steps, the rest are the batch's new steps. Feed each group to
  `agy_step` and `align` as now. Map `Error::Reset` to `agy::Error::Reset`
  where a `Settled` mismatch did. This replaces `Settled`, `Audit`,
  `include`, the queued-item recheck, the 128-row audit slices, the
  prefix read for a nonzero start, `audit_pending` in Watch and search,
  `AgyReader::scan`/`resume`, `Agy::tail` and `continuation`. Persisting
  the follow in the private search checkpoint, as the aggregate is now,
  also detects rewrites made while Senate was not running. It contains
  identities and digests, so keep it out of the metadata store.
* **What it no longer detects.** The Senate digest hashes rendered items,
  so it also caught an equal-length text edit. The shape check does not,
  and it ignores metadata-only writes, including tool arguments stored in
  metadata, once a step leaves the tracked set. See
  [the agy notes](content-agy.md#following-a-live-database).
* **Resumed JSONL search.** After `resume_search` succeeds, set the content
  cursor to `at_line(transcript.offset, limits)` instead of leaving content
  disabled. Positions then stay aligned with the native byte offsets.
  Open Claude sources with `expect_session` to check the first root before
  the resume offset and skip any unidentified prefix.
* **Reasoning slots.** `reasoning_placeholders()` marks each Codex reasoning
  line and Claude thinking block with an empty record at the native index.
  `align` can match by index instead of filtering, but the placeholder has
  no text, so displaying reasoning text still needs the native line. It
  shifts later Claude indexes in the line, and cursors are bound to the
  setting, so switching it means rebuilding the projection.

## Release candidate migration decisions (0.2)

Readiness applies to the proposed adapter, not permission to change a live
seat. The baseline is synthetic and contains no production history.

| Capability | Ready | Classification | Required adaptation or blocker |
| --- | --- | --- | --- |
| Native hosting | Yes, existing features | Compatible | Keep launch flags, private profiles, trust settings and process ownership unchanged |
| Managed ACP | Adapter trial | Requires consumer adaptation | Keep registration, isolation, retry and lifecycle guards. Use no host capabilities and explicit ReadOnly |
| Interactive ACP | Adapter trial | Requires consumer adaptation | Drain events and bind each separate host decision to the live request. Recheck TUI prompts, callback paths and argv handling |
| Hosted ACP | Adapter trial | Requires consumer adaptation | Preserve remote identity and approval routing. Verify authorization, disconnect and replay through the real host before cutover |
| Context observability | Yes, shadow reads | Compatible | Authorize each source, retain coverage flags, avoid charging occupancy as usage |
| Usage statistics | Shadow comparison only | Requires consumer adaptation | Resolve missing cache and total-only semantics below, point IDs and source-local timestamp rules before replacing any counter |
| Compaction monitoring | Evidence only | Intentional safety improvement | Separate summaries and UI notices from semantic boundaries. Keep agy checkpoints distinct from host handovers |
| Timeline content | No | Deferred capability | Missing text, tool detail, diffs, ranking and backward pages. Retain existing content readers |
| Delivery confirmation | No | Deferred capability | Coarse roles and fingerprints do not establish envelope, sender, queue or receipt evidence |
| Session recovery | No general cutover | Requires additional Agentamer work | Rich error, interruption and retry evidence is incomplete. Keep recovery arbitration in Senate |
| ACP hibernation | No | Deferred capability | Exact native restore is necessary. Verify each backend and retained MCP identity before Senate changes policy |

See the [ACP adapter guide](acp-migration.md) for permission, serialization
and process ownership changes. A candidate can be suitable for metadata
observation while a content-dependent consumer still needs its own reader.

## Ownership matrix

| Reference | Agentamer evidence to consume | Senate adapter and retained responsibility |
| --- | --- | --- |
| `timeline.rs` | Regular-file checks, source continuity, byte positions, ordered native events | Authorize absolute hook paths, bind native IDs to the existing session incarnation, retain the reducer, stable sequence numbers, replacement pages, watch batches, turn excerpts, frame and retention limits |
| `timeline/codex.rs` | Rollout identity, messages, tool calls and outputs, token snapshots and compactions | Preserve existing presentation of patch details, nested native command events, error notices and old records without IDs until equivalent fields are verified |
| `timeline/claude.rs` | Main versus sidechain, assistant blocks, tool use/results, cache components, compaction evidence | Preserve handling of injected records, queued prompts and hook attachments, tool result formatting and title eligibility |
| `timeline/agy.rs` | Selected conversation DB, read-only polling, trajectory checks, native row identity and revision evidence | Keep path authorization, availability reasons, backward paging, cleared-step behavior, 65,536 slots per step, in-place watch updates and search reset protocol |
| `timeline/agy/proto.rs` | Bounded metadata, generation, checkpoint and tool decoding | Keep rich tool detail mapping and existing authorized UI behavior for any unsupported fields. Never derive a handover note from step 23 |
| `timeline/parse.rs` and `titles.rs` | Metadata only, call IDs and status | Parse delivery envelopes, strip transport, classify senders, map todos and UI detail, derive titles and labels. Tool results alone say nothing about acceptance |
| `timeline/search.rs` | Cursor and explicit discontinuities | Keep text indexing, ranking, history retention and deletion, local access control, IPC progress and invalidation. Store a new cursor version alongside reducer state |
| `stats/scan.rs` | Timestamped request, cache and cumulative observations | Keep transactional points, committee/repository dimensions and item-based turn heuristic. Distinguish missing time from midnight, native request counts from activity turns |
| `stats.rs`, `stats/day.rs`, `stats/log.rs` | Native activity only | Preserve local timezone days, 300-second activity gap, cache triggers, committee epochs, thread status, streaks and report schema |
| `checkpoint.rs` | None | Git evidence, worktree notes and submitted handovers |
| `daemon/claude_recovery.rs`, `host/evidence.rs` | Native errors where supported and existing terminal reports | Keep the dedicated reader until exact error type, clean end-turn veto, timestamp and retry identity agree. Retain screen arbitration, draft guards, PTY lock, backoff, breaker and notification |
| `daemon/delivery_check.rs` and `delivery_check/recovery.rs` | Physical positions and coarse origin only | Preserve server reconciliation, claims, committee/sequence/time matching, catch-up, thread replies, pre-wake recheck, redelivery cap, quiet checks and escalation |

## Differences to resolve before cutover

* The reference extracts usage before Codex's thread filter. It charges the first
  cumulative observation in full and ignores any decreasing pair without
  rebasing. Thus an unrelated thread can contribute to stats and a legitimate
  reset can suppress subsequent activity. A resumed prefix may predate local
  observation. Retain raw total evidence separately from interval charges.
* Claude stats assume absent cache components are zero, key by message ID,
  and merge each numeric field by maximum with earliest time. A correction
  downward or retry sharing identity is ambiguous. Both JSONL readers require
  parseable time for stats. The agy fallback uses the first linked step's time.
  Track coverage and do not synthesize activity times.
* The timeline emits notices independently for Codex replacement and notification,
  Claude boundary and summary. A notice count conflates partial and full
  compactions. Preserve UI compatibility independently of metric deduplication.
* Senate scans agy generation indices from the previous high index inclusively.
  It can miss older edits and skips unsupported generations. It validates the
  entire v1 layout and WAL mode. Neither additional schema support nor a
  bounded reconciliation window guarantees compatibility with all mutations.
* A Senate JSONL record can grow past the retained buffer cap before it is
  decoded. A bounded observer can skip such a record. Treat resulting gaps as
  inconclusive for delivery, search completeness and recovery.

## Rollout and rollback

1. Shadow-read only already authorized sources on blocking workers. Match
   runtime, native ID, incarnation and path. Compare synthetic fixtures first,
   then authorized local aggregates. Preserve original readers as authority.
2. Start with stats. Persist cursor, deduplication state and derived points in
   one transaction per session. Rebuild a separate index on incompatible state
   or discontinuity. Never clear a queue claim on scanner reset. Validate
   `crates/senate/tests/suite/stats.rs` across append, repeated usage, day
   boundaries and cache invalidation.
3. Compare timeline and search privately. Run `timeline/tests.rs` for split
   deliveries, sidechains, native commands, 50 MiB append and frame continuity.
   Exercise `tests/suite/timeline.rs` in the senate crate for external WAL
   writes, watch replacements, missing and incompatible DBs, forget and IPC
   denial. Keep the old path wherever a native field, legacy ID, text or
   stable ordinal is missing. Never substitute metadata or a fingerprint for
   authorized text. Keep hidden reasoning out of new indexes.
4. Switch confirmation and recovery last, only after replaying reconnect,
   handoff races, interrupted turns, enqueue without consumption, drafts and
   stale evidence. Require identical queue outcomes, no duplicate sends,
   unchanged host identity, resume target and public IPC. A scan failure
   grants no permission to wake, resend or start a fresh session.
   Roll back by selecting the old reader and index without replaying writes.

## Reproducible comparison

Run `scripts/differential.sh /path/to/senate` from this repository with
Unix, Python 3, Git, Bash and both projects' locked dependencies cached. This is
an offline developer check outside the normal test graph. It extracts the
pinned revision to a temporary directory, injects a test into that copy to
access private readers, and compiles a separate transcript-only consumer.
The test uses the original timeline reducer, in-memory stats point store
and Senate's synthetic agy fixture builder. It leaves the source repository
and runtime profiles untouched.

The agy fixture uses trajectory type 4 and no metadata row. The comparison
establishes no parity for arbitrary trajectories. The original reader
also assigns a linked step's timestamp to agy stats when the generation
lacks one. Keep fallback timestamps separate from reported generation times.

| Synthetic input | Senate input / output | Agentamer recorded input / output | Agentamer requests | Notices / semantic boundaries |
| --- | ---: | ---: | ---: | ---: |
| Codex duplicate cumulative snapshot, replacement + notification | 150 / 35 | 150 / 35 | 2 | 2 / 1 |
| Claude assistant update, sidechain, boundary + summary | 20 / 9 | 20 / 9 | 1 | 2 / 1 |
| agy Gemini generation, linked step, checkpoint | 56 / 8 | 56 / 8 | 1 | 1 / 1 |

Each candidate fixture is also consumed one source row at a time with a
serialized cursor round trip per batch. It must reach the same aggregate
as a full scan and emit nothing on an idle poll. The Claude fixture must
retain creation/read components 2/8, the agy fixture 2/4.

Two additional controls preserve differences rather than filling missing
fields. A Codex total-only snapshot contributes 150/35 in the reference.
The candidate retains reported totals but counts zero observed requests.
For 12 uncached and 8 cached Claude tokens with no creation field,
the reference records 20/9.
The candidate keeps 8 cached and 9 output tokens with unknown effective
input. Both cases require consumer adaptation for historical statistics.

The two JSONL notice differences are intentional. Each pair describes one
semantic boundary. The Senate timeline counts presentation records and
supports a different use case. All three totals matched. The reference
`timeline::tests::` filter also passed 18 tests in the extracted workspace.
The unmodified `senate --test suite stats::` case passed as well. It exercises
aggregate responses, a late transcript append and day boundaries using a
temporary bridge and synthetic local peers. Its agy record omits cache
creation, so it expects 54/8 instead of the 56/8 in the table above.

A warm 12,363,423-byte Codex JSONL file with 10,000 token snapshots and
1,000 ASCII padding bytes per snapshot produced the following elapsed
times on macOS arm64, rustc 1.100.1, unoptimized dev/test builds with
debug information disabled. The script includes fixture creation outside
the timed regions. Three successive full scans, in milliseconds, gave

| Reader | Run 1 | Run 2 | Run 3 |
| --- | ---: | ---: | ---: |
| Senate timeline with usage capture | 160.480 | 159.566 | 157.389 |
| Agentamer metadata batches | 183.785 | 207.079 | 184.566 |

The reference retains all 10,000 usage records. Agentamer counts usage
events and discards batches. Neither timed path persists points. They
use different dependency locks and perform different validation work.
These samples are a compatibility baseline under concurrent development
load, insufficient to establish a speed advantage or predict release
throughput. Use the Agentamer benchmarks for
optimized reader measurements.
