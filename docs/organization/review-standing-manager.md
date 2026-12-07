# Independent acceptance review — standing-manager loop + hardened runner

- **Reviewer session (independent acceptance authority):** `146512f4-a950-27ff-621d-100e34f9138f` — root session, cwd `/Users/oliver/.codex/worktrees/vestrum-standing-review/VestrumApp`, `mistral-large-4-0` / `reasoning_effort: high` (session store `~/.vibe/logs/session/unified/146512f4-…/{meta.json, generations/*/runtime-state.json}`, active lock `logs/session/active/146512f4-….lock.json` pid 43868; the unified `.session-index.json` is rebuilt lazily on session-idle and listed 66 idle entries at signing time — this live session's entry is derived from exactly those files and appears at the next rebuild).
- **Signed at:** 2026-12-06T13:35:55Z (final index re-check at commit time recorded in the receipt).
- **Verdict:** `workforce/runner-hardened` — **accept**. `workforce/org-standing` — **accept-with-conditions** (one required change, RC-1 below). Overall receipt verdict: **`accept-with-conditions`**.
- **Machine-readable receipt:** `orchestration/organization/review-standing-manager.receipt.json`
- **Reviewed revisions:** `workforce/org-standing` = `cdb7c8222978cd323c85ffebdba1bfb6eff0dfaf`; `workforce/runner-hardened` = `92249ad050b911e74a333ac7556fe67dc97a3c5b`; main baseline = `9ea5847efca169ce336fde9d0838d4dca7345b20`; supervisor mirror `run.py` sha256 `2fae340cc8ec6391dbd96b6e6f4c287f9d22aa58d1dd231830ad7fa2e221df02` (matches the brief's pinned hash). Candidate branches were **not** modified; nothing merged to main.

## Method

Fresh local clones into `/tmp/review-sr/{repo,runner,main}` (org-standing / runner-hardened / main); the primary checkout was never modified. All live runs used tmp state dirs, tmp git "primary checkouts", the branch's `fake_vibe.py` / a reviewer-authored fake runner, and `VIBE_HOME` redirected to a tmp dir (the real `~/.vibe` index was never read by probes). Synthetic data only; no remote pushes; nothing installed. Reviewer-authored adversarial probe suites (run at signing time, sources in `/tmp/review-sr/probes/`): `probe_wakeup.py` (8 probes), `probe_resume.py` (13), `probe_gate.py` (7), `probe_milestone.py` (12); machine-readable results + test outputs with sha256 in `/tmp/review-sr/evidence/` (hashes recorded in the receipt).

## Test evidence (fresh runs in tmp sandboxes, rc=0)

| Suite | Branch | Result | Output sha256 |
|---|---|---|---|
| `test_org_manager.py` | org-standing | **9/9 OK** | `7225562f727e99eaee3e671e295588f059fa9264544304c98c1bafa7acb48426` |
| `test_org_service.py` | org-standing | **15/15 OK** | `de6cfdd91c48b13d3ea9b005c078d069130e2f36e61be62c89dee8c902d104de` |
| `test_org_ops.py` (real store) | org-standing | **10/10 OK** | `7be736c623c4fe0daf591666ceb798ff60edd1b4b05f0ee5d7ba19acca78c3e5` |
| `test_run.py` (runner untouched on this branch, as required) | org-standing | 8/8 OK | `f766d2131ba98428a512b1c05bb327231e116c35afd67f95a4e47fc0ee6865bf` |
| `test_run.py` | runner-hardened | **18/18 OK** | `d70a6a5f03d2ca6faaa011ac0cdd82289a603c0af8166b744a745987ef367ccc` |
| `test_org_service.py` (against the hardened runner's CLI) | runner-hardened | 15/15 OK | `ebb39e1e9c212b747a60d38573ae4f6ef5451313e7258f0244ad587817420829` |
| `test_org_ops.py` (real store) | runner-hardened | 10/10 OK | `d5481f191264f2d802c3f13d65ebcf5fa96d998bfe94a2de2360ffae5a8976dc` |

## Per-requirement verdicts

### 1. Wake-up determinism — PASS (org-standing)
Reviewer probes (evidence sha256 `30749e3f5b23de396331d34500fd1267decc9b1b1098c6c480dd887b293117e9`, 8/8):
- **A1** awaiting_review event (worker completed → gate → awaiting_review) → **exactly one** manager `start` with `--workdir <primary root>`, no `--resume` on first start.
- **A2** second actionable event while the manager runs → still **one** dispatch (claim held; dedup).
- **A3** a *non-actionable* event (blocked task, no session id) with the watermark behind (`max_event_id > last_event_id`) → **no dispatch**; then a `ready` task → dispatch. Proves wake-up is gated on *actionable* queue state, not on mere event presence and never on a timer.
- **A4** manager finished → next actionable event → `run.py resume <job> --session <same sid>` (fake vibe saw `--resume <sid>`; still exactly one `start`).
- **A5** idle queue → zero runner calls, heartbeat intervals grew `0.2 → 0.4 → 0.8` (cap), service stayed alive — no spin.
- **A6** manager spawn failures (cap 3) → backoffs `0.2, 0.4, 0.8`, `attempts=3 ≤ cap+1`, status `failed`, dispatch count frozen afterwards — no storm.
- **A7** second `kind=manager` enqueue → rejected (`manager singleton`).
Branch's own tests (a)–(e) additionally cover the same paths end-to-end through the service loop; events are recorded on every status transition and on gate/review receipts (`events` table, `receipt:gate` observed).

### 2. Resume identity — PASS (runner-hardened)
Reviewer probes with a crafted fake `$VIBE_HOME/logs/session/unified/.session-index.json` (evidence sha256 `f81b7a7378624ba852e6e9b7b59d78e716f19853d3fd12ab8f17368273771ab9`, 13/13):
- **D1** manual `resume --session` with persisted `active_model` wrong → rc=2 refused, zero extra vibe calls. **D2** duplicate ambiguous entries → refused. **D3** index status `running` → refused ("live elsewhere"). **D4** active lock held by a live foreign pid → refused. **D5** absent session / malformed UUID → refused. **D11** `start --resume` with wrong `reasoning_effort` → rc=2 before any job dir is created.
- **D6** well-formed idle pinned session → allowed; vibe argv carries `--resume <sid>` and **no** `--model/--thinking` (Vibe rejects those with `--resume`).
- **D7** automatic budget-exhaustion (exit 3 / `turn_limit`) → supervisor re-attempted with `--resume <same sid>` after re-validation; fresh attempt alone pins `--model mistral-large-4-0 --thinking high`; 160 turns / 2700 s defaults, no price/token caps. **D8** budget exit + wrong persisted model → `resume_refused`, exactly 1 attempt, **never restarted from scratch**. **D9a/b/c** silent budget exit → 0 or 2 same-cwd candidates → `budget_exhausted_session_unknown`; exactly 1 pinned non-live candidate → recovered + resumed. **D10** live same-workdir session never taken over.
- Suite: 18/18 on the branch, covering manual+automatic fail-closed validation, collisions, double-launch flock, defaults.

### 3. Integration gate + manager memory — PASS with one finding (see F-1)
Reviewer probes (evidence sha256 `fc75b02da5eb22f63b42c96928c9563f6a8bbaa5ad5dc83bbeafd6d3e4567e0f`):
- **B1** accept receipt for the *wrong* sha → not integrated, `integration_rejected` receipt (reason states exact-commit match required), `…-integrate-remediate` task enqueued. **B2** exact-tip accept + passed gate receipt + clean protected diff → `integrated`. **B3** merge touching `orchestration/org/policy.json` → blocked. **B3b** accept without a passed gate receipt → not integrated. **B6** manager memory written atomically (tmp+fsync+rename), mode `0600`, fields `session_id/last_event_id/decisions/plans/escalations/updated_at`, no tmp leftovers.
- **B5 (adversarial, finding F-1):** an accept receipt whose `reviewer_session_id` **equals the standing manager's own session id** was accepted by `check_integration` and the task was marked `integrated` — the deterministic gate does not enforce reviewer independence (only the brief text instructs it; the milestone writer in `ops.py` *does* enforce it). See Required changes.

### 4. Escalation — PASS (with F-1 note)
- **B4** escalation recorded in manager memory (`sensitive-policy`) → task stays `awaiting_review`, `integration_escalated` receipt, no remediate task, no integration. The manager cannot self-approve *by instruction*, but the deterministic backstop has the F-1 hole above; RC-1 closes it.

### 5. Milestone `--out` — PASS
Reviewer probes (evidence sha256 `967ef002c7b56b5605fd0ca2c159cd3717ba8d58980a91365879c5bd0235b332`, 12/12): **C1** `--out …/standing-manager-milestone.json` happy path → written 0600 + `milestone` receipt on the non-review successor; **C2** `--out` through a symlink inside `artifacts/organization` → refused, nothing written outside; **C3** `..` traversal → refused; **C4** non-`*-milestone.json` name or wrong directory → refused; **C5** review-kind successor → refused; **C6** verdict≠accept → refused; **C7** reviewer_session_id == candidate session (self-approval) → refused; **C8** unauthenticated reviewer receipt → refused; **C9** service-identity mismatch → refused; **C10** `--root` ≠ primary checkout → refused; **C11** default still writes `bootstrap-milestone.json`; **C12** `policy.json` now protects `standing-manager-milestone.json` and `manager-memory.json`.

### 6. No regressions — PASS
All suites in the table above pass on their respective branches; `service.py` CLI parser is byte-identical to main on org-standing (diff of `build_parser` empty; only the `KINDS` tuple gained `manager`); runner CLI (`start/status/resume/cancel/_supervise`), stdout JSON shapes (`job`/`supervisor_pid`/`session_id`/`status`), `status --json` document and state.json fields (`status`, `pids`, `session_id`, `attempts`, `outcome`) are unchanged where `service.py` depends on them (additive `resume_refused` status and model/thinking pins only).

### 7. Runner reconciliation quality — PASS
Three-way diff main (`a2fad494…`) vs supervisor mirror (`2fae340c…`, verified against the brief's pinned sha256) vs branch (`030600c0…`): the branch **is** the mirror plus a pinned `--model` compatibility flag (rejected unless it equals `REQUIRED_MODEL`). Nothing from main was lost: the pid-unique tmp name (`state.json.<pid>.tmp`, line 104) is present, `wait_running` kept and improved (`expect_sup` detects a lost double-launch race), `new_job_dir` keeps the uuid-unique suffix, no `--max-price/--max-tokens` anywhere; main's only mirror-missing items were the insecure best-effort `recover_session_id` (correctly replaced by the strict single-candidate version) and the shared `.tmp` name (correctly replaced by the unique one). The 18 tests cover every new invariant (fail-closed resume validation manual+automatic, model/effort pins, ambiguity, live-session, recovery collisions, budgets, double-launch, early failure).

## Findings and required changes

- **F-1 (org-standing, required change RC-1):** `manager.check_integration` / `service.integrate_reviewed` accept any `verdict:"accept"` receipt with `reviewed == branch tip`; they do **not** check that the receipt's `reviewer_session_id` differs from the standing manager's (or the candidate's) session id. Probe B5 proved a self-approved accept (reviewer_session_id = manager session) integrates. **RC-1:** in `check_integration`, reject accept receipts whose `reviewer_session_id` is in the set of session ids recorded on the manager task and the candidate task (mirror `ops.py` milestone precondition iii), and add a regression test. Until RC-1 lands, the no-self-approve rule rests on the manager brief only — a buggy or malicious manager running in the primary checkout could record such a receipt in the store.

## Residual risks
- The standing manager runs in the primary checkout with write access to the queue store; the deterministic post-merge gate (protected paths + exact-tip accept + passed gate) is the backstop, and after RC-1 it also enforces reviewer independence. Merges whose second parent is not an `awaiting_review` task's branch tip are not adjudicated (by design).
- The unified session index is rebuilt lazily and lags live sessions; a resume of a session younger than the last index rebuild fails closed (`resume_refused`) even when legitimate — safe direction, retry after the index refreshes.
- A failed manager with a durable session id is revived at most once per service start (bounded, receipted) — intentional host-sleep/restart recovery, not a timer.
- `maybe_wake_manager` requires both new events *and* currently actionable tasks; an actionable task whose events were all consumed still re-wakes via the task-state check on the next loop — observed correct in A3b/A4.

## Verdict

- `workforce/runner-hardened` `92249ad050b911e74a333ac7556fe67dc97a3c5b` — **accept** (18/18 runner tests, 13/13 reviewer resume-identity probes, CLI contract intact, reconciliation clean).
- `workforce/org-standing` `cdb7c8222978cd323c85ffebdba1bfb6eff0dfaf` — **accept-with-conditions**: all principal requirements verified by fresh probes except the self-approval backstop; land **RC-1** (reviewer-independence check in the integration gate + regression test).
- Overall: **`accept-with-conditions`**. Neither branch was modified; no merge to main was made.
