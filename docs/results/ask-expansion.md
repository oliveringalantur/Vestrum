# Ask rescue by one query-only expansion — honest packet (7 Dec 2026)

Branch `workforce/ask-rescue`, based on `47047de`. Synthetic data only; all
model calls stayed on-device (loopback Splash, resident
`unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL`). No main integration.

## The correction, in one paragraph

When the original eligibility-aware retrieval for an Ask question is empty,
the workflow now allows **exactly one bounded, query-only vocabulary
expansion** on the same on-device engine. Rust returns a typed
`ExpansionPlan` carrying only the validated original question (no excerpts,
no mail text); the browser POSTs it once under the unchanged transport policy;
Rust strictly validates the reply (exact model, clean stop, strict JSON
`{"terms": [...]}` shape, ≤24 terms, ≤48 bytes each, ≤1152 bytes total, no
digits, nothing sensitive) and then re-runs the **same** ask ranker over
`original question + terms`. Original compound identifiers stay hard
constraints, admission is unchanged, and only reviewed, non-sensitive
*original* excerpts can become evidence. The **original question remains the
answer prompt**; the rewrite is never evidence. Every failure — empty,
offline, timeout, malformed, sensitive, digit-bearing, stale, canceled, or
still-empty retrieval — fails closed with no answer request. No remote ML,
no broadened permissions, no rerouting of arbitrary errors: only a prepare
failure may trigger the single expansion, and if Rust's independent
re-validation rejects it, the original error stands.

## What changed

- `core/src/splash.rs` — typed `ExpansionPlan` / `Expansion` / `ExpansionReply`;
  `expand_prepare` / `expand_commit`; `Prepared.expansion` (omitted on the
  lexical path); `commit` re-validates expansion plans end to end (question,
  epoch, term bounds, exact recompute of the excerpt set, answer-prompt
  prefix) and reports `expansion.terms` in the typed result; shared
  `engine_content` envelope parser; `prepare` refactored onto shared helpers
  with byte-identical behavior.
- `core/src/lib.rs` — `splash_expand_prepare` / `splash_expand_commit`.
- `src/splash.ts` — `askEngine` performs the single expansion attempt only
  after `splashPrepare` fails; `src/types.ts`, `src/desk.worker.ts` plumbing;
  `src/ui.tsx` shows a one-line "query-only expansion" marker when used.
- Tests — `core/tests/splash_expansion.rs` (8 contract tests, canned replies);
  `tests/e2e/splash-mock.spec.ts` (unreviewed-mail test updated for the
  query-only POST; +5 expansion tests: rescue, lexical-no-expansion,
  malformed, identifier-term, sensitive-zero-POSTs, stale).
- Demo — `experiments/ask-expansion/run-browser-demo.mjs` +
  `results.json` (shipped browser against the real runtime).

`fixtures/gold.json`, the eval harness and the baseline gold/harness are
unchanged; `npm run eval` still reports 15/15 exact answers, 7/7 retrieval.

## Gates

- `npm run check` fully green: `cargo fmt --check`, `clippy -D warnings`,
  `cargo test` (15 suites incl. 8 new expansion tests), `npm run eval`,
  `npm run eval:passages`, `npm run test:gate` (30), `npm run build`,
  `npm run e2e` (66 passed, both viewports).
- Live demo (`node experiments/ask-expansion/run-browser-demo.mjs`, app
  served on 127.0.0.1:4173, real runtime on 127.0.0.1:8000): 9/9 checks
  pass, zero non-loopback requests. See `experiments/ask-expansion/results.json`.

| Demo case (shipped browser, real model) | engine chat POSTs | outcome |
|---|---|---|
| bike "When should I bring back the borrowed bike?" (zero lexical overlap) | 2 (expansion + answer) | answered “Loaner bicycles must be returned before dusk.”, citation opens the original with the validated highlight |
| ladder "When do I need to hand over the hired ladder?" (unseen analogous affair) | 2 | answered “before closing time”, citation opens the original |
| lexical control "Which pickup counter for PX-314?" | 1 (no expansion) | answered “Amber”, no expansion marker — lexical path intact |
| sensitive "card number 4111 1111 1111 1111" | 0 | refused before anything was sent |
| absent affair "Is there a sauna in the basement?" | 1 (expansion only) | fail closed: "No eligible reviewed excerpts matched" |
| unreviewed-only affair (imported, never reviewed) | 1 | fail closed; no POST contained the unreviewed note text (ORANGE-77 / garden shed / alarm code) |
| malformed expansion reply (browser-side tamper) | 1 | fail closed: "not the required strict JSON object" |
| stale expansion (desk mutated while the real reply was held) | 1 | fail closed: "desk changed … expansion was discarded" |
| offline (browser-side abort) | 1 | fail closed: "Engine request failed" |

Measured on this Mac (10-core arm64): expansion POST ≈ 0.9 KB (question
only, no EXCERPTS section), answer POST ≈ 1.4–1.7 KB with ≤6 excerpts; a
rescued ask took ≈ 1.7–2.2 s wall (two loopback calls, first at ~50 ms, second
at ~650–840 ms), a lexical ask ≈ 1.2 s, fail-closed cases ≈ 0.5–1.2 s.

## Empirical trials that shaped (or were rejected by) the design

- **Deterministic morphological expansion (no model) — rejected.** Suffix
  rules cannot derive `bike → bicycles` or `courtesy car → loaner vehicles`,
  so the bike probe still misses. A model-free rescue does not exist for the
  target failure.
- **Model phrase expansion — rejected.** Replies like `"borrowed bike
  return"` never match, because the retriever matches whole words exactly.
  Only single-word forms work, so the expansion prompt demands single words
  with morphological variants.
- **Prompt term-count arms race — resolved.** Asking for "up to 24" made the
  model emit 25+ terms and truncate (`finish_reason: "length"`). The final
  prompt asks for 8–12 terms (the model emits 12–13) while Rust keeps a hard
  bound of 24 terms / 1152 bytes and rejects anything beyond it.
- **Known miss, honestly reported.** The "courtesy car" affair was not
  rescued in trials: in the demo corpus it is not even zero-overlap
  ("courtesy" matches the umbrella note), and its gold note's surface forms
  ("loaner vehicles … dropped off … closes at six") were not emitted by the
  expander. The failure mode is abstain / fail-closed, never a fabricated
  answer — the answer must still be verbatim inside a cited original.

## Limits

- Retrieval is still exact whole-word matching; the expansion can only help
  when the model emits an exact surface form present in a reviewed window.
- One expansion per ask — no fusion, no reranking, no second attempt.
- The 60 s transport timeout is asserted by the policy unit test but was not
  exercised live (waiting it out is impractical); unreachable-engine behavior
  is covered by the offline control above and the shipped e2e abort spec.
- The sensitive filter remains the deterministic blocklist + PAN detection,
  not a classifier.
