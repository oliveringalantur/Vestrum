# Vestrum organization control plane — core service

Durable local control plane for the Large 4 engineering manager organization
(see `orchestration/organization/mandate.md`). It keeps the manager org running
independently of any chat: a single flocked foreground service owns a durable
SQLite queue, dispatches bounded Vibe jobs through the live runner
(`orchestration/run.py`), survives service restart and host sleep, and runs a
bounded recurring work cycle. It never stops at "worker done": every completed
job goes through a deterministic gate and a protected-path check before it can
reach `awaiting_review`.

Ownership split: this package (`orchestration/org/{__init__.py,store.py,
service.py,policy.json}`) is the **core**. The **ops layer**
(`orchestration/org/ops.py`, install templates, `milestone.py`,
`docs/organization/`) is owned by a parallel session and is reached through
`service.py _ops ...`; when `ops.py` is absent, `_ops` exits 2 with a clear
message and every core subcommand still works.

## Layout

| Path | Role |
|---|---|
| `orchestration/org/store.py` | Durable queue library (stdlib sqlite3 only). Exact contract used by the ops layer and tests. |
| `orchestration/org/service.py` | Daemon + CLI (`run`, `enqueue`, `list`, `status`, `pause`, `resume`, `stop`, `verify`, `_ops`). |
| `orchestration/org/policy.json` | Manager-owned policy: protected paths, default concurrency/lease/failure cap, retention. Read-only for the service. |
| `orchestration/tests/test_org_service.py` | Fake-runner + tmp-dir test suite (no real Vibe, no real queue). |
| `orchestration/org/EVIDENCE.md` | Recorded sandbox exercise with commands and sha256 of key outputs. |

Default state dir: `<git-root>/artifacts/organization/` — git-ignored via the
root `.gitignore` entry `artifacts/`. The git root is discovered with
`git rev-parse --show-toplevel` from the cwd or the state dir. Env overrides
(used by tests, harmless in production): `VESTRUM_ORG_ROOT`,
`VESTRUM_ORG_STATE_DIR`, `VESTRUM_ORG_WORKTREE_ROOT`, `VESTRUM_ORG_RUNNER`,
`VESTRUM_ORG_VIBE`.

## State-dir layout

```
<state_dir>/
  queue.db               tasks + append-only receipts tables (WAL, foreign_keys on)
  queue.db-wal / -shm    WAL sidecars
  service.lock           exclusive flock held for the whole service lifetime
  service.pid            plain '<pid>\n' written under the lock (the ONE pid-file
                         format; ops.py/detach.py read it with int()); structured
                         info lives in the heartbeat sidecar
  heartbeat              JSON sidecar rewritten every loop iteration (mtime refreshed):
                         {"ts", "pid", "started_at", "loop", "interval", "counts": {status: n}}
  pause                  presence = paused (heartbeat continues, no dispatch)
  stop                   presence = stop after the current loop iteration
  receipts/<task>-<n>.json   one append-only receipt file per record (mode 0600,
                             written tmp + fsync + os.replace)
  briefs/<task>-remediate.md generated remediation briefs (+ review-template.md if present)
  jobs/<name>-<id12>/    raw job dirs created by orchestration/run.py (local, git-ignored)
```

State dir and receipts dir are created with mode 0700; receipt files 0600.

## Store contract (store.py)

- `SCHEMA_VERSION = 1`; `connect(state_dir)` creates the dir (0700) and
  `queue.db` (WAL, foreign keys on, idempotent schema migration).
- `enqueue_task(state_dir, *, id=None, kind, name, brief_path=None,
  brief_sha256=None, worktree=None, branch=None, base_commit=None,
  depends_on=(), priority=100, config=None, created_by="service") -> dict`
  — idempotent on explicit `id` (ON CONFLICT DO NOTHING, existing row
  returned). Status is `ready` when all deps are in
  `{accepted, integrated, archived, adopted-done}`, else `blocked`.
