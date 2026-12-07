# Task: Independent review of the negation-polarity candidate (successor to the principal-rejected a6e3f44)

You are a fresh Large 4 reviewer session with INDEPENDENT ACCEPTANCE AUTHORITY over one candidate branch. Launcher pins `mistral-large-4-0` `--thinking high`; 45 min / 160 turns; on budget exhaustion the SAME session resumes. Synthetic data only. No remote pushes. Commit only on your own branch; do not modify the candidate branch or the primary checkout.

## Read first (inside your worktree)
- `AGENTS.md`, `README.md`, `docs/HANDOFF.md`
- `docs/organization/principal-decisions/product-audit.md` (main @ `454a013`): the previous candidate `a6e3f44` is REJECTED on a polarity counterexample; require predicate, polarity and subject alignment, or abstention, on mixed clauses; the actual rendered answer must be comprehensible, including an independently verified positive refusal; the principal probe `evaluation/principal-polarity/replay.mjs` (on main) is an independent MINIMUM gate and reviewers must add UNSEEN contrasts; never treat a candidate-authored benchmark as held out.
- Candidate branch `workforce/affairs-negation-polarity`, tip `c3ab82e`: `core/src/polarity.rs` (new ~1065 lines), `core/src/answer.rs` (+23), `core/src/lib.rs`, `src/ui.tsx` (+93/-46 — refusal rendering), `src/main.tsx`, `src/types.ts`, `docs/results/polarity-refusal.md`. The candidate's gate passed: `npm run check` + `node evaluation/principal-polarity/replay.mjs` (output_sha256 4453524522feb7cd...).

## Your checks (run everything; record commands, outputs, sha256)
1. **Contract conformance**: `git diff --name-only <merge-base>..c3ab82e` — no protected paths (`fixtures/`, `evaluation/visibility/`, `core/tests/`, `scripts/review-gate.mjs`, `evaluation/affairs` frozen, etc.). Confirm `core/tests/` untouched and `evaluation/affairs` byte-identical to main.
2. **Polarity correctness (core risk)**: read `core/src/polarity.rs` end to end. Verify the principal's three bicycle-locks cases behave exactly as required (no refusal on the two affirmative sentences; cited refusal only on the explicit non-coverage sentence). Then construct AT LEAST 8 UNSEEN contrast cases (scratch harness, synthetic fixtures you author): affirmative/negated amounts, "covers X but not Y" mixed clauses, subject mismatch (helmets vs locks), double negation, negated deductible, question about an unreviewed source, stale locator, quoted repetition. Each must align or abstain — record the table.
3. **Engine semantics**: the change must only affect refusal-on-record behavior; existing answer outputs for present fields must be unchanged. Run `npm run check` fully (cargo fmt/clippy/test, eval, eval:passages, test:gate, build, e2e) and `node evaluation/principal-polarity/replay.mjs` fresh; compare eval results to main (no regressions on the frozen affairs corpus: main scored 29/36 with zero span-integrity errors — the candidate must not lower that and must fix polarity misses).
4. **Rendered answer**: the UI change in `src/ui.tsx` renders refusals comprehensibly (run the preview, click through a refusal answer, screenshot desktop + 390px, check accessible name). Pixel baselines must still pass inside the e2e gate.
5. **Adversarial**: tamper a fixture byte → evidence handles fail closed; remove review state → no citation.

## Deliverables (commit on your branch `workforce/affairs-negation-polarity-review`)
- `docs/organization/review-affairs-negation-polarity.md` — signed packet: reviewed sha, checks with commands+verdicts+sha256, the unseen-contrast probe table, verdict `accept` | `accept-with-conditions` | `reject`, required changes, residual risks.
- `orchestration/organization/review-affairs-negation-polarity.receipt.json` — {schema_version:1, verdict, reviewer_session_id, reviewed:{branch, sha}, tests:[...], probes:[...], signed_at}.
- Do not merge to main; the manager adjudicates. Final message: verdict, reviewed sha, receipt path, session id, test summary, polarity replay result.
