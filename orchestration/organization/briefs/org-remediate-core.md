# Task: Remediate review findings F1, F2(writer side), F3 on workforce/org-core

You are a fresh Large 4 remediation session (launcher pins `mistral-large-4-0`, `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically — continue seamlessly). Synthetic data only. No remote pushes. Work only in your worktree, on branch `workforce/org-core`.

## Read first
- `AGENTS.md`, `orchestration/organization/mandate.md`
- The independent review packet: `docs/organization/review-controlplane.md` and `orchestration/organization/review-controlplane.receipt.json` on branch `workforce/org-review` (in your worktree: `git fetch . ` not needed — branches are shared; `git show workforce/org-review:orchestration/organization/review-controlplane.receipt.json`). Focus on required_changes F1, F2, F3 (F4/F5 belong to the ops branch, handled by a parallel session — do NOT touch ops.py/detach.py/docs).
- `orchestration/org/service.py`, `orchestration/org/store.py`, `orchestration/tests/test_org_service.py`, `orchestration/run.py` (the REAL live runner — note `run.py status --json` prints INDENTED multi-line JSON, last line is `}`).
- The reviewer's probe suite: `git show workforce/org-review:orchestration/tests/test_org_review_probe.py` — use it as a reference for regression tests.

## Required fixes (exact)
1. **F1 (blocking)** — `service.py` runner status parsing: anywhere you parse `run.py status <job> --json` output, parse the FULL stdout (`json.loads(proc.stdout)`), not just the last line. The reviewer identified service.py:255 plus the same pattern near :397 and :506 — find every occurrence (grep for `splitlines()` / `json.loads(proc.stdout`) and fix all. Add a regression test that pipes a real indented multi-line JSON document (or runs the REAL `orchestration/run.py status --json` against a real fake-vibe job) and asserts the parsed dict has `status`.
2. **F2 (blocking, writer side)** — pid file format: make `service.py` write `<state_dir>/service.pid` as plain `<pid>\n` (move any structured info into the heartbeat JSON sidecar). Update `service.py verify` and any reader inside service.py accordingly.
3. **F3 (required)** — `ensure_worktree` (around service.py:343-360): `git worktree add -b workforce/<name>` fails if the branch already exists (observed: task burned its failure cap with "a branch named ... already exists"). Fix: if the branch exists, reuse it (checkout that branch into the new worktree path without `-b`, or if the worktree path already exists and is on that branch, reuse the path); if the path exists on a DIFFERENT branch, pick a fresh suffixed path. Add a receipt when reusing. Add a regression test: pre-create branch `workforce/live-x`, enqueue task that wants it, assert dispatch succeeds and the receipt records reuse.
4. Re-run the FULL suite: `python3 orchestration/tests/test_org_service.py` (must stay 10/10 plus your new regression tests) and `python3 orchestration/tests/test_run.py`. Also run the reviewer's probe file if it applies to core: `python3 orchestration/tests/test_org_review_probe.py` — copy it into your branch's tests only if you own the file (you may add `orchestration/tests/test_org_service.py` cases instead; do not create test_org_review_probe.py on this branch).
5. Update `orchestration/org/EVIDENCE.md` with the remediation evidence: commands, outputs, sha256, including a RAW (no shim) exercise against the real `orchestration/run.py` proving F1 fixed: enqueue a fake-vibe task, run service, confirm the task leaves `running` and reaches `awaiting_review` with a gate receipt.

## Boundaries
- Edit ONLY files under `orchestration/org/` (service.py, store.py if needed, README.md, EVIDENCE.md, policy.json only if strictly required — prefer not) and `orchestration/tests/test_org_service.py`. Do NOT touch ops.py, detach.py, plist, docs/organization/, run.py, product code, fixtures, evaluation.
- Commit on `workforce/org-core`. Do not merge to main. Do not self-approve — a second fresh independent reviewer will re-review.
- Final message: fixes applied with commit sha, test results, session id.
