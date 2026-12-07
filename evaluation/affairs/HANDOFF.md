# Branch handoff — independent multi-affair benchmark (`workforce/evaluation`)

Scope: `orchestration/round2/evaluation`. Everything below ran in this isolated
worktree on fictional `*.example.test` data only. No external messaging,
publishing, private accounts or model calls were used; no tracked file of the
system under test was modified (guard: `evaluation/affairs/gold-baseline.sha256`,
test `test_no_tracked_file_modified`). Committed to `workforce/evaluation` only;
not merged.

## What was added (all additive)

- `core/src/bin/evaluate_affairs.rs` — harness; reads only the label-free
  `public.json` + `mail/`, grounds every returned span, dumps predictions.
- `evaluation/affairs/` — `generate.py` (blinded generator), `validate_labels.py`
  (independent validation), `score.py` (taxonomy scorer), `run_all.sh`,
  `run_main_replay.sh`, `tests/test_benchmark.py`, `gold-baseline.sha256`,
  `corpus/` (18 synthetic messages, 36 items, 6 affairs), `results/` snapshots.

## Actual commands (from repo root)

```sh
./evaluation/affairs/run_all.sh                     # generate -> harness -> validate -> score -> gold guard
./evaluation/affairs/run_main_replay.sh             # same against current main in a throwaway worktree
python3 -m unittest discover -s evaluation/affairs/tests -v   # 10 tests
cargo run -q --release -p vestrum-core --bin evaluate_affairs -- \
  evaluation/affairs/corpus evaluation/affairs/results/predictions.json "$(git rev-parse HEAD)"
cargo fmt --check && cargo clippy --all-targets -- -D warnings && cargo test   # existing gates
npm run eval && npm run eval:passages               # existing gold gates
sha256sum -c evaluation/affairs/gold-baseline.sha256 # original gold/snapshots untouched
```

## Measurements (current main as-is, and branch base — identical outcomes)

`main` moved during the session (7d491b4 -> 5f3abca, locator/visibility work).
Both were evaluated: branch base `e25cbb7` (`results/scores.json`) and current
main `5f3abca` (`results/scores-main.json`, replayed in a pristine worktree with
only the additive harness bin copied in). Predictions differ only by main's
added `locator` field on passages; every answer, span and rank is identical.

| metric | value |
|---|---|
| items | 36 (19 answer, 17 retrieval), 18 messages, 6 affairs |
| passed | 29/36; severity-weighted misses 21 |
| validation | 15/15 checks OK (both runs) |
| integrity | 0 ungrounded spans, 0 unreviewed leaks, 0 false assertions, 0 retrieval false positives, key-hash OK |
| existing gates | `cargo test` 14/14, `npm run eval` exit 0, `npm run eval:passages` exit 0, `cargo fmt --check`/`clippy -D warnings` clean, gold sha256 34/34 OK |
| runtime (descriptive only, this host) | import 0.84 ms/18 msgs; answer p50 10 us; passage query p50 102 us (main: 2.71 ms / 10 us / 107 us) |

Error taxonomy on current main as-is:

| error | sev | count | items |
|---|---|---|---|
| negation_missed | 4 | 2 | A-negation, C-negation-fr |
| stale_value | 4 | 1 | B-amount-stale (also change_missed + span_miss) |
| authority_missed | 3 | 1 | B-dispute (cross-sender, same reference) |
| authority_unresolved | 2 | 1 | E-dispute (conflict flagged, authority not distinguished) |
| coverage_miss | 2 | 2 | B-unfiled (German-only `Referenz:` never files), C-status-uncertain (Dutch prose status) |
| retrieval_miss | 1 | 0 gated (2 exploratory misses: R-X-paraphrase, R-X-semantic) | — |

Retrieval channel: all 11 gated positives at rank 1 including French, German and
Dutch queries; all 4 gated negatives empty (cross-fact digit mixing, unreviewed
newsletter). Structured-answer controls (labelled-line revisions A/C/D, status,
amount, answerability abstentions, unreviewed exclusion) all pass.

## Most consequential misses (why they matter)

1. **stale_value (B-amount-stale)** — the deposit changed in German prose
   ("Die Kaution beträgt jetzt 1.500,00 EUR...") with no `Revision:` marker; the
   desk keeps `EUR 1,200.00` as the active amount and reports status
   `supported`. A user asking "what amount is on record?" gets a confident,
   wrong, superseded number. Retrieval finds the correct sentence at rank 1 —
   the fallback works, the structured path silently asserts staleness.
2. **negation_missed (A-negation, C-negation-fr)** — "does not cover the water
   damage" / "ne s'applique pas" are answerable negatives; the desk abstains
   without conveying the refusal, so the user cannot distinguish "no evidence"
   from "evidence says no".
3. **authority_missed (B-dispute)** — same reference WH-7 from landlord and
   agency gives 1 vs 20 February; scope = sender+reference splits them into two
   files, each answered `supported`, no conflict anywhere. Cross-sender
   disputes are structurally invisible to the current file model.
4. **authority_unresolved (E-dispute)** — a forwarded client figure restated as
   a labelled line produces `conflict`, which is honest but loses which side is
   authoritative (EUR 500 on own record vs unverified EUR 900).
5. **coverage_miss (B-unfiled, C-status-uncertain)** — a German-only
   `Referenz:` line never files the message, and a Dutch prose status is never
   extracted: reviewed evidence exists but is unreachable through answers.

## Limits

- 18 messages / 36 items, single host, synthetic data; runtime numbers are
  descriptive only. Labels are generator-authored and machine-validated
  (independent MIME decode, span re-derivation, semantic probes), not human
  judgments. Exploratory items are ungated by design. The answer channel's
  closed English grammar means most non-itinerary questions abstain — that is
  a measured property of main as-is, not a scoring artifact. The benchmark
  measures the desk, not entailment of free-form model prose.

## Recommended integration order

1. Keep this benchmark as a second, independent gate next to `npm run eval` /
   `npm run eval:passages` (add an `eval:affairs` npm script mapping to the
   cargo command above; do not touch the existing scripts or gold).
2. Feed the taxonomy, not raw pass counts, to planning: prose/negation
   extraction and stale-value protection first (sev 4), then cross-sender
   authority (scope model), then multilingual reference filing at ingestion.
3. New cases go only into `generate.py` as new blinded items; never edit
   `fixtures/gold.json`, `evaluation/passage-challenge.json` or `docs/results/*`.
4. Main's versioned locators (`5f3abca`) are compatible with this harness —
   results are identical; when merging forward, keep the harness reading only
   `source/start/end/text` and treat `locator` as additive metadata.
