# Standing-manager packet — autonomous Large 4 management, verified live (2026-12-06)

Compact packet for the principal. Reviewer-signed packets referenced below live in
`orchestration/organization/review-*.receipt.json` + `docs/organization/review-*.md`;
raw evidence (jobs, receipts, manager memory) is under the git-ignored
`artifacts/organization/`. All sessions are real Vibe 3.1.4 `mistral-large-4-0` /
`high` runs; unit tests use `fake_vibe.py` (marked simulated).

## 1. What was missing and what was built
At 13:51 the bootstrap chat manager had exited with 24 tasks `awaiting_review` and
nothing routing them. Built on main (merged at `eccc6ed`, reviewed by `146512f4`,
condition RC-1 remediated at `3db7a9a`):
`orchestration/org/manager.py` + store/service changes — an append-only **events**
table, a singleton `kind=manager` task (`standing-manager`), and an **event-driven
wake-up** (`maybe_wake_manager`): the service dispatches/resumes the ONE manager
session only when actionable events exist since the manager's watermark AND the
queue has actionable tasks AND no live manager holds the claim. Leases, dedup via
claim, exponential backoff (60 s ×2, cap 1800 s, failure cap 5), no timer, no idle
inference spin (manager exits when nothing is actionable; idle loop just
heartbeats). **Durable manager memory** `artifacts/organization/manager-memory.json`
(session_id, last_event_id, decisions, plans, escalations), written atomically after
every decision. **Exact-commit integration gate** with reviewer-independence
(RC-1: accept receipt whose reviewer session == manager/candidate session is
rejected — no self-approval), protected-path check on the merge, gate-passed
receipt required. **Escalations**: security-critical / sensitive-ownership-policy
decisions are recorded and left gated, never acted on. `ops milestone write --out`
now supports the protected `standing-manager-milestone.json`.

## 2. Verification of service-initiated autonomous management (no human events)
Bootstrap chat manager's last queue action: **13:55:26Z** (two backlog enqueues).
Everything below is service/manager-initiated queue-event dispatch afterwards.
- **Dispatch across restart**: service restarts `verify-restart` ok:true at
  86716→55907, 55907→15969, 44677→89356. After the first restart the new service
  created and dispatched `standing-manager` itself (events 1–2, 13:54:40Z,
  claimed_by service pid). Manager job resumed with the **same session UUID
  `d84dc732-448d-9661-9297-c8634b77e133`** across attempts 1→2→3→4
  (`run.py status` on `jobs/standing-manager-4effd3212531`; exact identity enforced
  by the hardened runner).
- **Consecutive decisions** (all in `manager-memory.json`, 24 decisions, 4 wakes:
  13:58:18, 14:46:15, 14:55:09, 15:08:08/15:16:23): enqueue-review ×3,
  review-accept + **integrate** `workforce/product-passage-identity` → main
  `c891341`; review-verdict on correspondence (not merged, stays experimental);
  **integrate** correspondence audit onto main as the Requests vertical slice
  `f0b230a` + principal release decisions `454a013`; enqueue-implement successors
  (`correspondence-audit-hardening-1`, `affairs-negation-polarity-1`); reject
  `remediate-bbe3900e8bec`; archive-remediate ×3 (environmental gate bug, root-caused
  at `da11021`); escalate ×3 + escalation-resolved (sensitive/ownership stay gated,
  authority = principal-decisions packet on main); docs-commit `edd22be`;
  browser-tools note. Live rejected candidates exercised: `browser-tools-check-1`
  and `product-passage-identity-review-1` (gate env bug, fixed), and
  `product-affairs-negation-1` (protected `core/tests/` additions → review +
  remediate successor).

## 3. Corrections required by the principal
- **Runner test discrepancy resolved**: main ran 8 runner tests because only the
  supervisor mirror had the hardened 18. Reconciled and merged at `13260e3`;
  main now runs **19/19** (`test_run.py`, incl. the new session-directory fallback
  test). Model `mistral-large-4-0` + `high` and exact session UUID are enforced
  fail-closed on manual AND automatic resumes (unified-index validation + per-session
  directory fallback `f93a47a`/`887ff73` — the index can lag, observed live when the
  manager session `d84dc732` had a directory but no index entry and its resume was
  wrongly refused; fixed and verified).
