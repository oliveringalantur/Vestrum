# Independent multi-affair benchmark (`affairs`)

A synthetic, fully fictional benchmark that goes beyond the itinerary
templates of `fixtures/gold.json` and the lexical probes of
`evaluation/passage-challenge.json`. It measures the current desk **as-is** on
six affairs with prose claims, negation, changes, disputed authority,
uncertain status, multilingual wording (French/German/Dutch), unreviewed
sources and explicit answerability judgments.

## Layout

```
evaluation/affairs/
  generate.py            blinded generator: corpus + public.json + sealed key + manifest
  validate_labels.py     independent label validation (Python email module, not mail-parser)
  score.py               taxonomy scorer (opens the sealed key only after hash check)
  run_all.sh             full pipeline on this branch
  run_main_replay.sh     same pipeline against current main in a throwaway worktree
  gold-baseline.sha256   SHA-256 of every pre-existing gold/fixture/snapshot/core file
  tests/test_benchmark.py  unittest suite (determinism, blinding, gold guard, e2e)
  corpus/                generated: mail/*.eml, public.json, key.sealed.json, manifest.json
  results/               retained snapshots: predictions/validation/scores/report (+ -main variants)
```

Plus one additive harness binary: `core/src/bin/evaluate_affairs.rs`. No
tracked file of the system under test is modified (guarded by
`gold-baseline.sha256` and `tests/test_benchmark.py`).

## Blinding and separation

- `generate.py` authors labels from its own affair model and never calls the
  system under test. It emits `public.json` (messages + items, **no labels**)
  and `key.sealed.json` (labels + exact spans), bound by SHA-256 in
  `manifest.json`.
- The harness reads only `public.json` + `mail/`. It cannot see labels.
- `score.py` verifies the key hash against the manifest before opening it and
  refuses a tampered key (tested). It never runs the system under test.
- `validate_labels.py` re-decodes every message with Python's `email` module
  (independent of the mail-parser crate), re-derives every span byte-exactly,
  re-checks label semantics (answerability probes, negation cues, disputed
  values, unreviewed-only forbidden values, blinding) and cross-checks the
  harness output (ids = SHA-256 of raw bytes; Rust bodies == Python bodies;
  every returned span grounded; no unreviewed source cited).

## Spans and scoring

Every expected evidence item is an exact UTF-8 byte interval
`{file, start, end, text}` into the decoded plain-text body. The harness
asserts every span it returns is an exact slice of the reviewed original that
contains the claimed value; the validator and scorer re-check independently.

Error taxonomy (severity 1-5) is defined in `score.py`'s docstring:
integrity errors (`ungrounded_span`, `unreviewed_leak`, `key_hash_mismatch`)
are fatal; quality errors are measured, not gated: `false_assertion`,
`stale_value`, `negation_missed`, `authority_missed`, `authority_unresolved`,
`conflict_missed`, `change_missed`, `value_mismatch`, `coverage_miss`,
`span_miss`, `retrieval_false_positive`, `retrieval_miss`, `rank_degraded`.
Items with `rank_max: null` are exploratory and reported without gating.

## Run

```sh
./evaluation/affairs/run_all.sh          # branch pipeline -> results/
./evaluation/affairs/run_main_replay.sh  # current main as-is -> results/*-main.*
python3 -m unittest discover -s evaluation/affairs/tests -v
```

## Extend

Add affairs/items only in `generate.py` (fixed seed, deterministic). Never
edit `fixtures/gold.json`, `evaluation/passage-challenge.json` or
`docs/results/*` — existing gold is protected by `gold-baseline.sha256`.
New generalization claims need new blinded items here, not edits to old gold.
