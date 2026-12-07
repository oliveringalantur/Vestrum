# Splash adjudication — workforce/splash-adjudication

Independent adjudication of the completed Splash implementation and the blinded
review probes. Full machine-readable record: primary checkout
`artifacts/splash/review.json` (published 2026-12-07T08:16:58Z).

## Scope

- Probes: `acdf7c6` (blinded precommit cases + engine/app probes, `review/splash`)
- Candidate: `c2dc21b` (workforce/splash-local, on-device Qwen via loopback Splash)
- Integrated: `679296d` on main (excerpt rebind to originals + real stopped-runtime verification)
- Synthetic session: `/tmp/vibe-splash-review`; primary logs:
  `artifacts/splash/{main-check,final-live,real-stopped}.log`
- Fresh checks: live `GET /v1/models` serves exactly the pinned model; fresh engine
  probe 5/5 with model echoed on every completion; fresh synthetic Rust check of the
  Ask-path retrieval behavior at `679296d`.

## Disposition: ACCEPTED_WITH_FINDINGS

Verified: full gate green at `679296d` (main-check.log: fmt/clippy, all Rust tests,
evals, 30 gate tests, build, 54/54 e2e); candidate check green on `c2dc21b`;
final-live acceptance PASS (exact model, nonce-proven live answer, real citation
highlight, loopback-only requests, CORS-cleared origin, no redirect, stopped engine
fails closed); real-stopped.log confirms behavior with the actual process down;
engine probe 5/5 blinded cases, fresh and precommit.

### Product errors

- **P1 (top remaining substantive defect, non-blocking, fail-closed):** Ask-path
  retrieval coverage gap. `splash_prepare` uses `passages::retrieve`, which
  suppresses weak partial matches; a natural question overlapping the only relevant
  reviewed message in one common term ("Which platform do I need?" vs "Please board
  at platform 12.") yields NO RESULT — correct evidence never reaches the model.
  Reproduced fresh at `679296d`; reworded/identifier queries retrieve fine. No wrong
  answer is ever asserted. Recommended scope: workforce/splash-context.

### Probe errors (not product defects)

- E1 probe-run.log: recorder bug (`r.method is not a function` on serialized
  requests) invalidates all 11 reported failures.
- E2 unanswerable browser case: forbid pattern matched the echoed question; product
  correctly ABSTAINed.
- E3 redirect case: app status poll `GET /v1/models` miscounted as an engine
  request; the POST was never followed (final-live confirms no redirect followed).
- E4 conflicting-evidence browser case: 180s timeout from an ambiguous subject
  selector (two same-reference fixtures).
- E5 browser-side abort case: "Channel closed" environment fault; stopped-runtime
  covered by real-stopped.log.
- E6 "probe import status unexpected: Working locally…": status read raced the
  import; final-live passed clean.
- E7 accept-neg-model / accept-neg-stopped: expected failures of the negative
  harness runs (wrong model / unreachable engine) — fail-closed proven, not defects.

### Unverified

- Browser-level conflicting-evidence and excluded-evidence end-to-end (probe faults
  E4/P1); engine-level and Rust-level evidence stands in (ABSTAIN on conflict,
  downgrade-on-conflict unit test, splash-mock e2e).

## Context handoff

`artifacts/splash/context-result.json` was pending at review time, so this is the
initial review. Predeclared synthetic current-vs-stale and missing-authority
acceptance cases for workforce/splash-context are committed in
`review/splash-context-cases/` on this branch (next commit), authored before any
context candidate. Review any later context candidate on its exact tree against
those cases; no merge; local loopback Splash only; no remote product data.
