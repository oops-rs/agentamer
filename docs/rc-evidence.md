# Senate evidence checks

Compared Agentamer 48f9895 against Senate eca8ae4b by reading
`crates/senate-machine/src` and exercising only Agentamer's public API.
Run the synthetic fixtures with

```sh
cargo test --locked --offline --no-default-features \
  --features transcript-content,transcript-codex,transcript-claude,transcript-agy \
  --test rc_evidence
```

**Keep Senate's readers authoritative.** These checks support shadow timeline
reads. They do not run the Senate reducer, verify real provider versions or
authorize any delivery or recovery action.

* **Codex** — `timeline/codex.rs` filters foreign threads and can display
  reasoning summaries. The candidate suppresses reasoning and exposes both
  the notification and response copy of the same prompt. Select the native
  response for this timeline path. Counting matching text alone doubles the
  fixture's delivery count. Preserve legitimate repeated prompts by position.
* **Claude** — Following `daemon/delivery_check.rs`, the consumed meta user,
  queued command and hook context yield three timestamped texts. Enqueue
  alone yields no text. Include attachment origin when finding candidates
  because the queued command has an unknown role. Keep `timeline/parse.rs`
  for envelope and sender parsing. Match session incarnation, committee,
  exact sequence and enqueue time against the outstanding claim. A gap,
  reset or partial tail cannot establish absence or justify redelivery.
* **agy** — `timeline/agy/proto.rs` prefers text items then response and
  accepts source 6 only for Senate messages. Keep this filter and its
  structured tool decoder. The candidate selects the edited planner reply
  and omits thinking. In a temporary ablation, replacing the response
  with the identical header solely in query 19.1 still passed the same
  user role and text assertions. Senate ignores that field. Require native
  confirmation until the projection distinguishes query fallback.

For `daemon/claude_recovery.rs`, skipping a newer sidechain error leaves
a main-thread clean end that vetoes an earlier server drop. The fixture
retains drop UUID, time and text. Both stop reason and error class use
`Block::Stop`, and assistant and system errors share `Kind::RuntimeError`.
Keep native classification, freshness, terminal and draft checks, retry
identity and backoff. A stop string alone cannot authorize a retry.

The tests check visible blocks, record debug formatting and serialized
forward cursors with synthetic markers. Treat returned text, identifiers,
tool data and cursors as sensitive. Do not restore hidden reasoning to
match older displays or log raw records for differential checks.
