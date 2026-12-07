# Independent acceptance review — Vestrum organization control plane

- **Reviewer session (independent acceptance authority):** `c05f5130-27d3-d517-1458-363ad09dd54f` (job `org-review-b325525de554`, supervisor pid live at review time, workdir `…/vestrum-org-review/VestrumApp`, 160 turns / 2700 s, Large 4 high)
- **Signed at:** 2026-12-06T09:59:57Z
- **Verdict:** **`reject`** (rework required; see Required changes — two blocking integration defects found only by live exercise, plus two hardening items)
- **Machine-readable receipt:** `orchestration/organization/review-controlplane.receipt.json`
- **Probe tests:** `orchestration/tests/test_org_review_probe.py` (reviewer-authored, not part of either candidate)

## Scope

Adjudicate the mandate's **"Durable organization"** and **"Authority gates"** clauses
(`orchestration/organization/mandate.md`) for the two candidate branches:

| Branch | Commit | Contents reviewed |
|---|---|---|
| `workforce/org-core` | `1389ee71e74a184cc1c89274097ba709057841b2` | `orchestration/org/{store.py, service.py, policy.json, README.md, EVIDENCE.md, __init__.py}`, `orchestration/tests/test_org_service.py` |
| `workforce/org-ops` | `915215df392d14adfcbfd95cdb25957e60abb2ca` | `orchestration/org/{ops.py, detach.py, ai.vestrum.org.service.plist, OPS-EVIDENCE.md}`, `docs/organization/{README.md, TRUST.md}`, `orchestration/tests/test_org_ops.py` |

Context branches the service is wired against: `workforce/supervisor` `f7e51a9ea68d66ece6a73f258fdd8ed8c13ebc3a` (live `run.py`, `tests/fake_vibe.py`, `tests/test_run.py`) and `main` `5f3abcaa96d9a3d82c25791f75c7f447bcd4afbe`. All execution was in tmp sandboxes (`/tmp/orgreview/*`) built with `git archive` of each branch plus a merged tree (org-ops + org-core org package + supervisor runner/tests). Synthetic data only; no private mail/credentials/vault/journals touched; no remote pushes; nothing installed as a system service.

## Checks run (commands, verdicts, output sha256)

| # | Command (cwd) | Result | Output sha256 |
|---|---|---|---|
| 1 | `python3 orchestration/tests/test_org_service.py` (sandbox @org-core) | PASS 10/10, rc=0 | `179fb69755eaa4f374f395764ff357017ce339e1362feee698ac9222488e322b` |
| 2 | `python3 orchestration/tests/test_org_ops.py` (sandbox @org-ops, store absent → contract stub) | PASS 8/8, rc=0 | `9262b09b05d258ce004c292812fcbd7a8eb20f6161f254583345436e20b1b4ac` |
| 3 | `python3 orchestration/tests/test_run.py` (sandbox @supervisor, git-initialized) | PASS 18/18, rc=0 | `786f8a9bc793a8fc4171481757d0a2b6ec83c6a39cd71a39954eb66eea0c7787` |
| 4 | `python3 orchestration/tests/test_org_ops.py` (merged tree, real store) | PASS 8/8 real-store, rc=0 | `c26cecdd507b8790e0de42b441b37f596c1f040a87d006b7b6bed13f17881131` |
| 5 | `python3 orchestration/tests/test_org_service.py` (merged tree) | PASS 10/10, rc=0 | `514e2601236c8e060c57db5d1ae985c92fb79cc1bff718a1746309de408d0faf` |
| 6 | `python3 orchestration/tests/test_run.py` (merged tree) | PASS 18/18, rc=0 | `497e343214ab93d4e417c3bdf06238295308232e8866594d701231cb3af52bf9` |
| 7 | `python3 orchestration/tests/test_org_review_probe.py` (reviewer probes, merged tree) | PASS 10/10, rc=0 | `4b61f2106e4f500f39c78eec310c01be45b47436c07a15b3ec45f42afddb13f0` |
| 8 | live exercise, **raw real `run.py`** (no shim): enqueue + `service.py run`, fake_vibe | **FAIL — finding F1**: queue stuck `running` while `run.py` reports `completed` | `dcef830dca5a8b587b28b4bd8a8d95a47aa70c53d5384b346f8c74539320c3c6` |
| 9 | live exercise v4 with reviewer shim (compacts only `status --json` output; candidate code untouched) | PASS all phases (details below) | `0ef4e2669e94d53bc16b43febcc75c4d24324aeabfb8a45e61559419b6f018bd` |
| 10 | pid-format probe: real `service.py run`, then `ops.py verify-restart` + `detach.py status` | **FAIL — finding F2**: `verify-restart` rc=2, `detach status` pid=null | `eb246092ad9bd260d6b1cb65c757b2dc582f6b4151af1e6bf81d415eed2023ce` |

