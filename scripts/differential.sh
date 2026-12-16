#!/usr/bin/env bash
# Uses only committed Senate sources and temporary, synthetic transcripts.
set -euo pipefail
root=$(cd "$(dirname "$0")"/.. && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
git -C "${1:?Supply the Senate repository path}" archive 3f4867694738c580a0ffab9561d5f4d644155e98 | tar -xf - -C "$tmp"
export DIFFERENTIAL_DIR="$tmp"
cd "$tmp"
# Run both unmodified reference suites before adding a private-reader harness.
cargo test --locked --offline -p senate-machine --lib timeline::tests::
cargo test --locked --offline -p senate --test suite stats::
cp "$root/scripts/differential-senate.rs" crates/senate-machine/src/timeline/differential.rs
cp crates/senate/tests/support/agy_timeline.rs crates/senate-machine/src/timeline/fixture.rs
printf '\n#[cfg(test)] mod differential;\n' >> crates/senate-machine/src/timeline.rs
cargo test --locked --offline -p senate-machine --lib timeline::differential:: -- --nocapture
mkdir -p consumer/src
cp "$root/scripts/differential-agentamer.rs" consumer/src/main.rs
cd consumer
python3 - "$root" <<'PY'
import json, sys
open('Cargo.toml', 'w').write("""
[workspace]
[package]
name = "differential"
version = "0.0.0"
edition = "2024"
[dependencies]
serde_json = "1"
agentamer = {path = %s, default-features = false, features = ["transcript-codex","transcript-claude","transcript-agy"]}
[profile.dev]
debug = false
split-debuginfo = "off"
""" % json.dumps(sys.argv[1]))
PY
cargo run --offline
