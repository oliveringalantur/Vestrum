# Task: Harden the experimental correspondence audit (reviewer conditions C1/C2 + held-out cases)

You are a fresh Large 4 implementer session (launcher pins `mistral-large-4-0`, `--thinking high`; 45 min / 160 turns; on budget exhaustion the SAME session resumes). Synthetic data only (`experiments/correspondence-audit/fixtures/*.eml` and your own new synthetic fixtures). No remote pushes. Commit only on your own branch; do not touch the primary checkout.

## Read first (inside your worktree)
- `AGENTS.md`, `README.md`, `docs/HANDOFF.md`, `docs/ORCHESTRATION.md`, `docs/WORKFORCE.md`
- The independent review packet: `docs/organization/review-correspondence-audit.md` on branch `workforce/correspondence-audit-review` (also committed to main after this cycle) and its machine-readable receipt `orchestration/organization/review-correspondence-audit.receipt.json` on the same branch. Verdict: **accept-with-conditions**; answerability judgments PASS on the branch's own gold and all refusal/exclusion/tamper/conflict probes, but **FAIL on one held-out class (F1: disconnected digits masquerading as date/number anchors)**.
- The candidate code: branch `review/followup-correspondence` (contains `workforce/correspondence` @ `2911a08c` plus a held-out review harness commit `e5a0a5b`) or `workforce/correspondence` directly. Start your branch from main, then `git merge --no-ff review/followup-correspondence` (resolve in favor of that branch; it is main + audit + harness).

## The work (conditions from the review)
1. **C1 (blocking): harden typed anchors in `core/src/audit.rs` `explicit_answer`.** Require content overlap (`overlap > 0`) on ALL answer paths, including the typed `when`/`amount`/`number` rules (today they return true with zero overlap). Restrict date anchors to explicit forms only: month+day, weekday+time, `HH:MM`, `dd.mm.yyyy`, ISO — drop the bare 4-digit `20xx` year, bare weekday, and bare month-name rules. Require numbers to pair with a unit, currency, or the asked category noun. This is the hard-anchors failure class from docs/ORCHESTRATION.md: disconnected words/digits must not masquerade as order IDs, prices, dates.
2. **C2: explicit `conflict` marker.** When a request has more than one explicit answer (see probe P2 in the packet), mark the item `conflict` and never designate any value as "current" (evidence retrieval cannot decide currency).
3. **Held-out gold cases.** Add to `experiments/correspondence-audit/gold.json` (or a clearly linked held-out file the harness runs): the reviewer's digits corpus (year-only and bare-count answers to when/how-many questions), quoted-only repetition, topical-non-answer, and the conflicting-later-message case. Re-run the audit evaluation: it must pass 100% on gold AND held-out, with refusal (not false "answered") on the F1 class.
4. Update `docs/results/correspondence-audit.md` with what changed and the new results; keep the module experimental — no UI wiring, no answer-authority, no tier changes, no change to the structured answer engine.

## Gate (run yourself and report; the independent reviewer reruns)
- `npm ci`, `npx playwright install chromium` if needed
- `npm run check` (full: cargo fmt/clippy/test, eval, eval:passages, test:gate, build, e2e) — all pass
- `cargo run -q --release -p vestrum-core --example audit_eval` — must exit 0 with the extended gold/held-out set

## Boundaries
- Edit ONLY: `core/src/audit.rs`, `core/src/lib.rs` (if needed), `core/examples/audit_eval.rs`, `experiments/correspondence-audit/**`, `docs/results/correspondence-audit.md`. Do NOT touch `package.json` (C3 is reviewer-owned), `fixtures/`, `evaluation/`, `core/tests/`, `scripts/`, `src/`, or any protected path. Do not merge to main; do not self-approve — a separate independent reviewer has acceptance authority next cycle.
- Final message: tests run + results, branch tip sha, session id, audit_eval output summary (gold + held-out pass rates).
