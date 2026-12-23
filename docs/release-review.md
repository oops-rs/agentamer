# Agentamer 0.2.0 release review

**Ready with documented limitations.** The local integration branch combines
ACP 9053c609 and transcript readers 11033e69 on published baseline ce658020.
The new minor version communicates
a substantial opt-in API expansion during 0.x development. Existing native
features remain the default. No change to the declared Rust 1.95 minimum.

## Reproduction

Use a clean checkout and isolated test environment. See the
[standard gates](testing.md) and the platform matrix in the repository CI
workflow. Run these additional checks with Cargo dependencies cached.

```sh
bash scripts/check-features.sh
cargo +1.95.0 check --locked --all-features --all-targets
cargo test --locked --all-features
cargo test --locked --release --no-default-features --features transcript-codex --lib history_ablation -- --ignored --nocapture
cargo run --locked --no-default-features --features acp-test-support --example acp_session
cargo package --locked
./scripts/test-package-consumer.sh
python3 scripts/compat-rc.py
python3 scripts/rc-perf.py readers
python3 scripts/rc-perf.py acp
python3 scripts/acp-differential.py /path/to/senate
bash scripts/differential.sh /path/to/senate
AGENTAMER_REQUIRE_REAL_HARNESSES=1 python3 scripts/real-acp.py
AGENTAMER_REQUIRE_REAL_HARNESSES=1 python3 scripts/real-transcripts.py codex claude
python3 scripts/compaction.py
```

The last three probes require macOS and installed binaries. Use the
[real ACP](real-acp.md), [native JSONL](real-transcripts.md) and
[compaction](compaction.md) guides for isolation details and results.
No production provider was exercised. On this Mac 159 unit, 80 integration
and four documentation tests passed together. The ignored history timing
case runs separately. The initial integration passed 158 unit, 58 integration
and four documentation tests before hardening. The feature branches had
individually passed their local gates. A previous forced-exit probe had
observed a residual group member, documented in the real ACP guide.

Local GNU Linux and Windows x86_64 cross-checks used Cargo Clippy
`--target TARGET --all-features --all-targets -- -D warnings` with
target-specific Zig C compiler wrappers for bundled SQLite. These builds
provide no native execution evidence. Remote CI results are tracked separately on the release PR.

## Independent review and regression evidence

| Severity | Failure reproduced | Resolution and check |
| --- | --- | --- |
| High | A callback queued cancel and immediately allowed a write. Nine writes occurred over 50 trials | Prioritize queued control before committing decisions. Independent rerun found zero writes over 50 trials. See acp_host |
| High | Malformed text chunk led to Ready after strict load | Validate recognized replay shapes and fail before Ready. See acp_lifecycle |
| High | Cancelling a prompt left an authorized command alive for the next turn | Release terminals on cancellation. Test prior terminal ID rejection, separate OS-level fixture cleanup |
| Medium | Outstanding terminal wait reused an incoming request ID | Keep the ID until completion and fail the connection on collision |
| High | Missing parser state silently resumed a subagent as root or replayed prior records | Require active cursor fields. See transcript_cursor |
| High | Late Claude requestRef duplicated generation totals, partial updates left stale inclusive input | Retain aliases and recompute corrected components. See claude_transcript |
| Medium | Duplicate keys changed session identity and invalid counters looked absent | Share checked JSON decoding and reject malformed usage |
| Medium | Keyed Claude argument hashes varied under dependency feature unification | Sort nested object keys for fingerprints and exercise preserve_order |
| Medium | The pre-integration overlay duplicated files and hosted docs omitted new APIs | Run acp_observer directly and enable production features in docs.rs metadata |

All four ACP cases above were independently rerun after the changes.
The initial scoped approval tests showed why the caller matters.
The original fixture which expected ReadOnly to block service writes also
needed an explicit caller-side restriction. Service authority is a separate
decision, tested across five permission policies. [Service limits](acp-services.md)
include cancellation after dispatch and platform restrictions. The
[post-review benchmarks](rc-perf.md) compare the actual branch controls,
and [external consumer measurements](rc-compatibility.md) include the
published default. Older ACP and transcript benchmarks remain historical
controls. Timings on this shared host are descriptive.

## Consumer sequencing

| Capability | Readiness | Required adaptation or blocker |
| --- | --- | --- |
| Native hosting | Compatible | Preserve existing launch and process identity checks |
| Managed ACP | Pilot | Keep services disabled, pass filtered environment and retain external containment |
| Interactive ACP | Pilot | Bind approval UI to the connection and exact operation. Keep origin translation |
| Hosted ACP | Pilot | Verify authenticated routing, closure, queue claims and stale answers before switching |
| Context observability | Shadow | Scope each cursor to a native session. Separate occupancy and request inputs |
| Usage statistics | Shadow | Reconcile missing usage, cache definitions and corrections before replacing totals |
| Compaction monitoring | Partial | Real manual Codex and Claude compactions verified. Real agy checkpoint formation remains open |
| Timeline content | Available | Opt-in `transcript-content`. The host authorizes, stores and redacts projected text |
| Delivery confirmation | Blocked | Metadata cannot establish message receipt or action |
| Session recovery | Conditional | RequireResume plus independent identity and replay acceptance, rescan on Reset |
| ACP hibernation | Blocked | No production backend or application recovery acceptance |

Preserve the existing adapters until the independent consumer checks in the
[ACP migration](acp-migration.md) and [native migration](senate-migration.md)
guides pass. Do not automatically enable hibernation.

## Publication checklist

1. Confirm release authorization, review the complete diff and rerun hosted CI
   on the intended commit. Native Linux and Windows run results remain
   publication gates. Verify Windows job and service restrictions explicitly.
2. Confirm the version decision. In a separate release change update the
   manifest, lockfile, compatibility text and changelog. Finalize release
   notes including private-format uncertainty and the cleared ACP environment.
3. Rerun the matrix, strict isolated probes, package listing, archive consumer
   and MSRV against the versioned commit. Inspect all packaged files and
   generated dependency declarations. Require one compatible SQLite library.
4. Publish Agentamer only after approval. Verify the registry package with
   standalone consumers using the exact version before any downstream rollout.
5. Introduce one reversible consumer adapter at a time. Compare authorization,
   persistence, IPC and delivery behavior before retiring any reference code.