Contract conformance (check 1) was verified by inspection + `inspect.signature`: `store.SCHEMA_VERSION == 1`; `STATUSES` = exactly the 12 documented statuses; `enqueue_task(state_dir, *, id=None, kind, name, brief_path=None, brief_sha256=None, worktree=None, branch=None, base_commit=None, depends_on=(), priority=100, config=None, created_by='service')` with idempotent ON-CONFLICT enqueue and ready/blocked dep semantics; `get_task/list_tasks/update_task (whitelist)/claim_task/release_task/record_receipt` all present and transactional. `service.py` exposes exactly `run, enqueue, list, status, pause, resume, stop, verify, _ops`; `_ops` dispatches to `ops.main(argv, state_dir)` and exits 2 when `ops.py` is absent (probed). `ops.py` exposes `main(argv, state_dir=None)` with `install, uninstall, verify-restart, adopt, milestone write`.

## Adversarial probes (reviewer-authored, `test_org_review_probe.py`, 10/10 pass)

**(a) Protected-path bypass attempts — all rejected by the deterministic gate:**
- fake candidate diff touching `orchestration/org/policy.json` → task `rejected`, gate receipt `protected_violations=["orchestration/org/policy.json"]`, auto-`remediate` task enqueued on the same worktree/branch;
- force-added (`git add -f`, bypassing `.gitignore`) `artifacts/organization/bootstrap-milestone.json` → `rejected`, violation recorded;
- `fixtures/gold.json` (directory-prefix protected path) → `rejected`;
- control: benign diff (`src/notes.md`) → gate `passed`, `awaiting_review`.

**(b) Self-approval attempts against `milestone write`:** missing reviewer file, invalid JSON, `verdict=reject`, accept without `reviewer_session_id`, unknown successor, successor in `archived`, service-identity mismatch, dead service pid — **all fail non-zero and write nothing** (no tmp leftovers). **However**, a worker that forges its own receipt (`verdict=accept` + its own session id) with a live successor **succeeds** (probe `test_05`) — see finding F4.

**(c) Adoption duplication:** `ops adopt --root /Users/oliver/Projects/VestrumApp --dry-run` run twice against the real live jobs: **20 job dirs with `state.json` → identical 20 `adopted-<jobdir>` ids in both runs, zero duplicates**; all **12 `workforce/*` worktree branches accounted for** (adopted via job branch or `adopted-wt-*`, or skipped as already covered; 9 pre-org branches + org-core/org-ops/org-review); the 2 currently live jobs (engineering-manager `45947d0e-…`, org-review `c05f5130-…`) map to `running` with their session ids. Dry-run wrote nothing to any store.

## Live sandbox exercise (check 3) — merged tree, real `run.py` + `fake_vibe.py`, tmp state dir

With the reviewer shim around F1 (output sha `0ef4e266…`):
- **Happy path:** enqueue → dispatch (worktree `workforce/live-a` created under the worktree root only) → vibe argv `--model mistral-large-4-0 --thinking high --max-turns 160 --time-limit 2700` (no price/token caps) → gate receipt `passed=true, output_sha256=b3e6157d…` → `awaiting_review`; `service.py verify` rc=0 ok=true; single job dir.
- **kill -9 mid-job + restart on same state dir:** receipts `[worktree, start, recovered, resume, gate]`, `attempts=2`, **same job dir (no duplicate)**, run.py attempt 2 = `--resume 11111111-2222-4333-8444-555555555555` — **same-session resume confirmed**; fake calls log shows the `--resume <same sid>` vibe call.
- **Idle:** heartbeat intervals 0.2→0.4→0.8 (cap) with mtime gaps ≥ 0.207 s — **no empty-queue spin**; `stop` → exit rc=0, `service.pid` removed.
- **`VESTRUM_ORG_CHILD=1 service.py run` → rc 3** (self-recursion guard); second instance → rc 4 (flock).
- **Non-budget failures:** `failure_cap=3` → task `failed` with `attempts=3, consecutive_failures=3`, exactly 3 vibe calls (1 start + 2 `--resume <same sid>`) — **no respawn storm**; clean stop rc=0.
- Sandbox root `git status` clean afterwards — the service never edits the primary checkout; only `git worktree add` under the worktree root.

