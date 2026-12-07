# Task: Negation polarity fix — refusal-on-record with predicate/polarity/subject alignment

You are a fresh Large 4 implementer session (launcher pins `mistral-large-4-0`, `--thinking high`;
45 min / 160 turns; on budget exhaustion the SAME session resumes). Synthetic data only. No
remote pushes. Commit only on your own branch; do not touch the primary checkout.

## Read first (inside your worktree)
- `AGENTS.md`, `README.md`, `docs/HANDOFF.md`, `docs/ORCHESTRATION.md`
- The recorded principal decision `docs/organization/principal-decisions/product-audit.md`
  (main @ `454a013`): the previous negation candidate `a6e3f44` is **REJECTED** on a polarity
  counterexample. Probe: "Does our policy cover replacement bicycle locks?" on three reviewed
  sources — only the third ("Our policy does not cover replacement bicycle locks.") supports a
  cited refusal; the first two must NOT produce a refusal about locks. The independent minimum
  gate is `evaluation/principal-polarity/replay.mjs` on main; reviewers will add unseen
  contrasts.
- The rejected candidate branch `workforce/product-affairs-negation` @ `a6e3f44` (read-only
  reference — do NOT build on it as-is; its `core/src/negation.rs` mishandles mixed clauses).
  Start your branch from current main (which already contains the Requests vertical slice).

## The work
Implement negation-aware refusal-on-record on the structured query path, correctly:
1. **Polarity alignment**: a refusal about X is supported only by a source sentence whose
   predicate, polarity and subject align with the question (negated coverage supports refusal;
   affirmative coverage must not). On mixed clauses ("covers locks but not helmets"), require
   clause-level alignment or abstain. The principal's three-source probe must pass exactly.
2. **Abstention over wrong answers**: when alignment cannot be established, abstain with a
   reason — never emit an unsupported refusal or an unsupported affirmative answer.
3. **Comprehensible rendered answer**: the user-visible answer (including a positive refusal)
   must be readable and cite byte-accurate evidence from reviewed sources only.
4. Never treat a candidate-authored benchmark as held out; do not modify
   `evaluation/affairs` (frozen regression reference per the principal) or any protected path.

## Gate (run yourself and report; independent reviewer reruns)
- `npm ci`, `npx playwright install chromium` if needed
- `npm run check` (cargo fmt/clippy/test, eval, eval:passages, test:gate, build, e2e) — all pass
- `node evaluation/principal-polarity/replay.mjs` — must pass (independent minimum gate)
- Add your own held-out polarity contrasts as unit tests in `core/src` (NOT `core/tests/`,
  which is protected) — e.g. affirmative/negated/irrelevant-subject variants, mixed clauses,
  unreviewed-source negations.

## Boundaries
- Edit only `core/src/**` (new module + answer-path wiring), `src/**` if a typed worker command
  is needed, and docs under `docs/results/`. Do NOT touch `fixtures/`, `evaluation/`,
  `core/tests/`, `scripts/`, `package.json`, protected paths, or the frozen benchmark.
- Do not merge to main; do not self-approve — a separate independent reviewer has acceptance
  authority and will add unseen contrasts.
- Final message: tests + results (incl. polarity replay output), branch tip sha, session id.