- `get_task`, `list_tasks(status=None)`, `update_task(**fields)` (field
  whitelist, single transaction), `claim_task(task_id, owner_pid,
  lease_seconds)` (only from `ready`, or from `running`/`gate_running` with
  expired lease or dead claim pid), `release_task`, `record_receipt`
  (DB append + atomic `receipts/<task>-<n>.json`, never mutated).
- Events: `record_event`, `list_events(after_id=0, task_id=None)`,
  `max_event_id()`, `actionable_tasks()` — the append-only `events` table
  (id INTEGER PK, ts, type, task_id, detail JSON) records every status
  transition and every gate/review receipt; `actionable_tasks()` is
  `awaiting_review` / `ready` / `failed`+`session_id` / `blocked`+`session_id`,
  excluding the `kind="manager"` task. `enqueue_task`/`claim_task` enforce
  the manager singleton (at most one non-terminal `kind="manager"` task).
- Statuses: `queued, blocked, ready, running, gate_running, awaiting_review,
  accepted, rejected, integrated, failed, archived, adopted-done`
  (`adopted-done` is the terminal status of externally-owned
  `config.adopted: true` jobs). Every row carries `created_at`/`updated_at`
  UTC ISO timestamps; all mutations are transactional.

## Commands

```sh
# run the service (foreground; one instance per state dir)
python3 orchestration/org/service.py run [--state-dir D] [--concurrency N] [--poll 5] [--max-idle 30]

# enqueue (idempotent on --id)
python3 orchestration/org/service.py enqueue NAME --kind implement --brief path/to/brief.md \
    [--id ID] [--depends-on ID ...] [--branch B] [--config-json '{"gate": [["python3","..."]]}']

python3 orchestration/org/service.py list [--status ready] [--json]
python3 orchestration/org/service.py status [TASK] [--json]

# lifecycle control files
python3 orchestration/org/service.py pause    # writes <state_dir>/pause: heartbeat only, no dispatch
python3 orchestration/org/service.py resume   # removes pause and stop
python3 orchestration/org/service.py stop     # writes <state_dir>/stop: clean exit after current loop

# restart verification (JSON report)
python3 orchestration/org/service.py verify

# ops layer plugin (parallel session owns ops.py)
python3 orchestration/org/service.py _ops <args...>   # exits 2 when ops.py is absent
```

`run` never exits because the queue is empty. Idle poll interval starts at
`--poll` (default 5 s) and doubles each idle iteration up to `--max-idle`
(default 30 s) — no busy spin (heartbeat timestamps prove it, see tests).
`stop`/`pause` are plain files, so they work from any shell, even while the
service is down; `resume` removes both.

## Single instance, lifecycle, recovery

- Exclusive `flock` on `<state_dir>/service.lock` (non-blocking; a second
  `run` exits 4) plus `service.pid` and the heartbeat sidecar.
- On startup `recover()` walks every `running`/`gate_running` task: live
  supervisor pid + unexpired lease → keep polling; dead supervisor → re-attach
  by **resuming the recorded session id** (`run.py resume <job> --session <sid>`,
  never from scratch) — if no durable session id was recorded the task is marked
  `failed` with an actionable receipt; expired lease with a live supervisor →
  re-claim. A service `kill -9` therefore costs nothing: the next instance
  re-attaches the same session and no duplicate job directory is created.
- `VESTRUM_ORG_CHILD=1` makes `run` refuse to start (exit 3); the service
  exports it to every child (runner, gate commands) so a dispatched worker can
  never spawn the service recursively.

## Worktree lifecycle

On dispatch of a task without a worktree the service runs
`git -C <root> worktree add /Users/oliver/.codex/worktrees/<name>-<id8>/VestrumApp -b workforce/<name> <base_commit>`
(root overridable via `VESTRUM_ORG_WORKTREE_ROOT`) and stores worktree, branch
and base commit on the task. It never modifies or removes the primary checkout
or other worktrees, and never runs `worktree remove`; archived-artifact pruning
is the ops layer's `prune --archived --confirm` maintenance command.