- **Session-ID conflation corrected** (`3e7d9df`): `01a24820-…` was the worker env
  `CODEX_SESSION_ID` (confirmed in `docs/results/browser-tools-check.md`), not a Vibe
  UUID. Actual Vibe session UUIDs (run.py job state/export.json + unified index):
  product reviewer `b50c98ed-a2c5-7957-3750-b5d2e3621ba0`; review#1 `c05f5130-…`;
  review#2 `3ee236fc-…`; standing review `146512f4-…`; standing manager
  `d84dc732-…`; product writer `143e1f62-…`; implementers `f122332c-…`,
  `7735d72b-…`; remediations `65a7c5fd-…`, `1c777ef6-…`, `9fbe0c3d-…`;
  affairs-negation writer `aab68945-…`, its review `7a7f2e76-…`, hardening
  `41d667ca-…`. Receipts/packet corrected to use these.

## 4. Real product work (not badge-only)
- **Affairs benchmark** (`evaluation/affairs`, independent sealed-key benchmark):
  main @5f3abca scored 29/36, severity-weighted misses incl. `negation_missed` (sev
  4: answerable-negative questions answered with abstention instead of the refusal),
  `stale_value` (German superseded amount), `authority_missed` (cross-sender
  dispute). Evidence integrated: `product-affairs-negation` branch (writer
  `aab68945`) implements the limited conservative fix — `core/src/negation.rs`:
  recognized field + explicit negation cue ⇒ refusal-on-record answer with exact
  span; otherwise abstain as before — plus a NEW held-out suite
  `evaluation/negation-cases/` (blinded corpus, must-still-abstain controls) and
  affairs replays on main vs branch. Under independent review
  (`product-affairs-negation-review-1`, `7a7f2e76`) with polarity successor
  `affairs-negation-polarity-1` enqueued by the manager.
- **Correspondence-audit findings** (`workforce/correspondence`: lexical baseline
  4/13 false "answered", quoted/stopword contamination): the standing manager ported
  the audit onto main as the Requests vertical slice (`f0b230a`) with a polarity
  counterexample (`454a013`) and enqueued `correspondence-audit-hardening-1`.
- Sensitive/ownership policy promotion remains **gated** (escalations in manager
  memory; authority packet `docs/organization/principal-decisions/product-audit.md`).

## 5. Browser tools from manager-launched workers — confirmed
`docs/results/browser-tools-check.md` on `workforce/browser-tools-check` (worker
launched by the standing manager via the service): `mcp_desk_browser` connected at
session start, no `mcp_transport_failed`; the `19f0ed0` launcher fix was the path
used in a fresh worktree without `node_modules`; worker drove the preview and read
the live mark element. The worker's own Vibe session is recorded in its run.py job.

## 6. Live vs simulated
Live: all Vibe sessions above; service install/restart (×4 verified), event-driven
manager dispatch + same-session resumes, 24 manager decisions, integrations
`c891341`/`f0b230a`, gate runs and rejections. Simulated: `fake_vibe.py` inside unit
tests only (marked in review receipts).

## 7. Limitations / residual risks (see docs/organization/TRUST.md)
Detached supervisor mode (launchd bootstrap EIO on this host; per-user fallback is
the exercised path; restart via `ops verify-restart` or re-`ops install`). Worktrees
are not OS-isolated; workers can read `~/.vibe` credentials — synthetic-only rule is
policy. Unified index can lag → runner now falls back to pinned session-directory
evidence (fail-closed otherwise). Gates run service-side without the worker
recursion guard (`da11021`). No remote pushes; release authority unchanged; no
credentials issued.

## 8. Reproduce
```sh
python3 orchestration/org/service.py verify
python3 orchestration/tests/test_org_manager.py    # 10/10
python3 orchestration/tests/test_org_service.py    # 16/16
python3 orchestration/tests/test_org_ops.py        # 10/10 real store
python3 orchestration/tests/test_run.py            # 19/19
python3 orchestration/org/service.py list --json
python3 -c "import json; m=json.load(open('artifacts/organization/manager-memory.json')); print(m['decisions'])"
python3 orchestration/org/service.py _ops verify-restart
```
