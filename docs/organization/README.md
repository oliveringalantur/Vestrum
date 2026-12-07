# Vestrum organization control plane — operator manual

Scope: the local ops layer that supervises `orchestration/org/service.py`,
adopts the live `run.py` jobs into the durable queue, and writes the bootstrap
milestone receipt. The queue/store itself lives in `orchestration/org/store.py`
+ `service.py` (branch `workforce/org-core`); this document covers only the
ops layer on branch `workforce/org-ops` (`orchestration/org/ops.py`,
`orchestration/org/detach.py`, the launchd plist).

Everything below runs as the local user with synthetic data only. Never point
the service at private mail, credentials, personal archives, the knowledge
vault or raw agent journals (see `TRUST.md`).

## Paths

| Path | Meaning |
|---|---|
| `<git-root>/orchestration/org/service.py` | the supervised service (subcommands run/enqueue/list/status/pause/resume/stop/verify + hidden `_ops`) |
| `<git-root>/orchestration/org/ops.py` | ops layer, dispatched as `service.py _ops <cmd>` or run directly |
| `<git-root>/orchestration/org/detach.py` | detached supervisor fallback |
| `<git-root>/orchestration/org/ai.vestrum.org.service.plist` | launchd agent template (`__PYTHON__`, `__ROOT__`, `__STATE_DIR__`) |
| `<git-root>/artifacts/organization/` | default state dir: queue db, events log, `service.pid`, `service-mode`, `heartbeat`, `logs/`, receipts |
| `~/Library/LaunchAgents/ai.vestrum.org.service.plist` | rendered launchd agent (only after a real, non-dry-run install) |
| `<git-root>/artifacts/organization/manager-memory.json` | durable standing-manager memory (0600, atomic; written by the manager process) |
| `<git-root>/artifacts/organization/bootstrap-milestone.json` | machine-readable bootstrap milestone receipt (0600) |
| `<git-root>/artifacts/organization/standing-manager-milestone.json` | standing-manager milestone receipt (0600, `milestone write --out`) |
| `orchestration/org/policy.json` | service policy (owned by the core branch; read-only here) |

`<git-root>` is resolved per worktree with `git rev-parse --show-toplevel`.

## Install (launchd preferred)

```sh
# render + bootstrap the user agent (this is the REAL install; the manager
# performs it after review — do not run casually):
python3 orchestration/org/service.py _ops install

# safe preview: renders and validates the plist into a test dir, never touches
# ~/Library/LaunchAgents or launchctl:
python3 orchestration/org/ops.py install --dry-run --plist-dir /tmp/plists --state-dir /tmp/org-state
```

`ops install` renders the plist template to
`~/Library/LaunchAgents/ai.vestrum.org.service.plist` (or `--plist-dir`),
then `launchctl bootstrap gui/$(id -u) <plist>`. The agent has
`RunAtLoad=true`, `KeepAlive=true`, `ThrottleInterval=10` (respawn-storm
guard at the OS level), logs under `<state_dir>/logs/`, and environment
`VESTRUM_ORG=1` plus the invoking shell's `PATH`. `VESTRUM_ORG_CHILD` is NOT
set in the plist — only `service.py` sets it for its own children, so the
guard cannot be inherited by grandchildren by accident.

On non-macOS, or when `launchctl bootstrap` fails, `ops install` falls back
automatically to the detached supervisor (below) and records the mode in
`<state_dir>/service-mode`. `--mode detached` forces the fallback.

## Verified restart (the mandate's restart command)

```sh
python3 orchestration/org/service.py _ops verify-restart
# or directly:
python3 orchestration/org/ops.py verify-restart --state-dir <state_dir>
```

Reads the current pid from `<state_dir>/service.pid`, then runs
`launchctl kickstart -k gui/$(id -u)/ai.vestrum.org.service` (launchd mode) or
kills the detached pid and restarts via `detach.py` (detached mode). It then
asserts, within 60 s: new pid ≠ old pid, new pid alive, `<state_dir>/heartbeat`
mtime refreshed, and `service.py verify --state-dir <state_dir>` reports ok.
It prints a JSON receipt `{old_pid, new_pid, restart_command, verified_at,
checks}` and exits non-zero if any check fails.