**Without the shim (raw real runner, sha `dcef830d…`): the job never leaves `running`** — see F1.

## Supervision (check 4)

- Plist template renders with all placeholders substituted and **parses via `plistlib`** (probe `test_07`): `Label=ai.vestrum.org.service`, `RunAtLoad=true`, `KeepAlive=true`, `ThrottleInterval=10`, `ProgramArguments=[python, <root>/orchestration/org/service.py, run, --state-dir, <sd>]`, `EnvironmentVariables` has `VESTRUM_ORG=1` and **not** `VESTRUM_ORG_CHILD`, PATH carried over; round-trips through `plistlib.dumps/loads`.
- Detached fallback (`detach.py`) starts the service via `setsid`/`start_new_session=True` with logs under `<state_dir>/logs/` and a pid file; `stop` SIGTERM→SIGKILL; tested live with a sleeper and in the ops suite.
- `ops verify-restart` logic is sound (old pid alive → kickstart -k / detach restart → assert new pid ≠ old, alive, heartbeat refreshed ≤ 60 s, `service.py verify` ok → JSON receipt, rc 3 on failure) — **but is broken in practice by F2**.
- Safety greps: no `worktree remove/prune`, no `push`, no `reset --hard`/`checkout --`/`clean -fd`, no network ops anywhere in `service.py/store.py/ops.py/detach.py`; the only git mutation in the service is `worktree add` (service.py:354); gate and verify use read-only `diff`/`status`.

## Trust boundary doc (check 5)

`docs/organization/TRUST.md` (org-ops) documents the real host boundary: macOS launchd user agent `ai.vestrum.org.service` in `gui/501` running as `oliver`, **unsandboxed**, with `~/.vibe` (API credentials) readable by the service and every worker; worktrees not OS-isolated from the primary checkout; synthetic-only rule; residual risks (worker exfiltration, service inside the trust boundary, KeepAlive as availability not security); and an explicit **code-enforced vs policy** table — including the honest admission that reviewer independence is policy, not code (which matches finding F4). Satisfies check 5.

## Model/budget policy (check 6)

`run.py` (supervisor): `REQUIRED_MODEL="mistral-large-4-0"`, `REQUIRED_THINKING="high"`, `DEFAULT_TURNS=160`, `DEFAULT_SECONDS=2700`; `build_command` adds `--model mistral-large-4-0 --thinking high` for new sessions and `--resume <sid>` for resumes; **no `--max-price`/`--max-tokens` anywhere**; every resume is fail-closed validated against the unified session index (exact model/effort, unambiguous, not live elsewhere); budget exhaustion resumes the **same session id** with a fresh full budget; unknown session → `budget_exhausted_session_unknown`, never from scratch. `service.py` dispatch defaults to `--turns 160 --seconds 2700`. Live vibe argv confirmed in the exercise. Satisfies check 6.

## Findings

### F1 — BLOCKING: `service.py` cannot parse the real runner's `status --json` output
`orchestration/org/service.py:255` (`runner_status`) does `json.loads(proc.stdout.strip().splitlines()[-1])`, but the live `run.py:766` prints `json.dumps(state, indent=2)` — multi-line, last line `}`. The `ValueError` is swallowed in `poll_task` as "transient", so against the real runner **dispatched jobs never leave `running`**: no gate, no `awaiting_review`, no re-attach, no failure handling (evidence sha `dcef830d…`: queue `running` while `run.py` says `completed`). The candidates' tests only used a fake runner printing single-line JSON; EVIDENCE.md states the runner was emulated.
**Required change:** `service.py:255` parse the whole stdout (`json.loads(proc.stdout)`); make the same `splitlines()[-1]` pattern robust at `service.py:397` and `:506` (start/resume print single-line today, but the contract should not depend on it).

