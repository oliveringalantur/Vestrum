# Bootstrap packet — Vestrum Large 4 engineering organization (2026-12-06)

Signed-off compact packet for the principal. Raw material lives under the git-ignored
`artifacts/` tree (jobs, receipts, logs); this packet plus the committed receipts are
the reproducible evidence. All worker/reviewer/manager sessions below were REAL Vibe
3.1.4 invocations of `mistral-large-4-0` with `--thinking high`, 160 turns / 2700 s per
attempt, no price/token caps, same-session resume on budget exhaustion (via
`orchestration/run.py`). Only the unit tests use `orchestration/tests/fake_vibe.py`
(simulated) — marked as such.

## 1. What runs now
- **Control plane** (committed on main): `orchestration/org/{store.py,service.py,ops.py,detach.py,policy.json}`, tests `orchestration/tests/test_org_{service,ops}.py` + `test_run.py`, runner `orchestration/run.py`, docs `orchestration/org/README.md`, `docs/organization/{README.md,TRUST.md}`.
- **Service identity**: detached supervisor mode (launchd `bootstrap` fails with EIO in this host environment; fallback exercised per mandate), state dir `/Users/oliver/Projects/VestrumApp/artifacts/organization/`, pid file `service.pid` (plain `<pid>`), heartbeat sidecar, single-instance flock `service.lock`. Current pid at milestone time is in the milestone receipt.
- **Verified restart command**: `python3 orchestration/org/service.py _ops verify-restart` — observed live: pid 57666→57696 and 57696→86716, `ok:true` (new pid differs, alive, heartbeat fresh ≤60 s, `service.py verify` clean, protected paths clean). In detached mode the restart is `kill -TERM <pid> && python3 orchestration/org/detach.py start --state-dir …`.
- **Queue**: SQLite WAL `artifacts/organization/queue.db`; 28 pre-existing jobs/branches adopted idempotently via `ops adopt` (two runs → identical ids, no duplicates). Pause/stop/resume: `service.py pause|resume|stop`; explicit paths in `docs/organization/README.md`.

## 2. Authority gates (separate writer / reviewer / deterministic gate / manager)
- Writer, reviewer and remediation run in isolated worktrees under `/Users/oliver/.codex/worktrees/<name>/VestrumApp` on `workforce/*` branches; the manager integrates into main only after review.
- Deterministic gate per task (default org test suites; `npm run check` for product tasks) + protected-path check (`policy.json`: policy file, milestone, review-gate, fixtures, evaluation/visibility, core/tests) → `awaiting_review` / `rejected`+auto-remediate.
- Milestone write is fail-closed: reviewer receipt must be a committed `orchestration/organization/review-*.receipt.json` or store-recorded on a `kind=review` task; reviewer session id must differ from candidate/successor session ids; `--successor` must be a non-review task in an active status (condition R1); `--root` pinned to the primary checkout. Verified by reviewer probes A–J.

