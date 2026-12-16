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
