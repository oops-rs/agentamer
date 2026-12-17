#!/usr/bin/env bash
# Run outside the repository workspace with a populated offline cache.
set -eu
cd "$(dirname "$0")/.."
root=$(pwd -P)
candidate=${1:-$root}
case "$candidate" in
    /*) ;;
    *) candidate="$root/$candidate" ;;
esac
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
mkdir "$d/src"
cp scripts/check-agy-cursors.rs "$d/src/main.rs"
cp tests/agy_schema.sql "$d/src/"
cat >"$d/Cargo.toml" <<TOML
[workspace]
[package]
name = "check-agy-cursors"
version = "0.0.0"
edition = "2024"
[dependencies]
control = { package="agentamer", version="=0.3.0", default-features=false, features=["transcript-agy","transcript-content"] }
candidate = { package="agentamer", path="$candidate", default-features=false, features=["transcript-agy","transcript-content"] }
bincode = "=1.3.3"
rusqlite = { version="0.39", features=["bundled"] }
serde_json = "1"
[features]
jsonl = ["control/transcript-codex", "candidate/transcript-codex"]
TOML
cd "$d"
cargo run --offline --quiet
cargo run --offline --quiet --locked --features jsonl