## 3. Live evidence (session / commit / hashes)
| Step | Session | Commit | Result |
|---|---|---|---|
| control-plane writer (core) | `f122332c-f826-9f5b-e580-281a89b2fd09` | `1389ee7` | 10/10 tests |
| control-plane writer (ops) | `7735d72b-7458-280f-4713-cd41b33de644` | `915215d` | 8/8 tests |
| independent review #1 | `c05f5130-27d3-d517-1458-363ad09dd54f` | `162540e` | **reject**, findings F1–F5 (receipt `review-controlplane.receipt.json`) |
| remediation core / ops | `65a7c5fd-…`, `1c777ef6-…` | `35b58e8`, `1a71325` | F1–F5 fixed, 14/14 + 10/10 tests |
| independent review #2 (verifier sign-off) | `3ee236fc-ebbe-dec1-986a-76a06c2270f9` | `d5dbadf` | **accept-with-conditions**; conditions R1/R2 applied by manager at `2b01e8a` (+regression tests, 15/15 & 10/10) |
| product writer | `143e1f62-afdb-2860-34a5-231a6bfb4ded` | `1dbd166` | gate `npm run check` passed, receipt output sha256 `3c93a0ddb5c1…` |
| product independent reviewer | `b50c98ed-a2c5-7957-3750-b5d2e3621ba0` (actual Vibe session UUID, verified in run.py job state/export.json and the unified index; the earlier `01a24820-…` was the worker's CODEX_SESSION_ID, not a Vibe UUID — corrected per principal directive) | `7a2333b` | **accept**; full gate rerun (cargo 45, eval 13/13, gate 25/25, e2e 34 incl. new spec, pixel baselines), mutation probes fail as required, badge == sha256(fixtures/mail/rail-update.eml) |
| product change integrated | — | `18e3d9e`, packet `155799d` on main | real product change in the canonical branch |

## 4. Interruption + same-session resume (live)
`kill -9` of the product-review job supervisor mid-run: the service's `recover()` detected
the dead pid, re-attached via `run.py resume`, and the job continued with the SAME session id
`b50c98ed-…` across attempts 1→5 (receipts `reattach`/`resume`/`failure` in
`artifacts/organization/receipts/product-review-1-*.json`). Duplicate side effects were
prevented by Vibe's own session lock ("Session is already open") plus run.py's flock — no
two writers ever held the session. The first gate run after resume failed under load
(324 s, exit 1); manager adjudicated with a clean rerun (15/15 OK, sha256 `98bf51b8…`,
receipt `gate-rerun` on the task) and cancelled the auto-remediate job. This is the live
rejected→remediated cycle (review #1 reject F1–F5 is the second).

## 5. Successor dispatched while Astra absent
`product-passage-identity-1` (kind product, gate `npm run check`) enqueued through the
service and auto-dispatched after its dependency integrated: worktree
`/Users/oliver/.codex/worktrees/product-passage-identity-productp/VestrumApp`, job
`artifacts/organization/jobs/product-passage-identity-defad5573644`, status running at
milestone time.

## 6. Live vs simulated
- Live: every Vibe session above; service install, verify-restart (×2), adoption, enqueue/
  dispatch/gate/review routing, kill -9 + same-session resume, gate rerun.
- Simulated: `fake_vibe.py` inside the unit tests only; reviewer sandbox exercises used
  fake vibe + tmp state dirs (marked in review receipts).

## 7. Trust boundary and residual risks (details in `docs/organization/TRUST.md`)
macOS Darwin 27 arm64; the service runs unsandboxed as user `oliver` (launchd user-agent
semantics; here via the detached fallback because `launchctl bootstrap` returns EIO on this
host). Worker processes can read `~/.vibe` (API credentials) and all worktrees — isolation
is by convention + protected-path gate + independent review, NOT OS sandboxing. Synthetic
data only. Residual: (a) a malicious worker could abuse the API key — accepted risk, mitigated
by never putting private data in the dev loop; (b) gate flakiness under heavy load —
mitigated by manager-adjudicated rerun receipts; (c) host sleep: leases expire and pids are
re-checked on restart, but in detached mode nothing respawns the service by itself —
restart with `ops verify-restart` or re-run `ops install`.

## 8. Remaining limitations / strategic decisions
- launchd not active on this host (EIO) → detached supervisor is the exercised alternative;
  on a normal desktop host `ops install --mode launchd` provides KeepAlive.
- Sensitive retrieval/ownership branches (workforce/ownership, workforce/sensitive-evidence,
  workforce/correspondence, …) remain adopted-but-unpromoted; they need independent review
  packets before any promotion — deliberately NOT done in this bootstrap.
- Existing feature branches were adopted, not duplicated; no remote pushes; primary checkout
  kept coherent (local runner edits committed at `0990f37`, principal's `19f0ed0` preserved).
- Strategic: keep product cycles small and independently reviewed; the durable queue owns
  scheduling from here — the manager/service continues autonomously after this handoff.

## 9. Reproduce
```sh
python3 orchestration/org/service.py verify
python3 orchestration/tests/test_org_service.py   # 15/15
python3 orchestration/tests/test_org_ops.py        # 10/10, real store
python3 orchestration/tests/test_run.py            # 8/8
python3 orchestration/org/service.py list --json
python3 orchestration/org/service.py _ops verify-restart
python3 orchestration/org/service.py _ops milestone write …   # preconditions enforced
```
