# Provider summaries and shell output

Enable `transcript-reasoning-summaries` and the runtime feature, then use
`content().reasoning_summaries()` only for trusted sources. The same
positions as `reasoning_placeholders()` can now carry one sensitive
`Block::ReasoningSummary`. Rebuild cursors when switching modes. Keep
summary text out of search, logs and stored checkpoints.

* Codex joins typed `summary_text` strings in response item order with
  newlines. Raw reasoning, ciphertext and notifications supply no text.
* Claude requires a standard Anthropic account with summarized thinking.
  Exclude proxies and accounts granted full thinking. The
  [provider documentation](https://platform.claude.com/docs/en/build-with-claude/thinking)
  describes summarized and omitted display and the special-access exception.
  The reader checks each assistant message against an explicit list of
  [model IDs](https://platform.claude.com/docs/en/about-claude/models/overview).
  Missing, legacy and unknown IDs, empty thinking and redacted blocks
  produce empty placeholders. An ID cannot verify account settings.
  Keep new IDs disabled until reviewed. A family prefix cannot establish
  how an unknown version or a proxy stored its thinking. For each model
  addition, verify the standard provider behavior and extend the positive
  and negative cases in `tests/provider_projection.rs`.
* Antigravity planner thinking stays excluded. The
  [Gemini API](https://ai.google.dev/gemini-api/docs/thinking#summaries)
  describes thought summaries, but the
  [Antigravity model documentation](https://antigravity.google/docs/models/)
  does not establish that the persisted planner field contains only those
  summaries. A clear redaction flag alone is insufficient evidence.

For a known Codex shell call, use the result's `event.exit_code` and
`codex_shell_output()`. The accessor joins output blocks with newlines
and strips a leading Chunk ID envelope through the first standalone
`Final output:` or `Output:` line within the first eight lines, before any
blank line. Later markers in the body are preserved. A bare exit line stays in the body and supplies no exit code.
The original `Block::Output` values remain available for exact replay.
