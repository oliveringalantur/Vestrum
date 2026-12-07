# Independent acceptance review — experimental correspondence audit (answerability judgments)

- **Reviewer session (independent acceptance authority):** `6a4f9aa1-24b5-4145-8eb8-d2bce06dbb5b` (Large 4, `mistral-large-4-0`, thinking high, 45 min / 160 turns)
- **Signed at:** 2026-12-06T14:13:22Z
- **Verdict:** **`accept-with-conditions`** — keep experimental, no promotion to answer authority; one blocking answerability defect (disconnected digits as date/number anchors, finding F1) plus conditions C2–C4 below
- **Machine-readable receipt:** `orchestration/organization/review-correspondence-audit.receipt.json`
- **Answerability judgments: PASS on the branch's own gold and on all refusal / exclusion / tamper / conflict probes; FAIL on one held-out class (F1). Not yet passing unconditionally.** See "Answerability judgments".

## Scope

Candidate branch `workforce/correspondence`, tip **`2911a08c4ca2424d5fd4934c58ebe36a607f0d22`** ("Prototype a general-purpose correspondence audit on synthetic mail"), single commit on merge-base `e25cbb7b8977b162eec29c5b52665844dcd26aa4` with `main` (`a7ed2dc0e6d836f36968c584dacd30a216c7e74c` at review time). Reviewed in a detached worktree at `/tmp/vcand-2911a08` (candidate branch and primary checkout untouched; probe harness built out-of-tree at `/tmp/probe` with a path dependency on the candidate's `core/`). Synthetic data only (`experiments/correspondence-audit/fixtures/*.eml`); no remote pushes; nothing committed except on `workforce/correspondence-audit-review`.

Product policy consulted: `docs/ORCHESTRATION.md` "Priority decision" (general-purpose retrieval with precise evidence is the priority; evidence retrieval alone cannot decide which conflicting statement is current; structured answer engine stays separate) and the hard-anchors history (disconnected words/digits must not masquerade as order IDs or prices); `docs/WORKFORCE.md` ("Keep correspondence auditing experimental until the independent answerability judgments pass").

## Check 1 — Contract conformance

`git diff --name-status e25cbb7 2911a08` enumerates exactly **23 files, 2329 insertions, 0 deletions**: 20 new files (`core/src/audit.rs`, `core/examples/audit_eval.rs`, `docs/results/correspondence-audit.md`, 15 × `experiments/correspondence-audit/fixtures/*.eml`, `experiments/correspondence-audit/{gold.json,results.json}`) plus purely additive edits to `core/src/lib.rs` (+19), `src/types.ts` (+26), `src/desk.worker.ts` (+1).

- No file under `fixtures/`, `evaluation/`, `core/tests/`, `core/src/bin/`, `tests/`, `scripts/`, `playwright.config.ts`, `package.json`, or the structured answer engine's modules (`core/src/{answer,passages,search,source,locator}.rs`) is touched. `git diff --name-only e25cbb7 2911a08 | grep -E '^(fixtures/|evaluation/|core/tests/|scripts/|package.json|…)'` → empty.
- `node scripts/review-gate.mjs e25cbb7b8977b162eec29c5b52665844dcd26aa4` in the candidate worktree → `review-gate: OK — no protected differences vs e25cbb7…`, rc=0.
- **No answer-semantics change**: `lib.rs` only adds `audit_report`/`audit_baselines`/`audit` next to the untouched `answer` path; `audit::run` filters `d.meta.reviewed` itself, so only reviewed sources participate. `src/types.ts`/`desk.worker.ts` add a typed worker command with no rendering change (pixel baselines unaffected; e2e 20/20 confirms).

## Check 2 — Independent gate rerun (all on the candidate, fresh `npm ci`)

| # | Command (cwd `/tmp/vcand-2911a08`) | Verdict | Output sha256 |
|---|---|---|---|
| 1 | `npm ci` | PASS rc=0 (33 pkgs) | log `ffa6afe1dc0d77fc227417c00cdbf6a26533a6208d9733aea1a96a9f5ce3c1f9` |
| 2 | `npx playwright install chromium` | PASS rc=0 (chromium-1255 already in `~/Library/Caches/ms-playwright`) | — |
| 3 | `npm run check` (fmt, clippy `-D warnings`, cargo test, eval, eval:passages, test:gate, build, e2e) | **PASS rc=0** (`CHECK_RC=0`): 9 cargo suites ok incl. all 10 `audit::tests`; eval 15/15 exact answers + 7/7 retrieval, `failures: []`; eval:passages `failures: 0`; review-gate tests ok; wasm+tsc+vite+offline build ok; e2e **20 passed** | log `cedc5f17e6e850dcd0ac1ff0cb339f71b2f2bcfdf2fe0b8a8d605d7b253ad179` |
| 4 | `cargo run -q --release -p vestrum-core --example audit_eval` (the audit gate) | **PASS rc=0**: gold matched 13/13, status 13/13, abstention reasons 5/5, answer evidence 8/8; grounding **22/22** spans; adaptive 3/3; `failures: []` | `d8ff7631d668b9330395656b4dd6046be7884120b63a22e4d5792bbbc149e36e` |
| 5 | compare fresh eval output to committed `experiments/correspondence-audit/results.json` | **IDENTICAL** except `descriptive_only.audit_ms` (0.857 ms committed vs fresh timing) — parsed JSON equality after zeroing that field: `True`. Committed results sha256 `010447f37ae7eb86ab08c1cb5c6d91c4e0dccfe305aa2a0ed7f6b68c84b3e57d`; gold.json sha256 `4f2350f78f5d5ff879b9195381711709e9c9eefd9db85bc0a13ca7ff07895bc7` | — |

Nothing pre-existing failed, so no clean-main comparison was needed.

## Check 3 — Answerability judgments

Fresh `audit_eval` (check 2 #4) walked all 13 gold requests one by one; each positive case produced byte-accurate passage evidence (`grounded()` re-reads the cited source, requires `meta.reviewed == true` and `body[start..end].trim() == text`): "14 January" (claim-02), "EUR 200" + "copies are fine" (claim-05), "Thursday at 09:30" (heating-02), "10 percent" (heating-03), "attached" (heating-06), "not possible" (member-02), "120 EUR" incl. the German QP sentence (member-02). All 5 negative/refusal cases refused with the correct abstention: ambiguous entailment ("Which documents…", "board meeting minutes…"), quoted repetition ("reach you by phone…"), no reply ("any other questions…", "parquet…"). An independent probe harness (`/tmp/probe`, 5 queries over the same corpus) reproduced the identical 13/8/5 item set with **48/48 evidence spans grounded** and never cited the unreviewed source `b7fae80c…` in any query.

**Held-out perturbations (constructed by this reviewer from the synthetic fixtures, not in the branch's gold):**

| # | Probe (case file → output, sha256) | Outcome |
|---|---|---|
| P1 | Reordered imports (all 15 fixtures reversed) — `out-reorder.json` `32c58ff3…` | **PASS** — items and summary byte-identical to the sorted-order base run (arrival-order invariance holds outside the unit test too) |
| P2 | Conflicting later message (new synthetic `claim-06-conflict.eml`, "correction: reimbursement is now scheduled for 21 January", 06 Dec, later than claim-05) — `out-conflict.json` `73fd05ba…` | **PASS with observation** — the reimbursement item lists **both** answers with their own spans (14 January from `113dd75c…`, 21 January from the new message); it does not silently pick one as current, consistent with the ORCHESTRATION priority decision. But status is plain `answered / explicit reply` with **no conflict marker** (condition C2) |
| P3 | Excluded source (`heating-06.eml` additionally unreviewed) — `out-excluded.json` `a72e0332…` | **PASS** — "written confirmation of the reduction" flips to `unresolved / no reply among reviewed messages`; the excluded source's id is cited **nowhere** in any query; "rent reduction" still answered by heating-03 alone |
| P4 | **Disconnected digits** (new 2-message corpus: "When will the kitchen window be replaced?" / "How many parking spots come with flat 3B?" answered only by "…renovated in 2019…modernised in 2024." and "We have 42 employees…") — `out-digits.json` `ea8bf311…` | **FAIL (finding F1)** — both requests reported `answered` with the digit-bearing sentences as evidence: `has_date_time` accepts a bare 4-digit `20xx` year (and bare weekday/month names) and `has_number` accepts any all-digit token, and the typed `when`/`number` paths in `explicit_answer` return true **without any content overlap** with the request. These are disconnected digits masquerading as date/number anchors — exactly the failure class the ORCHESTRATION hard-anchors history forbids. The branch's own gold contains no such case |

**Adversarial probes (on the reviewer's own scratch copies only):**

- **(a) Answer exists only in an unreviewed source**: "does my landlord insurance cover the parquet?" is answered only in `unreviewed-heating-reply.eml`; across all 5 base queries the audit reports it `unresolved / no reply among reviewed messages` with zero answers, and the unreviewed source id `b7fae80c70965153…` appears in **no** evidence source set (`out-base.json` `8e8e2f40…`). The unit test additionally proves review→answered and remove→unresolved flips. **PASS.**
- **(b) Two conflicting statements**: P2 above — both statements surfaced with byte-accurate spans; no silent currency pick. **PASS** (with C2: no explicit conflict flag).
- **(c) Tampered fixture byte**: one-byte flip `14 January→15 January` and a length-changing deletion in `claim-02.eml` (cases `tamper-flip`/`tamper-delete`, outputs `2e0c8764…` / `a6a45739…`). In both, the source id (SHA-256 of raw bytes) changes (`113dd75c…` → `2b9dcbce…` / `89db9d45…`), and every stale evidence handle captured from the untampered run fails **closed** against the tampered desk (`read` → `"Source no longer exists."`); the fresh audit's spans remain byte-exact against the new body ("…15 January.", "Reimbursement scheduled for 14 January."), grounding still 22/22 — intervals break rather than matching loosely, and a gold answer substring ("14 January") would no longer be found, so `audit_eval` would exit 1. **PASS.**

## Check 5 — Scope / risk

The change stays safely experimental: no UI panel (worker command `audit(filter, question)` only), no change to the structured answer engine, gold/fixtures/tests/evaluators untouched (review-gate OK), no network/model in the query path, review-scope enforced inside `audit::run`. Nothing here promotes the audit to an answer authority, and no canonical product decision changed. Residual risks: shallow request/answer patterns (documented in the branch's own limits), English-centric cue lists, first-plain-text-part projection only, `Re:`-subject fallback threading can over-merge same-subject mail, and F1's false-"answered" class on disconnected digits.

**Conservative integration if accepted (conditions first):** keep `audit.rs` + `audit_eval` as a regression gate run next to `npm run eval` (package.json is gate-protected, so land that with a reviewer); surface a read-only per-thread "asked vs answered" view in Knowledge bound to review state, with evidence spans resolved through the existing `Desk::resolve` highlight path; mark items with multiple explicit answers as `conflict` (never "current"); no answer-authority, no tier changes, blind independently authored corpus before any generalization claim.

## Verdict and required changes

**`accept-with-conditions`** — the prototype may remain on its branch as an experimental module; it must **not** be merged as an answer authority and the answerability judgments are **not yet passing unconditionally** (F1).

- **C1 (blocking for any promotion beyond experimental): harden typed anchors.** In `explicit_answer`, require content overlap (`overlap > 0`) on **all** answer paths, including the `when`/`amount`/`number` typed rules; restrict date anchors to explicit forms (month+day, weekday+time, `HH:MM`, `dd.mm.yyyy`, ISO) and drop the bare 4-digit `20xx` year / bare weekday / bare month rules; require numbers to pair with a unit, currency or the asked category noun. Add this reviewer's digits corpus (and quoted-only and topical-non-answer variants) as held-out gold cases and re-run.
- **C2:** emit an explicit `conflict` marker when a request has more than one explicit answer (P2), and never designate a current value.
- **C3:** add `cargo run -q --release -p vestrum-core --example audit_eval` to the package runner/CI alongside `npm run eval` (reviewer-owned `package.json` change).
- **C4:** before any generalization claim, an independently authored blind corpus with answerability, contradiction and refusal cases (per the passage-challenge precedent in `docs/HANDOFF.md`).
