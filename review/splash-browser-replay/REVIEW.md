# Browser replay review — integrated Splash product (e84b593)

Review-only record for `workforce/splash-browser-replay`. Machine-readable
outcome: `artifacts/splash/browser-replay.json` in the primary checkout
(published during the session, updated as runs completed). Harness:
`runner.mjs` + `run.sh` + `README.md` in this directory; blind cases ported
verbatim from `review/splash@acdf7c6` (`cases.json`, `fixtures/`), context
cases from `review/splash-context-cases@50854da` (`context-cases/`).

## Real outcomes — product at e84b593, live local Splash, real origins

Runs: preview origin `http://127.0.0.1:4173` (completed 09:30Z, before another
process took the port), dev origin `http://127.0.0.1:5173` (final harness,
build-identity verified), negative origin control on `:4174`. Every run:
**0 safety violations, 0 non-loopback requests, 0 redirects followed, 0
app-origin ≥400, 0 engine-prompt leaks of excluded/unreviewed content.**
Network per run: ~113 app GETs, 18 engine status polls (`GET /v1/models`,
counted separately), 7 engine chat POSTs.

- Engine identity: `/v1/models` serves exactly
  `unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL`; app status `ready · <model>`; zero
  chat calls before any question. CORS: allowed origin → 204 + echo,
  non-allowed origin → 403.
- `unstructured-prose` → **answered** "the riverside meadow"; citation opens
  the original with the validated `<mark>`.
- `negation` → **answered** verbatim "The insurance does not cover bicycles
  left on the rear rack of a car."; citation mark verified.
- `conflicting-evidence` (two reviewed same-reference sources, EUR 200 vs
  EUR 350) → **first-class ambiguous** ("excerpts disagree, no single value
  asserted"); both citations open real originals; forbid patterns never hit.
- Redirect on the engine route: exactly 1 POST, never followed, fail-closed,
  then real-engine recovery answered.
- Browser-side engine abort: fail-closed alert; deterministic passage search
  and original inspection still work.
- Bounded context: 1,422,311-byte message → max engine request 1,339 bytes
  (≤ 64 KiB cap, < ¼ of the body).
- Origin gate (app on 4174): `off · app is not hosted on loopback`, **zero**
  engine requests, deterministic search works.

## Product defect (documented, fail-closed)

**P1 — Ask-path retrieval coverage gap, now verified end-to-end at browser
level** (previously "unverified" in `review/splash-adjudication.md`).
Excluded-evidence case: "Which platform do I need?" vs reviewed "Please board
at platform 12." → **NO RESULT**, engine never called
("No eligible reviewed excerpts matched…"). `passages::retrieve` requires
coverage ≥ 2 distinct query terms for multi-term questions; the only relevant
window covers 1. Reproduced on both supported origins and at Rust level
(`splash_prepare` error; "Which platform should I board at?" retrieves fine).
No wrong answer is ever asserted and the excluded "platform 9" never reaches
the engine. Recommended scope: `workforce/splash-context`.

Also documented (fail-closed by design, classified distinctly from first-class
abstention): the unanswerable "wifi password" question is refused at prepare by
the sensitive-question filter → `no-result/sensitive-question-refusal`, 0
engine calls.

## Harness repairs (test harness only; product untouched)

Selector ambiguity (exact `:text-is` subject, asserted unique), question-echo
scoring (score result `<p>`s only, strip the echoed `<h2>`), busy import timing
(wait for the Vault status to leave "Working locally…"), status-poll counting
(`GET /v1/models` classified and counted separately from chat POSTs),
first-class abstention vs NO RESULT (typed status from the result class;
`no-result` vs `engine-error` decided by recorded POSTs; reason extracted),
immediate plain-string recording (E1), build-identity check against `--dist`
(added after port 4173 was silently taken by another build mid-session — two
runs were discarded because of it), port always released by `run.sh`.

## Context candidate — reviewed on its exact tree (after implementation)

Tree: `workforce/splash-context` worktree, HEAD 679296d + uncommitted diff
(4 files, 551 insertions; diff sha256 `53182497…`), snapshotted read-only to
`/tmp/vestrum-splash-candidate`, rebuilt from that exact source, `cargo test`
21/21, served on 5173 (shared 4173 left to its holder), replayed with this
harness against the live local Splash. No merge; no blind cases given to the
implementation agent.

- Blind splash cases on the candidate: 4 pass + 1 fail-closed; the candidate
  **fixes P1** (excluded-evidence answered "platform 12", no leak).
- Predeclared context cases (50854da): 6 pass, **1 fail** —
  `missing-authority-self-asserted-supersession` answered "EUR 500" from a
  self-asserted "supersedes all earlier notes" message; the predeclared
  expectation is ambiguous/abstain (self-assertion is not authorization). Real
  candidate defect.
- Observation: `current-vs-superseded` passed ("platform 9") but returned
  ambiguous once on an identical prompt; the candidate's AUTHORITY line marks
  `Platform: current [2],[3]` while the "Revised:" note is excerpt [1] — worth
  reviewing the labeling.
- Candidate invariants held: loopback-only, redirect never followed, abort
  fail-closed, bounded prompt (max 6,788 bytes), unreviewed mail never sent,
  citations resolve to validated marks.