## Uninstall

```sh
python3 orchestration/org/ops.py uninstall            # bootout + remove plist (+ stop detached pid)
python3 orchestration/org/ops.py uninstall --dry-run  # plan only
```

## Pause / stop / resume

These are service subcommands, not ops subcommands — the ops layer only
dispatches to them:

```sh
python3 orchestration/org/service.py pause --state-dir <state_dir>    # stop dispatching new work
python3 orchestration/org/service.py stop --state-dir <state_dir>     # stop the loop (see service.py)
python3 orchestration/org/service.py resume --state-dir <state_dir>   # resume dispatch
python3 orchestration/org/service.py status --state-dir <state_dir> --json
```

After `service.py stop` in launchd mode the OS may respawn the agent
(KeepAlive); to stop the service for good, `ops uninstall` first.

## Adopt existing jobs and worktrees into the durable queue

```sh
python3 orchestration/org/ops.py adopt --dry-run                       # preview against this worktree's root
python3 orchestration/org/ops.py adopt --root /Users/oliver/Projects/VestrumApp   # real adoption (writes to the queue)
```

Scans `<root>/artifacts/orchestration/*/state.json` (override with
`--jobs-glob`), reads task/status/session_id/workdir/base plus
`git -C <workdir> rev-parse --abbrev-ref HEAD`, and enqueues one poll-only
task per job with id `adopted-<jobdir-name>` and
`config {adopted: true, job_dir, session_id, supervisor_pid, worktree, branch}`.
It then scans `git worktree list --porcelain` and registers any
`workforce/*` branch not already present as `adopted-wt-<name>`.

Status mapping from the live job: `running`→`running` (claim released — the
live supervisor still owns the process), `completed`→`awaiting_review`,
`error`/`cancelled`→`failed` (receipt note), `budget_exhausted_session_unknown`
→`blocked` (receipt), legacy `finished`→`awaiting_review`,
`interrupted`→`failed`, anything else→`awaiting_review` with a receipt note.

Adoption is idempotent: explicit task ids mean running `adopt` twice yields the
same ids and no duplicates (second run reports everything under `skipped`).
`adopted: true` tasks are poll-only — the service never re-dispatches them.
Prints `{"adopted": [...], "skipped": [...]}`.

## Standing autonomous manager

The bootstrap chat manager is gone. From this branch on, a **standing
manager** — exactly ONE Large 4 engineering-manager Vibe session — runs the
organization autonomously, dispatched/resumed by the service **only on
actionable queue events** (never on a timer, never spinning when idle):

- **Manager task**: `standing-manager` (kind `manager`), created by the
  service itself on first run, brief
  `orchestration/organization/briefs/manager-standing.md`, dispatched with
  `--workdir <primary checkout>` so it can integrate safely. The store
  enforces the singleton (at most one non-terminal `kind="manager"` task, in
  both `enqueue_task` and `claim_task`).
- **Events + actionable detection**: the append-only `events` table in
  `queue.db` records every status transition and every gate/review receipt.
  Each service loop the queue is classified: actionable =
  `awaiting_review`, `ready`, or `failed`/`blocked` with a durable session
  id (recovery). The manager task itself is never actionable.
- **Wake-up semantics**: after each loop iteration, if events exist beyond
  the manager's `last_event_id` watermark AND the queue has actionable tasks
  AND no live manager (claim free / supervisor pid dead / lease expired), the
  service dispatches or resumes the manager via `run.py start|resume` with the
  **persisted session id** (task row + `config.session_id` + manager memory) —
  exact session identity, never a fresh session while one exists. The claim
  is held while the manager runs, so a second wake-up while running is a
  no-op (dedup). Dispatch/resume failures get exponential backoff (base 60 s,
  ×2, cap 1800 s) with a consecutive-failure cap (default 5) → `failed` with
  receipt; budget-exhaustion resume inside `run.py` is not a failure. With
  nothing actionable there is **no dispatch** — the idle loop keeps its
  no-spin heartbeat.
