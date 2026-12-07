#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
out=$(mktemp)
trap 'rm -f "$out"' EXIT
cargo run --locked --offline --example probe_projection > "$out"
if [ "$#" -gt 0 ]; then
  cp "$out" "$1"
else
  cat "$out"
fi
