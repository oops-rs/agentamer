#!/usr/bin/env bash
# Exercise interaction points that --all-features masks.
set -eu
readers=transcript-codex,transcript-claude,transcript-agy
for group in "$readers" acp,transcript-codex acp,transcript-claude acp,transcript-agy "acp,$readers"; do
    cargo check --locked --no-default-features --features "$group"
done
cargo check --locked --features acp
cargo check --locked --features "acp,$readers"
cargo test --locked --no-default-features --features "acp,$readers" --test acp_observer
cargo test --locked --no-default-features --features transcript-claude,serde_json/preserve_order --test claude_transcript
cargo run --locked --no-default-features --features acp-test-support --example acp_workspace
for reader in transcript-codex transcript-claude transcript-agy; do
    cargo test --locked --no-default-features --features "transcript-content,$reader" --lib --test content_jsonl --test content_agy --test rc_jsonl --test rc_agy \
        --test agy_command --test agy_reconcile --test agy_follow --test content_resume --test codex_scope --test claude_branch
done
cargo test --locked --no-default-features --features "transcript-content,$readers" --test rc_evidence
cargo run --locked --no-default-features --features "transcript-content,$readers" --example content_pages