- **Durable manager memory**: `artifacts/organization/manager-memory.json`
  (atomic tmp+fsync+rename, 0600), written by the manager process after every
  decision: `{session_id, last_event_id, decisions, plans, escalations,
  updated_at}`. The service reads `last_event_id` from it (task config
  fallback) to decide whether events are new. Both
  `artifacts/organization/manager-memory.json` and
  `artifacts/organization/standing-manager-milestone.json` are protected
  paths in `orchestration/org/policy.json`.
- **Integration gate** (service-enforced AFTER the manager completes): a
  `--no-ff` merge into main is only marked `integrated` when the merge commit
  (a) touches no protected path (`git diff --name-only HEAD^ HEAD`), (b) has
  a reviewer receipt with `verdict: "accept"` whose `reviewed` sha equals the
  merged branch tip EXACTLY, and (c) the candidate task has a passed gate
  receipt. Otherwise the task stays gated and a remediate task is enqueued.
  The service never resets/checkouts/cleans the primary checkout.
- **Escalation**: security-critical, irreversible or sensitive
  retrieval/ownership-policy decisions are never acted on by the manager or
  the service — they are recorded in `memory.escalations` and a review packet
  under `docs/organization/`, the related task stays gated, and safe
  unrelated work continues.
- **Pause / stop / resume** of the whole loop (including manager wake-ups) is
  unchanged: `service.py pause|stop|resume --state-dir <state_dir>` — pause
  writes `<state_dir>/pause` (heartbeat continues, no dispatch and no manager
  wake-up), stop writes `<state_dir>/stop`, resume removes both.
- **Verify dispatch across a service restart**:
  `python3 orchestration/org/service.py _ops verify-restart` kills and
  restarts the supervised service (launchd `kickstart -k`, or the detached
  pid) and asserts new pid + liveness + fresh heartbeat + `service.py verify`
  ok. After the restart `recover()` re-attaches running jobs — including the
  standing manager — by resuming the recorded session id, and
  `service.py status standing-manager --json` shows the same `session_id`
  and job dir as before the restart (a manager that hit its failure cap with
  a durable session id is revived once per service start).

## Milestone receipt

```sh
python3 orchestration/org/ops.py milestone write \
  --status accepted --branch workforce/org-ops --commit <sha> \
  --packet artifacts/organization/packet.md \
  --verify-cmd "python3 orchestration/tests/test_org_ops.py" \
  --service-identity <pid from <state_dir>/service.pid> \
  --successor <task-id> --reviewer <review receipt> \
  [--candidate <candidate task-id>] [--candidate-session <sid>] \
  [--limitations "..."] [--decisions "..."] \
  [--out <root>/artifacts/organization/standing-manager-milestone.json]
```

`--out` selects the milestone file and must resolve to a `*-milestone.json`
file directly under `<root>/artifacts/organization/` — the default is
`bootstrap-milestone.json`; the standing-manager milestone is
`standing-manager-milestone.json`. Any other location (including symlink or
`--root` escapes) fails a precondition before anything is written.

Preconditions are enforced BEFORE anything is written (any failure exits
non-zero, writes nothing, and prints the missing precondition):

1. `--reviewer` file exists, is valid JSON, `verdict == "accept"`, has a
   `reviewer_session_id`, and is **authenticated**: either it is a committed
   `review-*.receipt.json` under `<root>/orchestration/organization/`
   (manager-controlled protected location), or its sha256 is recorded as a
   receipt on a `kind=review` task in the queue. A dispatched worker cannot
   record receipts on review tasks through the normal workflow (receipts are
   written by the service/manager only), so a forged receipt fails this check;
2. `reviewer_session_id` differs from every session id recorded on the
   candidate task (`--candidate` / `--candidate-session`) and the successor
   task — self-approval is rejected;
3. `--root` is pinned to the primary checkout (`git rev-parse --show-toplevel`
   of the state dir) and the milestone path (default or `--out`) must resolve
   to a `*-milestone.json` file directly under
   `<root>/artifacts/organization/` (no symlink or `--root`/`--out` escape);
