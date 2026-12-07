#!/bin/sh
# Replay the affairs benchmark against CURRENT main, as-is, without touching it.
#
# Creates a throwaway git worktree at main, copies in ONLY the additive
# harness bin (an untracked file there; no tracked file of main is modified),
# builds and runs it against this branch's corpus, then scores the result.
# Usage: ./evaluation/affairs/run_main_replay.sh
set -euo pipefail
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"
MAIN_SHA=$(git rev-parse main)
WT=${WT:-/tmp/vestrum-affairs-main}
CORPUS="$ROOT/evaluation/affairs/corpus"
RESULTS="$ROOT/evaluation/affairs/results"
mkdir -p "$RESULTS"

if [ ! -d "$WT/.git" ]; then
  git worktree add --detach "$WT" main
fi
git -C "$WT" rev-parse HEAD
# additive harness only; verify main's tracked files are untouched in the worktree
cp "$ROOT/core/src/bin/evaluate_affairs.rs" "$WT/core/src/bin/evaluate_affairs.rs"
if [ -n "$(git -C "$WT" status --porcelain | grep -v '^??')" ]; then
  echo "refusing to run: main worktree has modified tracked files" >&2
  exit 1
fi

echo "[1/3] harness on main ($MAIN_SHA)"
cargo run -q --release --manifest-path "$WT/Cargo.toml" -p vestrum-core --bin evaluate_affairs \
  -- "$CORPUS" "$RESULTS/predictions-main.json" "$MAIN_SHA"
echo "[2/3] validation"
python3 "$ROOT/evaluation/affairs/validate_labels.py" --corpus "$CORPUS" \
  --predictions "$RESULTS/predictions-main.json" --out "$RESULTS/validation-main.json"
echo "[3/3] scoring"
python3 "$ROOT/evaluation/affairs/score.py" --corpus "$CORPUS" \
  --predictions "$RESULTS/predictions-main.json" --out "$RESULTS/scores-main.json" \
  --report "$RESULTS/report-main.md"
echo "main replay done -> $RESULTS/predictions-main.json, validation-main.json, scores-main.json, report-main.md"
