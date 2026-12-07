# Escalation packet — sensitive retrieval/ownership policy candidates (NOT acted on)

Recorded by the standing engineering manager (session `d84dc732-448d-9661-9297-c8634b77e133`)
on 2026-12-06. Per `orchestration/organization/mandate.md` and the standing brief, security-critical,
irreversible or sensitive retrieval/ownership-policy decisions are never acted on by the manager or
the service. The related queue tasks stay gated (`awaiting_review`); this packet is the review
material for the principal. Safe unrelated work continues.

## 1. `adopted-sensitive-evidence-b656639e5887` — branch `workforce/sensitive-evidence` @ `a74db370`
"Add a local eligibility boundary for explicit authentication secrets" (13 files, ~1844 insertions,
touches `src/types.ts`, `src/ui.tsx`, and more).
- Why escalated: this is a sensitive-evidence / visibility-policy decision. `docs/WORKFORCE.md`
  (independent visibility replay) found five sensitive search hits on five reviewed synthetic
  messages and requires evidence that index entries and interned tokens associated only with an
  excluded or erased source are actually retired (including after sustained churn) BEFORE any
  materialized index becomes the primary search path. Promoting an eligibility boundary for
  secrets is a sensitive retrieval-policy decision.
- Manager action: task left gated; `manager-verdict` receipt recorded on the task; escalation
  entry in `artifacts/organization/manager-memory.json`. No review-for-integration dispatched,
  no merge.

## 2. `adopted-ownership-2e9d487e75ab` — branch `workforce/ownership` @ `2e5005e`
"Add portable account-scoped source occurrence store" (`core/src/store.rs` +1037 lines,
`docs/results/occurrence-store.md`, 8 files).
- Why escalated: account-scoped source occurrence identity is an ownership-policy decision
  (docs/ORCHESTRATION.md: mandatory only before a second account or live sync; currently neither
  exists). `docs/WORKFORCE.md` requires separating source-occurrence identity from blob identity
  with proven independent review, deletion and retrieval before promotion. This is a
  sensitive ownership-policy change to core storage semantics.
- Manager action: task left gated; receipt + memory escalation; no merge.

## 3. `adopted-evaluation-bc3c65e4f6d2` — branch `workforce/evaluation` @ `bf72928`
"Add independent synthetic multi-affair benchmark (`evaluation/affairs`)" (40 files, ~8822 insertions).
- Why escalated: evaluator changes hold separate authority (docs/ORCHESTRATION.md delegation
  register: "Separate authority over scope, sensitive data access, evaluator changes…").
  `evaluation/visibility/` is a protected path; a new benchmark under `evaluation/` changes the
  evaluation oracle and needs principal-approved held-out judgments before any use in gating.
- Manager action: task left gated; receipt + memory escalation; no merge, no use in gates.

## Needed decision (principal)
For each candidate: promote with conditions, commission a specific evidence study (e.g. token
retirement under churn for sensitive-evidence; occurrence-vs-blob identity proof for ownership;
independently sampled held-out labels for the affairs benchmark), or reject. Until decided, these
branches remain experimental and gated.