If the wanted `workforce/<name>` branch already exists (e.g. its worktree dir
was removed out-of-band), `worktree add -b` would fail permanently with "a
branch named ... already exists" and burn the task's failure cap, so the
service instead reuses the branch: it checks the existing branch out into the
new worktree path WITHOUT `-b` (`worktree add <path> <branch>`), or reuses
another non-primary worktree that already has the branch checked out. If the
default worktree path already exists and is on the wanted branch, the path is
reused; if it exists on a DIFFERENT branch, a fresh suffixed path
(`<name>-<id8>-2`, `-3`, ...) is picked. Every reuse records a `worktree`
receipt with `reused: true` / `reused_branch: true` and a `reason`.

## Runner output parsing

`run.py status <job> --json` prints an INDENTED multi-line JSON document (the
last line is `}`), so every runner-stdout parse in the service
(`runner_status`, dispatch, re-attach) parses the FULL stdout with
`json.loads(proc.stdout)` — never just the last line.

## Dispatch, resume, retry

- Dispatch: `python3 orchestration/run.py start <name> <brief> --workdir <wt>
  --jobs-root <state_dir>/jobs --vibe <vibe> ...` (cwd = repo root, subprocess
  with timeout). Job dir, supervisor pid and session id are recorded on the
  task; polling is `run.py status <job> --json` (timeout 30 s).
- Budget exhaustion is handled inside run.py (same-session resume); the service
  only polls. If a job reaches `error` or `budget_exhausted_session_unknown`
  the service re-attaches with `run.py resume <job> --session <sid>` using the
  recorded session id; with no session id the task is `failed` with an
  actionable receipt.
- Non-budget failures: exponential backoff (base 60 s, ×2, cap 3600 s; base
  300 s for temporary API failures — vibe exit 3/deadline or stderr matching
  network/5xx patterns) plus a per-task consecutive-failure counter with hard
  cap (policy `failure_cap_default` = 5, task override `config.failure_cap`) →
  `failed` with receipt. Total attempts stay ≤ cap+1: no respawn storm.
- Duplicate side effects are prevented by idempotent enqueue (by id), dispatch
  only while holding the claim, and run.py's own job flock.

## Deterministic gate + review routing

When a dispatched job reaches `completed`: `gate_running` → run the task's
`config.gate` commands (list of argv lists, cwd = task worktree; default for
kinds implement/review/product: `orchestration/tests/test_org_service.py` and
`orchestration/tests/test_run.py` if present in the worktree) capturing
per-command exit code, duration and sha256 of combined stdout+stderr into a
receipt → protected-path check `git -C <wt> diff --name-only <base>...HEAD`
must not intersect `policy.json`'s `protected_paths`.

- Gate pass → `awaiting_review` (plus a fresh review task when
  `config.auto_review: true` and `briefs/review-template.md` exists).
- Gate fail → `rejected` with receipt, and a `remediate` task is auto-enqueued
  (same worktree/branch, brief generated at `briefs/<task>-remediate.md`)
  unless `config.auto_remediate: false`.

## Standing autonomous manager

The bootstrap chat manager is gone. A **standing manager** — exactly ONE Large
4 engineering-manager Vibe session — now runs autonomously, dispatched and
resumed by the service only on actionable queue events:

- **Manager task**: created by the service itself on first run
  (`run` → `ensure_manager()`), id `standing-manager`, kind `manager`, brief
  `orchestration/organization/briefs/manager-standing.md`, worktree = the
  **primary checkout** (`--workdir <git root>`), so the manager can integrate
  safely. The store enforces the singleton: `enqueue_task` rejects a second
  active `kind="manager"` task and `claim_task` refuses to claim one while
  another is live — at most one manager is ever non-terminal.
