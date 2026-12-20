#!/bin/sh
# From the candidate root on macOS. Arguments are the extracted release and a new output directory.
set -eu
base=$(cd "$1" && pwd)
mkdir "$2"
out=$(cd "$2" && pwd)
export CARGO_TARGET_DIR="$out/target"
for arm in release bounded full; do
  dir="$out/$arm"
  mkdir -p "$dir/src"
  cp scripts/h6/bench.rs "$dir/src/main.rs"
  lib=$PWD
  if [ "$arm" = release ]; then lib=$base; fi
  cat >"$dir/Cargo.toml" <<TOML
[package]
name = "h6bench"
version = "0.0.0"
edition = "2024"
[features]
strict = []
[dependencies]
agentamer = { path = "$lib", default-features = false, features = ["transcript-claude","transcript-content"] }
tempfile = "3"
TOML
  flags=""
  if [ "$arm" = full ]; then flags="--features strict"; fi
  cargo build --offline --release --manifest-path "$dir/Cargo.toml" $flags
  cp "$out/target/release/h6bench" "$dir/bench"
done
python3 scripts/h6/measure.py "$out"
