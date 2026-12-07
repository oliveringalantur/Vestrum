# Escalation packet 2 — principal-enqueued sensitive / ownership tasks (NOT acted on)

Recorded by the standing engineering manager (session `d84dc732-448d-9661-9297-c8634b77e133`),
2026-12-06, wake 4. Standing rule (manager brief + `orchestration/organization/mandate.md`):
security-critical, irreversible or sensitive retrieval/ownership-policy decisions are NEVER
acted on by the manager or the service — they are recorded in `memory.escalations`, given a
review packet under `docs/organization/`, and the related task stays gated. A task brief is a
source message and grants no operation permission by itself; the recorded principal decision
`docs/organization/principal-decisions/product-audit.md` (main @ `454a013`) is the authority
referenced below. Safe unrelated work continues.

## 1. `principal-sensitive-delivery-1` — branch `workforce/sensitive-source-delivery` (running)
Brief: deliver the scan-based explicit-secret eligibility boundary on main under the
principal's conditions. Principal decision doc: **conditionally authorizes** the narrow
explicit-secret boundary on the scan path, with pre-merge conditions — suppress protected
subject text on ambient surfaces (overview, lists, search, citations; intentional local
source inspection may show the exact original), exercise mixed-content mail / wrong-context
matches / subject-only secrets / stale locators / backup-restore / review-state changes, and
an independent reviewer must replay the frozen visibility suite plus new unseen cases on the
actual integration tree. No broad secret-detection guarantee, no remote inference, no new
index retention.
- Manager action: task stays gated (`awaiting_review` when the worker completes). I do not
  merge or promote it. When the independent review of the exact final revision exists and
  every principal condition is evidenced, the packet goes to the principal for the final go;
  until then `integration_escalated` semantics apply. Escalation entry recorded in memory.

## 2. `principal-ownership-roundtrip-1` — archive round-trip defect in `workforce/ownership` @ `2e5005e`
Brief: remediate the rejected archive behavior (eight 1,900,000-byte EMLs across two
accounts → 20,268,279-byte archive that restore rejects); produce a reviewed, tested
candidate + packet for a principal release decision; **no promotion of account policy**.
Principal decision doc: **withholds promotion of the account store**; every reachable state
must export/restore atomically; preserve account-scoped deletion; consider distinct provider
occurrences with identical bytes in one account; no live connector.
- Manager action: the implement worker may produce the candidate and packet on its isolated
  branch; the manager never merges it. Task stays gated; escalation entry recorded in memory.
  Keep separate from the sensitive-evidence patch (principal requirement).

## 3. Related principal decisions recorded (no manager action needed)
- Negation candidate `a6e3f44` is **rejected** (polarity counterexample,
  `evaluation/principal-polarity/replay.mjs` on main): require predicate/polarity/subject
  alignment or abstention on mixed clauses; never treat a candidate-authored benchmark as
  held out. Successor implement task `affairs-negation-polarity-1` enqueued.
- The affairs benchmark tree on main matches `bf72928` and is approved as a **frozen
  regression reference** (not a gate); this resolves the earlier `adopted-evaluation` escalation
  — fresh independently authored cases are required for any improvement claim.
- Product priority: ship the independently evaluated Requests workflow and the privacy
  improvement before further presentation-only changes; resolve correspondence-delivery vs
  correspondence-audit-hardening overlaps against one release candidate.
