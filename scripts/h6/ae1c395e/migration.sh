#!/bin/sh
# From the acceptance root. Requires a cache containing registry agentamer 0.5.0.
set -eu
export H6_CASES="$PWD"
mkdir migration
mkdir migration/src
cp ae1c395e/migration.rs migration/src/main.rs
cat > migration/Cargo.toml <<'TOML'
[package]
name = "edge-migration"
version = "0.0.0"
edition = "2024"
[dependencies]
agentamer = { version = "=0.5.0", default-features = false, features = ["transcript-claude","transcript-codex","transcript-content"] }
serde_json = "1"
TOML
cd migration
cargo run --offline -- save
grep -q 2d833fce0c9e6e8a20656aff5aac392266e934e461ddb43859393aa753a19a74 Cargo.lock
printf '\n[patch.crates-io]\nagentamer = {path = "../../agentamer-h6"}\n' >>Cargo.toml
cargo run --offline -- check
