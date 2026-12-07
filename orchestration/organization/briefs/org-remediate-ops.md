# Task: Remediate review findings F2(reader side), F4, F5 on workforce/org-ops

You are a fresh Large 4 remediation session (launcher pins `mistral-large-4-0`, `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically — continue seamlessly). Synthetic data only. No remote pushes. Work only in your worktree, on branch `workforce/org-ops`.

## Read first
- `AGENTS.md`, `orchestration/organization/mandate.md`
- The independent review packet on `workforce/org-review`: `git show workforce/org-review:orchestration/organization/review-controlplane.receipt.json` and `git show workforce/org-review:docs/organization/review-controlplane.md`. Your findings: F2 (reader side), F4 (authority gate), F5 (doc drift). F1/F3 belong to the core branch, handled by a parallel session — do NOT touch service.py/store.py.
- `orchestration/org/ops.py`, `orchestration/org/detach.py`, `orchestration/tests/test_org_ops.py`, and the store contract in `git show workforce/org-core:orchestration/org/store.py`.
- The reviewer's probe: `git show workforce/org-review:orchestration/tests/test_org_review_probe.py`, especially test_04 and test_05 (milestone self-approval).

## Required fixes (exact)
1. **F2 (blocking, reader side)** — make `ops.py:_read_pid_file` and `detach.py:read_pid` accept BOTH formats: plain `<pid>\n` and JSON `{"pid": ...}`. The parallel core session changes the writer to plain pid; your readers must handle both so the two branches interoperate in either merge order. Add tests for both formats.
2. **F4 (required, authority gate)** — harden `ops milestone write` against self-approval:
   - The `--reviewer` receipt must live at a protected location: accept only a path under `<root>/orchestration/organization/` matching `review-*.receipt.json` (committed, manager-controlled), OR a receipt file whose sha256 is recorded as a receipt on the corresponding review task in the queue (verify via store.record_receipt lookup: the receipt file's sha256 must equal a receipt recorded on a task of kind `review`). Implement the store-backed check: look up tasks with kind=review, their receipts, and require the presented receipt file's sha256 to match one of them. A worker cannot record receipts on review tasks through the normal workflow (receipts are written by the service/manager only — verify that and note it in code comments where the invariant lives).
   - Require `reviewer_session_id` to differ from the session ids recorded on the candidate task and the successor task (pass them via `--candidate-session` / read from store) — reject otherwise.
   - Pin `--root` to the primary checkout discovered via `git rev-parse --show-toplevel` of the state dir; refuse if the milestone path would resolve outside `<root>/artifacts/organization/bootstrap-milestone.json`.
   - Add regression probes: forged accept receipt NOT recorded in the store → rc!=0, nothing written; forged receipt with reviewer_session_id equal to the candidate's session id → rc!=0; receipt recorded on a non-review task → rc!=0; path escape attempt → rc!=0; happy path still works.
3. **F5 (minor)** — `docs/organization/README.md`: add the missing `adopted-done` status to the queue schema summary (check `store.STATUSES` on workforce/org-core for the exact list).
4. Re-run `python3 orchestration/tests/test_org_ops.py` against the REAL store: check out or merge `workforce/org-core` into a scratch branch in your worktree for testing ONLY (do not commit any merge; test by copying `orchestration/org/store.py`+`service.py`+`policy.json` into a tmp tree, or by running the tests from a temporary merge worktree). All tests must pass with `STORE MODE: real`. Update `orchestration/org/OPS-EVIDENCE.md` with remediation evidence (commands, outputs, sha256, live vs fake).

## Boundaries
- Edit ONLY: `orchestration/org/ops.py`, `orchestration/org/detach.py`, `orchestration/org/OPS-EVIDENCE.md`, `docs/organization/README.md`, `orchestration/tests/test_org_ops.py`. Do NOT touch service.py/store.py/run.py/plist/product/fixtures/evaluation.
- Commit on `workforce/org-ops`. Do not merge to main. Do not self-approve — a second fresh independent reviewer will re-review both branches together.
- Final message: fixes applied with commit sha, test results (real-store mode), session id.