### F2 — BLOCKING: `service.pid` format mismatch between service and ops/detach
`service.py:206` writes JSON `{"pid": …, "started_at": …}`; `ops.py:370` (`_read_pid_file`) and `detach.py:62` (`read_pid`) parse a plain int. Against a real running service: `ops verify-restart` exits 2 (`cannot read service pid …`), `ops milestone write` precondition (iii) always fails, `detach status/stop` misread the pid (evidence sha `eb246092…`). The ops tests passed only because they write plain-int pid files themselves.
**Required change:** one pid-file format. Recommend `service.py` writes plain `<pid>\n` (move `started_at` into the heartbeat) **or** `ops._read_pid_file`/`detach.read_pid` accept both formats.

### F3 — `ensure_worktree` fails permanently on an existing branch
`service.py:343-360`: if `workforce/<name>` already exists (e.g. the worktree dir was removed out-of-band, leaving the branch), `git worktree add -b` fails, the task burns its failure cap without ever dispatching (observed live: 3 failures `a branch named 'workforce/live-c' already exists` → `failed`). **Required change:** reuse/checkout an existing branch, or fail with an actionable receipt naming the conflict.

### F4 — Milestone gate does not authenticate the reviewer receipt (authority gap)
`ops.py cmd_milestone_write` checks only that the `--reviewer` file parses, has `verdict=="accept"` and a `reviewer_session_id`. Probe `test_05` shows a dispatched worker that forges such a file (its own session id) and knows a live successor id + service pid **can write the milestone** (protected path itself is gate-checked only inside candidate worktrees; `--root` can target the primary checkout). TRUST.md honestly marks reviewer independence as policy-only. **Required change:** bind the receipt to the queue — e.g. require it at a protected path whose sha256 is recorded as a receipt on the review task, require `reviewer_session_id` to differ from every session id recorded on the candidate/successor tasks, and pin `--root` for `milestone write` to the primary checkout.

### Minor
- `docs/organization/README.md` (org-ops) "Queue schema summary" omits the `adopted-done` status that core documents and implements.

## Authority-separation assessment

Separation of writer / reviewer / deterministic gate / manager is structurally present and mostly enforced in code: idempotent enqueue, claim/lease, protected-path gate on candidate diffs (probes a), append-only receipts, milestone preconditions (probe b), `_ops` plugin isolation, self-recursion guard, single-instance lock. Two gaps: **F1/F2 are integration defects that break the gate/verify path against the real runner and service**, and **F4 leaves self-approval technically possible** at the milestone. Until those land, the "Authority gates" clause is not satisfied in live operation even though the unit-level contracts pass.

## Residual risks (accepted, documented)

- The whole control plane runs as the local user, unsandboxed, with API credentials reachable by workers (TRUST.md); no code can prevent a malicious worker from reading user files — mitigated only by the synthetic-data policy and review separation.
- launchd KeepAlive/ThrottleInterval bound respawn storms but authenticate nothing; detached mode has no OS-level KeepAlive (verify-restart is the supported path — currently blocked by F2).
- The reviewer shim used in live-exercise phase 9 is reviewer-side only; no candidate file was modified.

## REQUIRED CHANGES

1. **F1** `orchestration/org/service.py:255` — parse full stdout in `runner_status` (and harden `:397`, `:506`). Blocking.
2. **F2** unify `service.pid` format across `service.py:206`, `ops.py:370`, `detach.py:62`. Blocking for `verify-restart`/`milestone write`/`detach stop`.
3. **F3** `service.py` `ensure_worktree` — handle pre-existing `workforce/<name>` branch.
4. **F4** `ops.py` `cmd_milestone_write` — authenticate the reviewer receipt (protected path + queue-recorded sha256 + `reviewer_session_id` ≠ candidate session ids; pin `--root`).
5. Minor: add `adopted-done` to the schema summary in `docs/organization/README.md`.

Re-review required after remediation (fresh independent session); the reviewer probes in `orchestration/tests/test_org_review_probe.py` plus the live exercise transcript cover the regression surface.

## Final verdict

**`reject`** — the durable-organization semantics are well implemented and pass every contract-level and adversarial test, but as submitted the control plane does not function against the live runner (F1) and its verified-restart/milestone commands do not function against the real service (F2); the authority gate remains bypassable by a forged receipt (F4). All four required changes are small and precisely located above.