- **Events** (`store.py`): an append-only `events` table
  (`id INTEGER PK, ts, type, task_id, detail JSON`) records every status
  transition (enqueue/claim/update/release) and every gate/review receipt
  (`receipt:gate`, `receipt:review*`). `store.actionable_tasks()` computes
  actionability from the queue each loop: a task is actionable when it is
  `awaiting_review`, `ready`, or `failed`/`blocked` **with a durable session
  id** (blocked-needing-recovery). The manager task itself is never actionable.
- **Wake-up** (`service.maybe_wake_manager`, called each loop iteration, never
  on a timer): dispatch/resume the manager only when (1) events exist beyond
  the manager's `last_event_id` watermark AND (2) the queue currently has
  actionable tasks AND (3) no live manager (claim free, recorded supervisor
  pid dead, or lease expired — the host-sleep recovery path re-attaches by
  resuming the persisted session id). The watermark lives in the manager's
  durable memory `artifacts/organization/manager-memory.json`
  (`last_event_id`), with the manager task's `config.last_event_id` as
  fallback; `complete_manager` advances it after each run so a finished
  manager is not immediately re-woken (no idle spin).
- **Dispatch/resume**: `run.py resume <job> --session <sid>` when a job dir
  and session id exist (session id persisted in the task row, mirrored into
  `config.session_id` and the manager memory) — exact session identity, never
  a fresh session while one exists; otherwise `run.py start`. **Dedup**: the
  claim is held while the manager runs, so a second wake-up while running is a
  no-op (`claim_task` fails). **Backoff**: manager dispatch/resume failures
  get exponential backoff (base 60 s, ×2, cap 1800 s; policy keys
  `manager_backoff_base`/`manager_backoff_cap`) with a consecutive-failure
  cap (policy `manager_failure_cap`, default 5) → `failed` with receipt,
  attempts ≤ cap+1 — no respawn storm. Budget-exhaustion resume inside
  `run.py` is not a failure (the service only polls). A manager that failed
  with a durable session id is revived at most once per service start in
  `recover()`. **NO dispatch when nothing is actionable** — the idle loop
  keeps its existing no-spin heartbeat (interval doubling to `--max-idle`).
- **Durable manager memory**: `artifacts/organization/manager-memory.json`,
  written atomically (tmp + fsync + rename, 0600) by the MANAGER process after
  every decision: `{session_id, last_event_id, decisions: [{ts, type,
  task_id, detail, commit}], plans, escalations, updated_at}`. The manager
  brief (`orchestration/organization/briefs/manager-standing.md`) instructs
  the manager role to read the queue + this memory first, decide, act, write
  memory + receipts, and EXIT (finish) when no actionable items remain so the
  service can re-wake it later — never spin.
- **Integration gate** (enforced by the service AFTER the manager completes,
  `service.integrate_reviewed()` + `manager.check_integration()`): for every
  `awaiting_review` task whose branch tip is the second parent of the current
  HEAD of the primary checkout (a `--no-ff` merge), the merge commit must
  (a) not touch protected paths from `policy.json`
  (`git diff --name-only HEAD^ HEAD`), (b) have a reviewer receipt with
  `verdict: "accept"` whose `reviewed` commit equals the merged branch tip
  EXACTLY **and whose `reviewer_session_id` is independent** — it must not be
  one of the session ids recorded on the standing manager task or on the
  candidate task (task row `session_id` plus the `config.session_id` mirror;
  mirrors `ops.py milestone write` precondition iii). A self-approved accept
  receipt (reviewer session == manager/candidate session) is rejected with
  reason `reviewer session is the manager/candidate session (self-approval)`,
  and (c) have a passed gate receipt on the candidate task. All pass
  → `integrated` + receipt. Any failure → NOT integrated; the task stays
  gated, an `integration_rejected` receipt with the gate reasons is recorded,
  and a deterministic-id remediate task
  (`<task-id>-integrate-remediate`) is enqueued. The service never
  resets/checkouts/cleans the primary checkout; the manager may only
  `git merge --no-ff` reviewed branches into main and commit docs/receipts.