4. `--successor` exists in the queue (`store.get_task`) with status in
   `{ready, running, gate_running, awaiting_review}`;
5. `--service-identity` matches the live pid in `<state_dir>/service.pid`
   (the pid file is read in both plain `<pid>` and JSON `{"pid": ...}`
   formats, so the ops and core branches interoperate in either merge order).

On success it atomically writes the milestone file (default
`<root>/artifacts/organization/bootstrap-milestone.json`, or the `--out`
path such as `standing-manager-milestone.json`; tmp + fsync +
`os.replace`, mode 0600) with `{status, branch, commit, packet,
verification_command, service_identity, successor_task_id, reviewer_receipt,
reviewer_receipt_sha256, reviewer_session_id, candidate_task_id?,
limitations, strategic_decisions, written_at, schema_version: 1}` and records
a `milestone` receipt on the successor task.

## Detached supervisor fallback

```sh
python3 orchestration/org/detach.py start --state-dir <state_dir>   # default cmd: service.py run
python3 orchestration/org/detach.py stop  --state-dir <state_dir>
python3 orchestration/org/detach.py status --state-dir <state_dir>
```

Starts the service via `setsid` + `nohup` (when the `setsid` binary is absent,
as on stock macOS, the equivalent `setsid(2)` is applied with
`Popen(start_new_session=True)`), stdin from /dev/null, stdout/stderr to
`<state_dir>/logs/service.out.log`, pid into `<state_dir>/service.pid`,
environment `VESTRUM_ORG=1`. `stop` SIGTERMs (then SIGKILLs) the recorded pid.
Equivalent to the launchd agent minus OS-level KeepAlive — in detached mode
nothing respawns the service on its own, so use `ops verify-restart`.

## Queue schema summary (store contract, schema v1)

Statuses: `queued, blocked, ready, running, gate_running, awaiting_review,
accepted, rejected, integrated, failed, archived, adopted-done`
(`adopted-done` is the terminal status of externally-owned
`config.adopted: true` jobs once their polled job completes).
`enqueue_task` is
idempotent by explicit id and computes `ready` (deps terminal-good) vs
`blocked`. `config.adopted: true` marks externally-owned poll-only jobs.
Receipts (`record_receipt`) are append-only. See `store.py` for the
authoritative definition.

## Retention

- State dir `<git-root>/artifacts/organization/` is git-ignored (like
  `artifacts/orchestration/`): queue db, receipts, logs, pid, heartbeat.
- The milestone receipt is a single authoritative file at
  `artifacts/organization/bootstrap-milestone.json` (0600, atomic replace).
- Reviewer receipts referenced by the milestone live either as committed
  `orchestration/organization/review-*.receipt.json` files (manager-controlled)
  or anywhere on disk with their sha256 recorded as a receipt on the
  corresponding `kind=review` queue task; they are append-only evidence,
  never rewritten.
- Raw job logs/exports under `artifacts/orchestration/*/` stay local and
  ignored; do not copy them into the repo or the vault.
- `ops uninstall` removes the plist and mode marker; it does not delete the
  state dir (queue history is evidence — prune it only by explicit operator
  decision).

## Tests

```sh
python3 orchestration/tests/test_org_ops.py        # ops layer (real store)
python3 orchestration/tests/test_org_service.py    # core service + store
python3 orchestration/tests/test_org_manager.py    # standing manager (events,
                                                   # wake-up/dedup/backoff, integration
                                                   # gate, escalation, milestone --out)
```

Uses temporary dirs only; never installs into `~/Library/LaunchAgents` and
never starts the real service. Store-dependent cases use the real
`orchestration/org/store.py` when importable; when the core branch has not
landed yet they run against an in-test contract stub and say so in the output.
`test_org_manager.py` uses a sandbox git repo plus a fake runner emulating
`run.py` (FAKE_CALLS jsonl, FAKE_SCENARIO / FAKE_MANAGER_SCENARIO /
FAKE_FAIL_MANAGER) — no real Vibe CLI, no network.
