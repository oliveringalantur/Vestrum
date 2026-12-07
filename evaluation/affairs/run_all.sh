#!/bin/sh
# Reproducible pipeline for the independent multi-affair benchmark.
# Evaluates the current desk AS-IS (library code untouched); the harness reads
# only the label-free public.json + mail/, labels stay sealed until scoring.
set -euo pipefail
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)
cd "$ROOT"
CORPUS=evaluation/affairs/corpus
RESULTS=evaluation/affairs/results
COMMIT=$(git rev-parse HEAD)
mkdir -p "$RESULTS"
echo "[1/5] blinded generation (corpus + public.json + sealed key + manifest)"
python3 evaluation/affairs/generate.py --out "$CORPUS"
echo "[2/5] harness: cargo run -p vestrum-core --bin evaluate_affairs (base commit $COMMIT)"
cargo run -q --release -p vestrum-core --bin evaluate_affairs -- "$CORPUS" "$RESULTS/predictions.json" "$COMMIT"
echo "[3/5] independent label validation (Python email module vs mail-parser)"
python3 evaluation/affairs/validate_labels.py --corpus "$CORPUS" --predictions "$RESULTS/predictions.json" --out "$RESULTS/validation.json"
echo "[4/5] taxonomy scoring (opens the sealed key only now)"
python3 evaluation/affairs/score.py --corpus "$CORPUS" --predictions "$RESULTS/predictions.json" --out "$RESULTS/scores.json" --report "$RESULTS/report.md"
echo "[5/5] original gold / snapshot guard"
sha256sum -c evaluation/affairs/gold-baseline.sha256
echo "done -> $RESULTS/predictions.json, validation.json, scores.json, report.md"