- **Escalation**: security-critical, irreversible or sensitive
  retrieval/ownership-policy decisions are never acted on — the manager
  records them in `memory.escalations` plus a review packet under
  `docs/organization/`, and the service leaves the related task gated
  (`integration_escalated` receipt) while safe unrelated work continues.

`orchestration/org/policy.json` is read read-only by the service; only the
manager edits it. The gate fails any candidate diff touching a protected path
(now including `artifacts/organization/standing-manager-milestone.json` and
`artifacts/organization/manager-memory.json`).

`ops.py milestone write` gained `--out PATH` (default
`<root>/artifacts/organization/bootstrap-milestone.json`; the standing-manager
milestone is `<root>/artifacts/organization/standing-manager-milestone.json`):
the path must resolve to a `*-milestone.json` file directly under
`<root>/artifacts/organization/` (no symlink/`--root`/`--out` escape), with the
same preconditions as before, written atomically with mode 0600.

## verify

`service.py verify` prints a JSON report: schema version, lock state + pid
liveness, heartbeat freshness (age, loop, interval, counts), receipts dir
mode (0700), protected paths clean vs git in the primary repo (or
manager-acknowledged via `protected_acknowledged` in policy.json), queue
counts. Exit 0 only when everything is healthy. Used as the restart
verification command.

## Retention

- Terminal receipts are always kept (`keep_terminal_receipts: true`); receipt
  rows and files are append-only and never mutated or deleted by the service.
- Raw job dirs under `<state_dir>/jobs` are local, git-ignored development
  artifacts; the ops layer prunes non-terminal artifacts older than
  `retention.prune_nonterminal_older_days` (7) via `prune --archived --confirm`
  after archiving.
- The state dir itself (`artifacts/organization/`) is git-ignored; only code,
  policy, tests, README and EVIDENCE are committed.

## Tests

```sh
python3 orchestration/tests/test_org_service.py   # 15/15 (core service + store)
python3 orchestration/tests/test_org_ops.py        # 10/10 (ops layer, real store)
python3 orchestration/tests/test_org_manager.py    # 10/10 (standing manager)
```

All synthetic: tmp state dirs, a sandbox git repo, a fake runner emulating the
live `run.py` contract (FAKE_CALLS jsonl, FAKE_SCENARIO outcomes) and gate
scripts; `VIBE_HOME` is redirected so the real `~/.vibe` is never touched.
`test_org_manager.py` covers the standing manager end to end: (a) an
implement task completing → gate → `awaiting_review` emits actionable events →
the manager is dispatched exactly once; (b) no second dispatch while the
manager runs (claim held); (c) after the manager finishes, the next
actionable event resumes it with `--resume <same session id>`; (d) an
empty/no-actionable queue never dispatches the manager and the heartbeat gaps
grow (no spin); (e) repeated manager spawn failures → backoff → `failed` at
the cap with attempts ≤ cap+1; (f) integration gate wrong-sha vs exact-tip;
(g) merge touching a protected path is blocked; (h) escalation in manager
memory keeps the task gated; (i) `milestone write --out` preconditions and the
standing-manager milestone happy path; (j) reviewer independence in the
integration gate (RC-1 / probe B5): a self-approved accept receipt
(`reviewer_session_id` == the manager's or candidate's session id,
`reviewed` == exact tip) is rejected with `integration_rejected` + remediate
enqueued, while an independent reviewer session with exact tip + passed gate
integrates.

## Trust boundary

See `docs/organization/TRUST.md` (written by the ops session) for the host/OS
trust boundary, residual risks and the service-install story. In short: the
service runs as the local user, trusts the local git repo and the local runner;
it grants no remote access, and the manager adjudicates every
accept/reject/integrate decision.
