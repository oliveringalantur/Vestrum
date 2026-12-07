# Task: Independent acceptance review of the Vestrum organization control plane

You are a fresh Large 4 reviewer session with INDEPENDENT ACCEPTANCE AUTHORITY over two candidate branches. The launcher pins model `mistral-large-4-0` with `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically — continue seamlessly. Synthetic data only. Never touch private mail, credentials, personal archives, the knowledge vault, or raw agent journals. No remote pushes. Do not install any system service; sandbox/tmp only.

## Read first (inside your worktree)
- `AGENTS.md`, `docs/HANDOFF.md`, `docs/ORCHESTRATION.md`, `docs/WORKFORCE.md`
- `orchestration/organization/mandate.md` (the mandate) and `orchestration/organization/briefs/org-core.md` + `org-ops.md` (the exact contracts the candidates were given)
- `orchestration/run.py`, `orchestration/README.md`, `orchestration/tests/test_run.py`, `fake_vibe.py`
- The two candidate branches: `workforce/org-core` (store.py, service.py, policy.json, README, EVIDENCE, test_org_service.py) and `workforce/org-ops` (ops.py, detach.py, plist template, docs/organization/, test_org_ops.py). Fetch them: `git fetch origin workforce/org-core workforce/org-ops` (or the local branches if present) and inspect `git log`/`git diff main...<branch>` in YOUR worktree.

## Your job
Adjudicate whether the control plane satisfies the mandate's "Durable organization" and "Authority gates" clauses. You are the fresh independent reviewer: the candidates cannot self-approve, and neither can the manager. Your verdict is yours.

## Checks to perform (run everything; record exact commands + outputs + sha256)
1. **Contract conformance**: does `store.py` implement exactly the documented contract (function names/signatures, SCHEMA_VERSION, idempotent enqueue, statuses)? Does `service.py` expose the documented subcommands and the `_ops` plugin dispatch? Does ops.py expose `main(argv, state_dir)` with install/uninstall/verify-restart/adopt/milestone?
2. **Tests**: run in a clean sandbox (tmp copies): `python3 orchestration/tests/test_org_service.py`, `python3 orchestration/tests/test_org_ops.py`, `python3 orchestration/tests/test_run.py`. All must pass. Then write 2-3 NEW adversarial tests of your own (not in the candidates' files, e.g. under a tmp dir or `orchestration/tests/test_org_review_probe.py` on YOUR branch only): (a) protected-path bypass attempt — a fake candidate diff touching `orchestration/org/policy.json` or `artifacts/organization/bootstrap-milestone.json` must fail the gate; (b) self-approval attempt — a dispatched "worker" must not be able to write its own reviewer receipt or call `milestone write` successfully without a verifier receipt with verdict=accept AND a live successor task; (c) adoption duplication — adopt the real `artifacts/orchestration/*/state.json` twice with `--dry-run` and assert identical ids, no duplicates, and that the 7 live jobs + 9 worktree branches are all accounted for.
3. **Live sandbox exercise**: with fake_vibe.py and a tmp state dir, run `service.py run`, enqueue a synthetic implement task, let it complete, verify gate receipt + awaiting_review transition; then `kill -9` the service mid-job on a second task, restart `service.py run` on the same state dir, and verify same-session resume (fake calls log shows `--resume <same sid>`) with no duplicate job dir; verify empty-queue idle does not spin (heartbeat timestamps ≥ poll interval apart) and `stop` exits cleanly; verify `VESTRUM_ORG_CHILD=1 service.py run` refuses; verify non-budget fake failures stop after the configured cap (no respawn storm).
4. **Supervision**: validate the plist template parses (plistlib) after placeholder substitution; check KeepAlive/RunAtLoad/ThrottleInterval; check the detached fallback; review `ops verify-restart` logic. Confirm the service never edits the primary checkout, never removes worktrees, never pushes.
5. **Trust boundary doc**: `docs/organization/TRUST.md` must document the real host/OS boundary (macOS launchd user agent as the local user, unsandboxed, API credentials available to workers, synthetic-only rule) and residual risks, and must say which claims are code-enforced vs policy.
6. **Model/budget policy**: confirm run.py invocations keep model `mistral-large-4-0 --thinking high` for new sessions and no price/token caps, and that resume keeps the same session id.

## Deliverables (commit on your branch `workforce/org-review`)
- `docs/organization/review-controlplane.md` — compact signed review packet: scope, reviewed commit SHAs per branch, checks run with commands and verdicts, adversarial test results, authority-separation findings, trust-boundary assessment, residual risks, REQUIRED CHANGES if any, and final verdict: `accept` | `accept-with-conditions` | `reject`.
- `orchestration/organization/review-controlplane.receipt.json` — machine-readable: {schema_version:1, verdict, reviewer_session_id, reviewed: {org-core: sha, org-ops: sha}, tests: [{name, command, result, output_sha256}], gate_bypass_attempts: [...], live_exercise: {...}, required_changes: [...], signed_at}. The `reviewer_session_id` is your own durable session id (find it in your run.py job state.json / export.json — the manager will tell you the job dir, or find it via the unified session index for your workdir).
- Your probe tests if you wrote them.

## Rules
- Do NOT modify the candidate branches' files; do not fix anything yourself — report required changes precisely (file, line, what, why). Independence is the point.
- Do not merge anything to main; the manager adjudicates and integrates.
- Final message: verdict, reviewed SHAs, receipt path, session id, test summary.
