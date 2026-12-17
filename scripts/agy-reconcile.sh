#!/usr/bin/env bash
# Compare the published and local libraries in a single offline process.
set -eu
cd "$(dirname "$0")/.."
d=$(mktemp -d)
trap 'rm -rf "$d"' EXIT
mkdir "$d/src"
cp Cargo.lock "$d/"
cp scripts/agy-reconcile.rs "$d/src/main.rs"
cp tests/agy_schema.sql "$d/src/"
cat >"$d/Cargo.toml" <<TOML
[workspace]
[package]
name = "agy-reconcile"
version = "0.0.0"
edition = "2024"
[dependencies]
control = { package="agentamer", version="=0.3.0", default-features=false, features=["transcript-agy","transcript-content"] }
candidate = { package="agentamer", path="$(pwd -P)", default-features=false, features=["transcript-agy","transcript-content"] }
tempfile = "3"
rusqlite = { version="0.39", features=["bundled"] }
serde_json = "1"
[profile.release]
lto = "thin"
opt-level = "s"
strip = "symbols"
codegen-units = 1
TOML
cd "$d"
cargo build --offline --release
cargo run --locked --offline --release
