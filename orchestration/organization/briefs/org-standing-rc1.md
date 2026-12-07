# Task: Remediate review condition RC-1 on the standing-manager branch

You are a fresh Large 4 remediation session (launcher pins `mistral-large-4-0`, `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically — continue seamlessly). Synthetic data only. No remote pushes. Work only in your worktree, branch `workforce/org-standing-r1` (branched from `workforce/org-standing`).

## Read first
- `AGENTS.md`, `orchestration/organization/mandate.md`
- Reviewer packet: `git show workforce/standing-review:orchestration/organization/review-standing-manager.receipt.json` — required_change RC-1 (finding F-1, probe B5): `check_integration` (manager.py / service.integrate_reviewed) accepts a verdict=accept receipt with reviewed == exact branch tip but does NOT check reviewer independence; a receipt whose reviewer_session_id equals the standing manager's own session id integrates the task (self-approval). And `git show workforce/standing-review:docs/organization/review-standing-manager.md` for the full probe details.
- `orchestration/org/manager.py`, `orchestration/org/service.py`, `orchestration/org/ops.py` (ops.py milestone write precondition (iii) is the model to mirror), `orchestration/tests/test_org_manager.py` (probe-style tests).

## Required fix (exact)
1. In the integration gate (`check_integration` / `integrate_reviewed` wherever it lives), reject accept receipts whose `reviewer_session_id` is in the session-id set recorded on the manager task AND the candidate task (mirror ops.py milestone precondition iii). On rejection: record an `integration_rejected` receipt with reason `reviewer session is the manager/candidate session (self-approval)`, do NOT integrate, and enqueue a remediate task (same as a gate failure).
2. Add a regression test to `orchestration/tests/test_org_manager.py` reproducing probe B5: accept receipt with reviewer_session_id == manager session id, reviewed == exact tip → must NOT integrate, receipt integration_rejected present, remediate enqueued. Also a control: accept receipt with an independent session id + exact tip + gate pass → integrates.
3. Re-run: `python3 orchestration/tests/test_org_manager.py` (all pass incl. new test), `test_org_service.py` (15/15), `test_org_ops.py` (10/10 real store). Note the runner on this branch is still the 8-test main version — that is expected; do not touch run.py/test_run.py.
4. Update `orchestration/org/README.md` integration-gate section with the reviewer-independence rule.

## Boundaries
- Edit ONLY files under `orchestration/org/` and `orchestration/tests/test_org_manager.py` (+ README section). Do NOT touch run.py, test_run.py, product code, fixtures, evaluation, policy.json. Commit on `workforce/org-standing-r1`; do not merge to main. A fresh independent reviewer will re-verify after landing. Final message: commit sha, test results, session id.
