#!/usr/bin/env python3
"""Vestrum organization control plane — service daemon and CLI.

Keeps the manager organization running independently of any chat: a single
flocked foreground loop that owns the durable queue (orchestration/org/store.py),
dispatches bounded Vibe jobs through the live runner (orchestration/run.py),
re-attaches to the SAME session after restarts (never from scratch), runs a
deterministic gate + protected-path check, and never stops at "worker done".

Subcommands:
  run [--state-dir D] [--concurrency N] [--poll 5] [--max-idle 30]  foreground loop
  enqueue NAME --kind {implement,review,remediate,product,adopted} --brief PATH
          [--id ID] [--depends-on ID ...] [--branch B] [--base-commit C] [--config-json '{}']
  list [--status S] [--json]
  status [TASK] [--json]
  pause | resume | stop
  verify
  _ops ...            plugin dispatch to orchestration/org/ops.py (parallel session)

Default state dir: <git-root>/artifacts/organization/ (git-ignored via artifacts/).
The repo root is discovered from --state-dir's git root or cwd via
`git rev-parse --show-toplevel` (env overrides: VESTRUM_ORG_ROOT,
VESTRUM_ORG_STATE_DIR, VESTRUM_ORG_WORKTREE_ROOT, VESTRUM_ORG_RUNNER,
VESTRUM_ORG_VIBE — the last two exist so tests can substitute a fake runner
and fake vibe CLI; production defaults to orchestration/run.py + "vibe").

Self-recursion guard: `run` refuses to start when VESTRUM_ORG_CHILD=1 and
every child process (runner, gate commands) is exported with it set.
"""
import argparse
import datetime as dt
import fcntl
import hashlib
import importlib.util
import json
import os
import re
import shlex
import signal
import subprocess
import sys
import time
from pathlib import Path

_HERE = Path(__file__).resolve().parent
_REPO = _HERE.parents[1]
if str(_REPO) not in sys.path:
    sys.path.insert(0, str(_REPO))

from orchestration.org import store  # noqa: E402

try:
    from orchestration.org import manager as org_manager  # noqa: E402
except ImportError:  # script mode fallback
    sys.path.insert(0, str(_HERE))
    import manager as org_manager  # noqa: E402

DEFAULT_POLL = 5.0
DEFAULT_MAX_IDLE = 30.0
DEFAULT_WORKTREE_ROOT = "/Users/oliver/.codex/worktrees"
CHILD_ENV_VAR = "VESTRUM_ORG_CHILD"
TEMPORARY_API_RE = re.compile(
    r"(?i)\b(network|timeout|timed out|connection|refused|reset by peer|5\d{2}|"
    r"server error|temporarily|unavailable|eai_again|dns|deadline)\b"
)
KINDS = ("implement", "review", "remediate", "product", "adopted", "manager")
DEFAULT_POLICY = {
    "version": 1,
    "protected_paths": ["orchestration/org/policy.json"],
    "max_concurrency_default": 3,
    "lease_seconds_default": 3600,
    "failure_cap_default": 5,
    "retention": {"keep_terminal_receipts": True, "prune_nonterminal_older_days": 7},
}


def utcnow():
    return dt.datetime.now(dt.timezone.utc).isoformat()


def parse_ts(value):
    return store.parse_ts(value)


def now():
    return dt.datetime.now(dt.timezone.utc)


def git(args, cwd):
    try:
        out = subprocess.run(
            ["git", *args], cwd=str(cwd), capture_output=True, text=True, timeout=60
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    if out.returncode != 0:
        return None
    return out.stdout


def git_root_from(path):
    out = git(["rev-parse", "--show-toplevel"], path)
    return Path(out.strip()) if out else None


def resolve_state_dir(args):
    if getattr(args, "state_dir", None):
        return Path(args.state_dir).resolve()
    env = os.environ.get("VESTRUM_ORG_STATE_DIR")
    if env:
        return Path(env).resolve()
    root = git_root_from(Path.cwd())
    if root is None:
        print("service.py: error: no --state-dir and not inside a git repository", file=sys.stderr)
        raise SystemExit(2)
    return root / "artifacts" / "organization"


def resolve_root(state_dir):
    env = os.environ.get("VESTRUM_ORG_ROOT")
    if env:
        return Path(env).resolve()
    root = git_root_from(Path.cwd()) or git_root_from(Path(state_dir))
    return root


def load_policy(root):
    candidates = []
    if root is not None:
        candidates.append(Path(root) / "orchestration" / "org" / "policy.json")
    candidates.append(_HERE / "policy.json")
    for cand in candidates:
        try:
            if cand.is_file():
                data = json.loads(cand.read_text())
                if isinstance(data, dict):
                    merged = dict(DEFAULT_POLICY)
                    merged.update(data)
                    return merged
        except (OSError, ValueError):
            continue
    return dict(DEFAULT_POLICY)


def runner_command(root):
    env = os.environ.get("VESTRUM_ORG_RUNNER")
    if env:
        return shlex.split(env)
    return [sys.executable, str(Path(root) / "orchestration" / "run.py")]


def vibe_command():
    return os.environ.get("VESTRUM_ORG_VIBE", "vibe")


def child_env():
    env = dict(os.environ)
    env[CHILD_ENV_VAR] = "1"
    return env


def gate_env():
    """Env for service-owned deterministic gate commands.

    The self-recursion guard (VESTRUM_ORG_CHILD=1) must NOT be set here: gate
    suites like test_org_service.py legitimately spawn `service.py run` in tmp
    sandboxes to verify the loop. The guard stays on worker/runner dispatches
    (child_env) so a Vibe worker can never spawn the service. Without this,
    every org-suite gate run from the service failed after a ~300 s internal
    timeout (rc=3 from the guard) and rejected the task (observed twice).
    """
    env = dict(os.environ)
    env.pop(CHILD_ENV_VAR, None)
    return env


def slugify(name):
    slug = re.sub(r"[^a-z0-9]+", "-", str(name).lower()).strip("-")
    return slug or "task"


def atomic_write_json(path, obj, mode=0o600):
    path = Path(path)
    tmp = path.with_name(f"{path.name}.{os.getpid()}.tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, mode)
    with os.fdopen(fd, "w") as f:
        json.dump(obj, f, indent=2)
        f.write("\n")
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)


def write_pid_file(path, pid):
    """Write <state_dir>/service.pid as plain '<pid>\\n'.

    This is the ONE pid-file format: the ops layer (ops.py) and detach.py read
    it with int(), so the service must not write a JSON object here (review
    finding F2). Structured info (started_at) lives in the heartbeat sidecar.
    """
    path = Path(path)
    tmp = path.with_name(f"{path.name}.{os.getpid()}.tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(f"{int(pid)}\n")
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)


def read_pid_file(path):
    """Read a plain '<pid>\\n' service.pid -> int pid (or None).

    Tolerates the legacy JSON object written by older builds so a stale pid
    file from before the format fix is still diagnosable instead of crashing
    readers.
    """
    try:
        text = Path(path).read_text().strip()
    except OSError:
        return None
    if not text:
        return None
    try:
        return int(text)
    except ValueError:
        pass
    try:
        data = json.loads(text)
    except ValueError:
        return None
    if isinstance(data, dict) and data.get("pid") is not None:
        try:
            return int(data["pid"])
        except (TypeError, ValueError):
            return None
    return None


class DispatchError(Exception):
    pass


class Service:
    def __init__(self, state_dir, root, *, concurrency=None, poll=DEFAULT_POLL, max_idle=DEFAULT_MAX_IDLE):
        self.sd = Path(state_dir).resolve()
        self.root = Path(root).resolve() if root else None
        self.policy = load_policy(self.root)
        self.concurrency = int(concurrency if concurrency is not None else self.policy.get("max_concurrency_default", 3))
        self.poll = float(poll)
        self.max_idle = float(max_idle)
        self.lease_seconds = int(self.policy.get("lease_seconds_default", 3600))
        self.failure_cap_default = int(self.policy.get("failure_cap_default", 5))
        self.lock_fd = None
        self.started_at = None
        self.stop_flag = False
        self.runner = runner_command(self.root) if self.root else runner_command(_REPO)

    # ---- lifecycle -------------------------------------------------------

    def acquire_lock(self):
        self.sd.mkdir(parents=True, exist_ok=True)
        try:
            os.chmod(self.sd, 0o700)
        except OSError:
            pass
        fd = os.open(self.sd / "service.lock", os.O_RDWR | os.O_CREAT, 0o600)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            os.close(fd)
            return False
        self.lock_fd = fd
        self.started_at = utcnow()
        write_pid_file(self.sd / "service.pid", os.getpid())
        return True

    def release_lock(self):
        pid_file = self.sd / "service.pid"
        try:
            if pid_file.exists() and read_pid_file(pid_file) == os.getpid():
                pid_file.unlink()
        except OSError:
            pass
        if self.lock_fd is not None:
            try:
                fcntl.flock(self.lock_fd, fcntl.LOCK_UN)
            finally:
                os.close(self.lock_fd)
                self.lock_fd = None

    def heartbeat(self, loop, interval, counts):
        payload = {
            "ts": utcnow(),
            "pid": os.getpid(),
            "started_at": self.started_at,
            "loop": loop,
            "interval": interval,
            "counts": counts,
        }
        atomic_write_json(self.sd / "heartbeat", payload)
        try:
            os.utime(self.sd / "heartbeat")
        except OSError:
            pass

    # ---- helpers ---------------------------------------------------------

    def task_config(self, task):
        cfg = task.get("config") or {}
        return cfg if isinstance(cfg, dict) else {}

    def child_run(self, argv, cwd, timeout, env=None, **kw):
        return subprocess.run(
            argv, cwd=str(cwd), env=env if env is not None else child_env(),
            capture_output=True, text=True, timeout=timeout, **kw
        )

    def runner_status(self, job_dir, timeout=30):
        proc = self.child_run(self.runner + ["status", str(job_dir), "--json"], cwd=self.root or Path.cwd(), timeout=timeout)
        if proc.returncode != 0:
            raise DispatchError(f"runner status failed (rc={proc.returncode}): {proc.stderr.strip()[:500]}")
        # The live run.py prints `status --json` as an INDENTED multi-line
        # document whose last line is '}': parse the FULL stdout, never just
        # the last line (review finding F1).
        return json.loads(proc.stdout)

    def read_job_error(self, task):
        parts = []
        job = task.get("job_dir")
        if job:
            for log in sorted(Path(job).glob("stderr-attempt-*.log")):
                try:
                    parts.append(log.read_text(errors="replace")[-2000:])
                except OSError:
                    pass
        outcome = task.get("last_error") or ""
        if outcome:
            parts.append(outcome)
        return "\n".join(parts)[-4000:]

    # ---- recovery --------------------------------------------------------

    def recover(self):
        """Startup recovery for running/gate_running tasks.

        Live supervisor + unexpired lease -> keep polling. Dead supervisor
        -> re-attach (redispatch resumes the SAME session id, never from
        scratch) or mark failed with an actionable receipt when the durable
        session id is lost. Lease expired with a live supervisor -> re-claim.
        """
        me = os.getpid()
        for status in ("running", "gate_running"):
            for task in store.list_tasks(self.sd, status=status):
                sup = task.get("supervisor_pid")
                sup_alive = store.pid_alive(sup)
                lease = parse_ts(task.get("lease_expires_at"))
                expired = lease is None or lease <= now()
                job = task.get("job_dir")
                job_ok = bool(job) and Path(job).is_dir()
                if sup_alive and not expired and job_ok:
                    continue
                if not job_ok:
                    store.update_task(self.sd, task["id"], status="ready", claimed_by=None,
                                      lease_expires_at=None, next_attempt_at=None)
                    store.record_receipt(self.sd, task["id"], {
                        "type": "recovered", "reason": "no durable job dir recorded; redispatch",
                        "supervisor_pid": sup, "at": utcnow(),
                    })
                    continue
                if not sup_alive:
                    if task.get("session_id"):
                        store.update_task(self.sd, task["id"], status="ready", claimed_by=None,
                                          lease_expires_at=None, next_attempt_at=None)
                        store.record_receipt(self.sd, task["id"], {
                            "type": "recovered",
                            "reason": "supervisor pid dead after restart; re-attach by resuming the recorded session id (never from scratch)",
                            "supervisor_pid": sup, "session_id": task["session_id"],
                            "job_dir": job, "at": utcnow(),
                        })
                    else:
                        store.update_task(self.sd, task["id"], status="failed",
                                          claimed_by=None, lease_expires_at=None,
                                          last_error="durable session id lost and supervisor not live")
                        store.record_receipt(self.sd, task["id"], {
                            "type": "failed",
                            "reason": "durable session id lost and supervisor pid not live after restart; "
                                      f"locate the session id in {job}/events-attempt-*.jsonl or "
                                      f"export-attempt-*/export.json, then `run.py resume {job} --session <UUID>`",
                            "job_dir": job, "at": utcnow(),
                        })
                else:
                    # supervisor alive but our lease went stale: re-claim and keep polling
                    if store.claim_task(self.sd, task["id"], me, self.lease_seconds):
                        store.record_receipt(self.sd, task["id"], {
                            "type": "recovered", "reason": "lease expired with live supervisor; re-claimed",
                            "supervisor_pid": sup, "at": utcnow(),
                        })
        # Standing manager: a manager task that hit its failure cap is revived
        # at most once per service start (bounded: never a respawn storm) when
        # a durable session id exists, so host sleep / restart recovery can
        # re-attach = resume the persisted session id.
        try:
            mt = store.get_task(self.sd, org_manager.MANAGER_TASK_ID)
        except KeyError:
            mt = None
        if mt is not None and mt.get("kind") == org_manager.MANAGER_KIND \
                and mt.get("status") == "failed" and mt.get("session_id"):
            store.update_task(self.sd, mt["id"], status="ready", claimed_by=None,
                              lease_expires_at=None, next_attempt_at=None,
                              consecutive_failures=0, last_error=None)
            store.record_receipt(self.sd, mt["id"], {
                "type": "recovered",
                "reason": "standing manager failed earlier with a durable session id; revived once at "
                          "service start (re-attach = resume the persisted session id)",
                "session_id": mt["session_id"], "at": utcnow(),
            })

    # ---- worktree lifecycle ----------------------------------------------

    def _worktree_branches(self):
        """Map realpath(worktree path) -> checked-out branch for root's worktrees."""
        # R2 (review #2 condition): prune stale worktree metadata first (directories
        # removed out-of-band leave dead entries that both break reuse and make
        # `worktree add <path> <branch>` fail with "branch already checked out").
        git(["worktree", "prune"], self.root)
        listing = git(["worktree", "list", "--porcelain"], self.root) or ""
        out = {}
        cur = None
        for line in listing.splitlines():
            if line.startswith("worktree "):
                cur = os.path.realpath(line[len("worktree "):].strip())
                if not os.path.isdir(cur):
                    # R2 (review #2 condition): directory removed out-of-band without
                    # `git worktree prune` leaves stale metadata; never reuse dead paths.
                    cur = None
            elif line.startswith("branch ") and cur:
                out[cur] = line[len("branch "):].strip().replace("refs/heads/", "")
                cur = None
        return out

    def ensure_worktree(self, task):
        if task.get("worktree"):
            wt = Path(task["worktree"])
            if wt.is_dir():
                return task["worktree"]
            raise DispatchError(f"recorded worktree missing: {wt}")
        if self.root is None:
            raise DispatchError("no git root resolved; cannot create a worktree")
        name = slugify(task["name"])
        id8 = re.sub(r"[^A-Za-z0-9]", "", str(task["id"]))[:8] or "task"
        wt_root = Path(os.environ.get("VESTRUM_ORG_WORKTREE_ROOT", DEFAULT_WORKTREE_ROOT))
        path = wt_root / f"{name}-{id8}" / "VestrumApp"
        base = task.get("base_commit") or (git(["rev-parse", "HEAD"], self.root) or "").strip()
        if not base:
            raise DispatchError("cannot resolve base commit for worktree add")
        branch = task.get("branch") or f"workforce/{name}"
        wt_branches = self._worktree_branches()
        root_key = os.path.realpath(str(self.root))

        def reuse(wt_path, reason):
            store.update_task(self.sd, task["id"], worktree=str(wt_path), branch=branch, base_commit=base)
            store.record_receipt(self.sd, task["id"], {
                "type": "worktree", "worktree": str(wt_path), "branch": branch,
                "base_commit": base, "reused": True, "reason": reason, "at": utcnow(),
            })
            return str(wt_path)

        path_key = os.path.realpath(str(path))
        if path.exists():
            if path_key not in wt_branches:
                raise DispatchError(f"worktree path already exists and is not a worktree of {self.root}: {path}")
            if wt_branches[path_key] == branch:
                # the worktree path already exists and is on the wanted branch: reuse it
                return reuse(path, "existing worktree path already on the requested branch; reused")
            # path exists on a DIFFERENT branch: pick a fresh suffixed path
            n = 2
            while True:
                cand = path.parent.with_name(f"{path.parent.name}-{n}") / path.name
                cand_key = os.path.realpath(str(cand))
                if cand_key in wt_branches and wt_branches[cand_key] == branch:
                    return reuse(cand, "existing suffixed worktree path already on the requested branch; reused")
                if not cand.exists():
                    path = cand
                    break
                n += 1
        branch_exists = git(["show-ref", "--verify", "--quiet", f"refs/heads/{branch}"], self.root) is not None
        if branch_exists:
            # The branch already exists (e.g. its worktree dir was removed
            # out-of-band): `worktree add -b` would fail permanently with "a
            # branch named ... already exists" and burn the failure cap (review
            # finding F3). Reuse the branch instead: check it out into the new
            # worktree path WITHOUT -b, or reuse another worktree already on it.
            for wt_key, br in sorted(wt_branches.items()):
                if br == branch and wt_key != root_key:
                    return reuse(wt_key, f"branch {branch} already checked out in worktree {wt_key}; reused that path")
            proc = self.child_run(
                ["git", "-C", str(self.root), "worktree", "add", str(path), branch],
                cwd=self.root, timeout=180,
            )
            reused_branch = True
        else:
            proc = self.child_run(
                ["git", "-C", str(self.root), "worktree", "add", str(path), "-b", branch, base],
                cwd=self.root, timeout=180,
            )
            reused_branch = False
        if proc.returncode != 0:
            raise DispatchError(f"git worktree add failed: {proc.stderr.strip()[:500]}")
        store.update_task(self.sd, task["id"], worktree=str(path), branch=branch, base_commit=base)
        receipt = {
            "type": "worktree", "worktree": str(path), "branch": branch, "base_commit": base, "at": utcnow(),
        }
        if reused_branch:
            receipt["reused_branch"] = True
            receipt["reason"] = f"branch {branch} already existed; checked it out into the new worktree without -b"
        store.record_receipt(self.sd, task["id"], receipt)
        return str(path)

    # ---- dispatch ---------------------------------------------------------

    def dispatch_one(self, task):
        """Dispatch (or re-attach) one claimed task. Raises DispatchError."""
        worktree = self.ensure_worktree(task)
        brief = task.get("brief_path")
        if not brief or not Path(brief).is_file():
            raise DispatchError(f"brief file missing: {brief!r}")
        cfg = self.task_config(task)
        turns = str(int(cfg.get("turns", 160)))
        seconds = str(int(cfg.get("seconds", 2700)))
        jobs_root = self.sd / "jobs"
        job_dir = task.get("job_dir")
        session_id = task.get("session_id")
        if job_dir and Path(job_dir).is_dir() and session_id:
            # Re-attach: NEVER from scratch, always the recorded session id.
            argv = self.runner + ["resume", str(job_dir), "--session", str(session_id),
                                  "--workdir", worktree, "--vibe", vibe_command(),
                                  "--turns", turns, "--seconds", seconds]
            mode = "resume"
        else:
            argv = self.runner + ["start", slugify(task["name"]), str(brief),
                                  "--workdir", worktree, "--jobs-root", str(jobs_root),
                                  "--vibe", vibe_command(), "--turns", turns, "--seconds", seconds]
            mode = "start"
        try:
            proc = self.child_run(argv, cwd=self.root or Path.cwd(), timeout=120)
        except subprocess.TimeoutExpired as exc:
            raise DispatchError(f"runner {mode} timed out: {exc}") from exc
        if proc.returncode != 0:
            raise DispatchError(f"runner {mode} rc={proc.returncode}: {(proc.stderr or proc.stdout).strip()[:500]}")
        try:
            # Parse the FULL stdout: run.py may print a multi-line (indented)
            # JSON document, not only a single trailing line (finding F1).
            info = json.loads(proc.stdout)
        except ValueError as exc:
            raise DispatchError(f"runner {mode} printed no JSON: {proc.stdout[:300]!r}") from exc
        job = info.get("job")
        if not job:
            raise DispatchError(f"runner {mode} returned no job dir: {info!r}")
        sup = info.get("supervisor_pid")
        sid = info.get("session_id") or session_id
        try:
            st = self.runner_status(job)
            sid = st.get("session_id") or sid
        except (DispatchError, ValueError, json.JSONDecodeError):
            pass
        store.update_task(
            self.sd, task["id"], status="running", job_dir=str(job), supervisor_pid=sup,
            session_id=sid, attempts=int(task.get("attempts") or 0) + 1,
            lease_expires_at=(now() + dt.timedelta(seconds=self.lease_seconds)).isoformat(),
            claimed_by=os.getpid(), last_error=None,
        )
        store.record_receipt(self.sd, task["id"], {
            "type": mode, "job_dir": str(job), "supervisor_pid": sup, "session_id": sid,
            "worktree": worktree, "argv": argv, "at": utcnow(),
        })

    def dispatch(self):
        """Dispatch ready tasks up to the concurrency limit. Returns True if any.

        The standing manager (kind="manager") is NEVER dispatched here: it is
        woken only by maybe_wake_manager() on actionable events.
        """
        active = len(store.list_tasks(self.sd, status="running")) + len(store.list_tasks(self.sd, status="gate_running"))
        did = False
        tried = set()
        while active < self.concurrency:
            ready = [t for t in store.list_tasks(self.sd, status="ready")
                     if t["id"] not in tried
                     and t.get("kind") != org_manager.MANAGER_KIND
                     and not ((t.get("config") or {}).get("adopted") and not t.get("job_dir"))
                     and (not t.get("next_attempt_at") or parse_ts(t["next_attempt_at"]) <= now())]
            if not ready:
                break
            task = ready[0]
            tried.add(task["id"])
            if not store.claim_task(self.sd, task["id"], os.getpid(), self.lease_seconds):
                continue
            did = True
            active += 1
            task = store.get_task(self.sd, task["id"])
            try:
                self.dispatch_one(task)
            except DispatchError as exc:
                self.handle_failure_text(task, str(exc))
        return did

    # ---- failure / backoff -------------------------------------------------

    def handle_failure_text(self, task, error_text, outcome=None):
        cfg = self.task_config(task)
        cap = int(cfg.get("failure_cap", self.failure_cap_default))
        temp_base = float(cfg.get("backoff_temporary_base", 300))
        base = float(cfg.get("backoff_base", 60))
        cap_backoff = float(cfg.get("backoff_cap", 3600))
        temporary = bool(TEMPORARY_API_RE.search(error_text or ""))
        if outcome and str(outcome.get("outcome")) in ("deadline", "turn_limit", "interrupted"):
            temporary = True
        cf = int(task.get("consecutive_failures") or 0) + 1
        backoff = min((temp_base if temporary else base) * (2 ** (cf - 1)), cap_backoff)
        store.record_receipt(self.sd, task["id"], {
            "type": "failure", "attempt": int(task.get("attempts") or 0), "consecutive_failures": cf,
            "temporary": temporary, "backoff_s": backoff, "error": (error_text or "")[-2000:], "at": utcnow(),
        })
        if cf >= cap:
            store.update_task(self.sd, task["id"], status="failed", consecutive_failures=cf,
                              claimed_by=None, lease_expires_at=None,
                              last_error=(error_text or "")[-1000:])
            store.record_receipt(self.sd, task["id"], {
                "type": "failed", "reason": f"consecutive failure cap {cap} reached; no respawn storm",
                "consecutive_failures": cf, "at": utcnow(),
            })
        else:
            store.update_task(self.sd, task["id"], status="ready", consecutive_failures=cf,
                              claimed_by=None, lease_expires_at=None,
                              next_attempt_at=(now() + dt.timedelta(seconds=backoff)).isoformat(),
                              last_error=(error_text or "")[-1000:])

    def handle_failure(self, task, job_state):
        outcome = job_state.get("outcome") or {}
        err = outcome.get("error") or outcome.get("message") or job_state.get("status") or ""
        text = f"{err}\n{self.read_job_error(task)}"
        self.handle_failure_text(task, text, outcome=outcome)

    def reattach(self, task):
        """Re-attach to a running job whose supervisor died: resume same session."""
        job = task.get("job_dir")
        sid = task.get("session_id")
        if not sid:
            store.update_task(self.sd, task["id"], status="failed", claimed_by=None,
                              lease_expires_at=None,
                              last_error="no durable session id recorded; cannot re-attach")
            store.record_receipt(self.sd, task["id"], {
                "type": "failed",
                "reason": "job supervisor died and no durable session id was recorded; "
                          f"locate the id in {job}/events-attempt-*.jsonl or export-attempt-*/export.json "
                          f"then `run.py resume {job} --session <UUID>` (never from scratch)",
                "job_dir": job, "at": utcnow(),
            })
            return
        worktree = task.get("worktree") or (self.root or Path.cwd())
        argv = self.runner + ["resume", str(job), "--session", str(sid), "--workdir", str(worktree),
                              "--vibe", vibe_command()]
        # count the attempt BEFORE spawning so attempts reflects the dispatch
        # even while the runner call is still in flight
        store.update_task(self.sd, task["id"], attempts=int(task.get("attempts") or 0) + 1)
        try:
            proc = self.child_run(argv, cwd=self.root or Path.cwd(), timeout=120)
            if proc.returncode != 0:
                raise DispatchError(f"runner resume rc={proc.returncode}: {(proc.stderr or proc.stdout).strip()[:500]}")
            # Full-stdout parse: multi-line/indented JSON documents work too (finding F1).
            info = json.loads(proc.stdout)
            store.update_task(
                self.sd, task["id"], status="running", supervisor_pid=info.get("supervisor_pid") or task.get("supervisor_pid"),
                session_id=info.get("session_id") or sid,
                lease_expires_at=(now() + dt.timedelta(seconds=self.lease_seconds)).isoformat(),
                claimed_by=os.getpid(), job_dir=str(job),
            )
            store.record_receipt(self.sd, task["id"], {
                "type": "reattach", "job_dir": str(job), "session_id": sid,
                "supervisor_pid": info.get("supervisor_pid"), "argv": argv, "at": utcnow(),
            })
        except (DispatchError, subprocess.TimeoutExpired, ValueError) as exc:
            self.handle_failure_text(task, f"reattach failed: {exc}")

    # ---- standing manager ---------------------------------------------------

    def ensure_manager(self):
        """Create the standing manager task on first run (idempotent by id).

        id=standing-manager, kind=manager, brief
        orchestration/organization/briefs/manager-standing.md, worktree =
        the PRIMARY checkout (the manager integrates there). The store
        enforces the manager singleton (at most one non-terminal
        kind="manager" task).
        """
        return org_manager.ensure_manager_task(self.sd, self.root, self.policy)

    def maybe_wake_manager(self):
        """Event-driven wake-up of the standing manager. Returns True if dispatched.

        Wakes only when ALL of these hold (computed from the queue each loop,
        never on a timer):
          - actionable events exist since the manager's last processed event
            (watermark = manager memory last_event_id, task config fallback);
          - the queue currently has actionable tasks (awaiting_review, ready,
            failed/blocked with a durable session id);
          - no live manager (claim free, recorded supervisor pid dead, or
            lease expired).
        Dedup: the claim is held while the manager runs, so a second wake-up
        while running is a no-op (claim_task fails). Dispatch/resume failures
        get exponential backoff (base 60 s, x2, cap 1800 s) with a
        consecutive-failure cap (default 5) -> failed with receipt. Budget
        exhaustion is resumed inside run.py on the SAME session and is not a
        failure here.
        """
        try:
            mt = store.get_task(self.sd, org_manager.MANAGER_TASK_ID)
        except KeyError:
            return False
        if mt.get("kind") != org_manager.MANAGER_KIND:
            return False
        status = mt.get("status")
        if status in store.TERMINAL_STATUSES:
            return False  # failed/archived manager: no dispatch (no storm)
        if status in ("running", "gate_running"):
            if org_manager.manager_is_live(mt, now()):
                return False  # live manager: dedup no-op
            # stale claim (dead pid / expired lease): fall through to reclaim
        elif status != "ready":
            return False
        na = parse_ts(mt.get("next_attempt_at"))
        if na and na > now():
            return False  # backoff window after a dispatch failure
        last = org_manager.last_processed_event_id(self.sd, self.root, mt)
        if store.max_event_id(self.sd) <= last:
            return False  # nothing new since the manager last processed
        if not store.actionable_tasks(self.sd):
            return False  # nothing actionable: NO dispatch, idle loop keeps heartbeating
        if not store.claim_task(self.sd, mt["id"], os.getpid(), self.lease_seconds):
            return False  # claim held by a live manager: dedup
        mt = store.get_task(self.sd, mt["id"])
        try:
            self.dispatch_manager(mt)
            return True
        except DispatchError as exc:
            self.handle_failure_text(mt, f"manager dispatch/resume failed: {exc}")
            return False

    def dispatch_manager(self, task):
        """Dispatch or resume the standing manager via run.py start|resume.

        Workdir = the primary checkout (task worktree). When a durable
        session id exists (task field, config mirror or manager memory) the
        manager is ALWAYS resumed with that exact session id — never a fresh
        session. Raises DispatchError on failure (caller applies backoff).
        """
        brief = task.get("brief_path")
        workdir = task.get("worktree") or (self.root or Path.cwd())
        if not brief or not Path(brief).is_file():
            raise DispatchError(f"manager brief file missing: {brief!r}")
        cfg = self.task_config(task)
        turns = str(int(cfg.get("turns", 160)))
        seconds = str(int(cfg.get("seconds", 2700)))
        jobs_root = self.sd / "jobs"
        job_dir = task.get("job_dir")
        session_id = task.get("session_id")
        if not session_id:
            try:
                session_id = org_manager.load_memory(
                    org_manager.memory_path(self.root)).get("session_id")
            except (OSError, ValueError):
                session_id = None
        # count the attempt even when the runner call fails (attempts <= cap+1)
        store.update_task(self.sd, task["id"], attempts=int(task.get("attempts") or 0) + 1)
        if job_dir and Path(job_dir).is_dir() and session_id:
            # re-attach: resume the PERSISTED session id, never from scratch
            argv = self.runner + ["resume", str(job_dir), "--session", str(session_id),
                                  "--workdir", str(workdir), "--vibe", vibe_command(),
                                  "--turns", turns, "--seconds", seconds]
            mode = "manager-resume"
        elif session_id:
            argv = self.runner + ["start", org_manager.MANAGER_NAME, str(brief),
                                  "--workdir", str(workdir), "--jobs-root", str(jobs_root),
                                  "--vibe", vibe_command(), "--turns", turns, "--seconds", seconds,
                                  "--resume", str(session_id)]
            mode = "manager-start-resume"
        else:
            argv = self.runner + ["start", org_manager.MANAGER_NAME, str(brief),
                                  "--workdir", str(workdir), "--jobs-root", str(jobs_root),
                                  "--vibe", vibe_command(), "--turns", turns, "--seconds", seconds]
            mode = "manager-start"
        try:
            proc = self.child_run(argv, cwd=self.root or Path.cwd(), timeout=120)
        except subprocess.TimeoutExpired as exc:
            raise DispatchError(f"runner {mode} timed out: {exc}") from exc
        if proc.returncode != 0:
            raise DispatchError(f"runner {mode} rc={proc.returncode}: "
                                f"{(proc.stderr or proc.stdout).strip()[:500]}")
        try:
            info = json.loads(proc.stdout)
        except ValueError as exc:
            raise DispatchError(f"runner {mode} printed no JSON: {proc.stdout[:300]!r}") from exc
        job = info.get("job")
        if not job:
            raise DispatchError(f"runner {mode} returned no job dir: {info!r}")
        sup = info.get("supervisor_pid")
        sid = info.get("session_id") or session_id
        cfg2 = dict(cfg)
        cfg2["session_id"] = sid  # mirrored in task config per the standing contract
        store.update_task(
            self.sd, task["id"], status="running", job_dir=str(job), supervisor_pid=sup,
            session_id=sid, config=cfg2,
            lease_expires_at=(now() + dt.timedelta(seconds=self.lease_seconds)).isoformat(),
            claimed_by=os.getpid(), last_error=None,
        )
        store.record_receipt(self.sd, task["id"], {
            "type": mode, "job_dir": str(job), "supervisor_pid": sup, "session_id": sid,
            "workdir": str(workdir), "argv": argv, "at": utcnow(),
        })

    def complete_manager(self, task):
        """The manager session finished (it exits when no actionable items
        remain). Send the manager task back to "ready" so the service can
        re-wake it later on the next actionable event, advance the wake-up
        watermark, and run the deterministic integration gate over any merge
        the manager made in the primary checkout."""
        store.record_receipt(self.sd, task["id"], {
            "type": "gate", "commands": [], "passed": True, "manager": True,
            "note": "standing manager session finished; no worker gate commands "
                    "(the service enforces the integration gate after completion)",
            "at": utcnow(),
        })
        store.update_task(self.sd, task["id"], status="ready", claimed_by=None,
                          lease_expires_at=None, last_error=None)
        store.record_receipt(self.sd, task["id"], {
            "type": "manager_idle",
            "note": "manager exited (no actionable items remained); the service "
                    "re-wakes it on the next actionable event — never on a timer",
            "at": utcnow(),
        })
        # advance the watermark AFTER our own transitions/receipts so the
        # completion itself does not re-wake the manager (no idle spin)
        last = max(store.max_event_id(self.sd),
                   org_manager.last_processed_event_id(self.sd, self.root, task))
        cfg = self.task_config(store.get_task(self.sd, task["id"]))
        cfg["last_event_id"] = last
        store.update_task(self.sd, task["id"], config=cfg)
        self.integrate_reviewed()

    def integrate_reviewed(self):
        """Deterministic integration gate, enforced AFTER a manager run.

        For every awaiting_review task whose branch tip is the second parent
        of the current HEAD of the primary checkout (i.e. the manager merged
        it with --no-ff), require: (a) the merge touches no protected path,
        (b) a reviewer accept receipt whose reviewed commit == the branch tip
        EXACTLY and whose reviewer_session_id is independent of the session
        ids recorded on the manager task and the candidate task (no
        self-approval; enforced in manager.check_integration, mirroring ops.py
        milestone precondition iii), (c) a passed gate receipt on the
        candidate. All pass -> integrated; any failure (or an escalation
        recorded in manager memory) -> NOT integrated, task stays gated, a
        remediate task is enqueued.
        """
        if self.root is None:
            return []
        head, second = org_manager.head_merge(self.root)
        if not head or not second:
            return []  # HEAD is not a merge commit: nothing to adjudicate
        results = []
        mem = org_manager.load_memory(org_manager.memory_path(self.root))
        escalations = mem.get("escalations") or []
        for task in store.list_tasks(self.sd, status="awaiting_review"):
            if task.get("kind") == org_manager.MANAGER_KIND:
                continue
            tip = org_manager.branch_tip(self.root, task.get("branch"))
            if not tip or tip != second:
                continue  # HEAD's merge is not this task's branch
            esc = [e for e in escalations if isinstance(e, dict) and e.get("task_id") == task["id"]]
            if esc:
                store.record_receipt(self.sd, task["id"], {
                    "type": "integration_escalated", "merge_commit": head, "branch_tip": tip,
                    "escalations": esc,
                    "note": "escalation recorded in manager memory; task stays gated "
                            "(security-critical / irreversible / sensitive-policy decision "
                            "is never acted on by the manager or the service)",
                    "at": utcnow(),
                })
                results.append({"task_id": task["id"], "integrated": False, "escalated": True})
                continue
            verdict = org_manager.check_integration(self.sd, self.root, self.policy,
                                                    task, merge_sha=head, tip=tip)
            if verdict["ok"]:
                store.update_task(self.sd, task["id"], status="integrated",
                                  claimed_by=None, lease_expires_at=None)
                store.record_receipt(self.sd, task["id"], {
                    "type": "integrated", "merge_commit": head, "branch_tip": tip,
                    "checks": verdict["checks"], "at": utcnow(),
                })
                results.append({"task_id": task["id"], "integrated": True,
                                "merge_commit": head})
            else:
                store.record_receipt(self.sd, task["id"], {
                    "type": "integration_rejected", "merge_commit": head, "branch_tip": tip,
                    "reasons": verdict["reasons"], "checks": verdict["checks"], "at": utcnow(),
                })
                brief = self.write_integration_brief(task, head, verdict)
                store.enqueue_task(
                    self.sd, id=f"{task['id']}-integrate-remediate", kind="remediate",
                    name=f"{task['name']}-integrate-remediate", brief_path=str(brief),
                    worktree=task.get("worktree"), branch=task.get("branch"),
                    base_commit=task.get("base_commit"), depends_on=(task["id"],),
                    created_by="service", config={"gate": self.task_config(task).get("gate")},
                )
                results.append({"task_id": task["id"], "integrated": False,
                                "reasons": verdict["reasons"]})
        return results

    def write_integration_brief(self, task, merge_sha, verdict):
        briefs = self.sd / "briefs"
        briefs.mkdir(parents=True, exist_ok=True)
        path = briefs / f"{task['id']}-integrate-remediate.md"
        lines = [
            f"# Integration-gate remediation for task {task['id']} ({task['name']})",
            "",
            f"The standing manager merged branch `{task.get('branch')}` into the primary "
            f"checkout (merge commit `{merge_sha}`), but the deterministic integration "
            "gate did NOT mark the task integrated. Fix the reasons below on the same "
            "worktree/branch; do not touch protected paths.",
            "",
            "## Gate failures",
            "",
        ]
        lines.extend(f"- {r}" for r in verdict["reasons"])
        lines += ["", "## Checks", "", json.dumps(verdict["checks"], indent=2, default=str), ""]
        path.write_text("\n".join(lines))
        return path

    # ---- gate + review routing ---------------------------------------------

    def default_gate(self, kind, worktree):
        if kind in ("implement", "review", "product"):
            cmds = []
            for rel in ("orchestration/tests/test_org_service.py", "orchestration/tests/test_run.py"):
                if worktree and (Path(worktree) / rel).is_file():
                    cmds.append(["python3", rel])
            return cmds
        return []

    def protected_violations(self, task):
        wt = task.get("worktree")
        if not wt or not Path(wt).is_dir():
            return []
        base = task.get("base_commit") or "HEAD"
        out = git(["-C", str(wt), "diff", "--name-only", f"{base}...HEAD"], self.root or wt)
        if out is None:
            out = git(["-C", str(wt), "diff", "--name-only", "HEAD"], self.root or wt) or ""
        names = [n for n in out.splitlines() if n.strip()]
        protected = self.policy.get("protected_paths", [])
        violations = []
        for name in names:
            for p in protected:
                if name == p or (str(p).endswith("/") and name.startswith(p)):
                    violations.append(name)
                    break
        return sorted(set(violations))

    def run_gate(self, task):
        """Deterministic gate after a completed job; never stops at 'worker done'."""
        store.update_task(self.sd, task["id"], status="gate_running",
                          claimed_by=os.getpid(),
                          lease_expires_at=(now() + dt.timedelta(seconds=self.lease_seconds)).isoformat())
        cfg = self.task_config(task)
        cmds = cfg.get("gate")
        if cmds is None:
            cmds = self.default_gate(task.get("kind"), task.get("worktree"))
        timeout = float(cfg.get("gate_timeout", 900))
        results = []
        combined = b""
        for argv in cmds:
            t0 = time.monotonic()
            try:
                proc = self.child_run(argv, cwd=task["worktree"], timeout=timeout, env=gate_env())
                rc, out, err = proc.returncode, proc.stdout.encode(), proc.stderr.encode()
            except subprocess.TimeoutExpired as exc:
                rc = 124
                out = (exc.stdout or b"") if isinstance(exc.stdout, bytes) else str(exc.stdout or "").encode()
                err = ((exc.stderr or b"") if isinstance(exc.stderr, bytes) else str(exc.stderr or "").encode()) + b"\n[gate timeout]"
            except OSError as exc:
                rc, out, err = 127, b"", str(exc).encode()
            dur = round(time.monotonic() - t0, 3)
            results.append({"argv": argv, "exit_code": rc, "duration_s": dur})
            combined += out + err
        digest = hashlib.sha256(combined).hexdigest()
        violations = self.protected_violations(task)
        passed = all(r["exit_code"] == 0 for r in results) and not violations
        store.record_receipt(self.sd, task["id"], {
            "type": "gate", "commands": results, "output_sha256": digest,
            "output_bytes": len(combined), "protected_violations": violations,
            "passed": passed, "at": utcnow(),
        })
        if passed:
            store.update_task(self.sd, task["id"], status="awaiting_review",
                              claimed_by=None, lease_expires_at=None)
            if cfg.get("auto_review") and (self.sd / "briefs" / "review-template.md").is_file():
                store.enqueue_task(
                    self.sd, kind="review", name=f"{task['name']}-review",
                    brief_path=str(self.sd / "briefs" / "review-template.md"),
                    base_commit=task.get("base_commit"), created_by="service",
                    config={"gate": cfg.get("gate")},
                )
        else:
            store.update_task(self.sd, task["id"], status="rejected",
                              claimed_by=None, lease_expires_at=None)
            if cfg.get("auto_remediate", True) is not False:
                brief = self.write_remediate_brief(task, results, combined, violations)
                store.enqueue_task(
                    self.sd, kind="remediate", name=f"{task['name']}-remediate",
                    brief_path=str(brief), worktree=task.get("worktree"),
                    branch=task.get("branch"), base_commit=task.get("base_commit"),
                    created_by="service", depends_on=(),
                    config={"gate": cfg.get("gate")},
                )

    def write_remediate_brief(self, task, results, combined, violations):
        briefs = self.sd / "briefs"
        briefs.mkdir(parents=True, exist_ok=True)
        path = briefs / f"{task['id']}-remediate.md"
        lines = [
            f"# Remediation brief for task {task['id']} ({task['name']})",
            "",
            "The deterministic gate rejected the candidate. Fix the failures below",
            "on the SAME worktree/branch; do not touch protected paths.",
            "",
            "## Gate commands",
            "",
        ]
        for r in results:
            lines.append(f"- `{' '.join(str(a) for a in r['argv'])}` -> exit {r['exit_code']} ({r['duration_s']}s)")
        if violations:
            lines.append("")
            lines.append("## Protected paths touched (must be reverted)")
            lines.extend(f"- `{v}`" for v in violations)
        lines += ["", "## Combined output (truncated)", "", "```", combined.decode(errors="replace")[-4000:], "```", ""]
        path.write_text("\n".join(lines))
        return path

    # ---- polling -----------------------------------------------------------

    def promote_blocked(self):
        did = False
        for task in store.list_tasks(self.sd, status="blocked"):
            deps = task.get("depends_on") or []
            if not deps:
                store.update_task(self.sd, task["id"], status="ready")
                did = True
                continue
            try:
                statuses = [store.get_task(self.sd, d)["status"] for d in deps]
            except KeyError:
                continue
            if all(s in store.DEP_SATISFIED for s in statuses):
                store.update_task(self.sd, task["id"], status="ready")
                did = True
        return did

    def poll_task(self, task):
        job = task.get("job_dir")
        if not job or not Path(job).is_dir():
            if task["status"] in ("running", "gate_running"):
                store.update_task(self.sd, task["id"], status="ready", claimed_by=None,
                                  lease_expires_at=None, next_attempt_at=None)
            return
        try:
            st = self.runner_status(job)
        except (DispatchError, ValueError) :
            return  # transient poll error; try again next loop
        if task.get("claimed_by") == os.getpid():
            store.update_task(self.sd, task["id"],
                              lease_expires_at=(now() + dt.timedelta(seconds=self.lease_seconds)).isoformat())
        if st.get("session_id") and not task.get("session_id"):
            store.update_task(self.sd, task["id"], session_id=st["session_id"])
            task = store.get_task(self.sd, task["id"])
        status = st.get("status")
        if status == "completed":
            if (task.get("config") or {}).get("adopted"):
                store.update_task(self.sd, task["id"], status="adopted-done",
                                  claimed_by=None, lease_expires_at=None)
                store.record_receipt(self.sd, task["id"], {
                    "type": "adopted-done", "job_dir": job, "session_id": st.get("session_id"),
                    "note": "externally-owned job polled to completion; never re-dispatched", "at": utcnow(),
                })
            elif task.get("kind") == org_manager.MANAGER_KIND:
                # the standing manager finished (it exits when no actionable
                # items remain): back to ready + integration gate, never a spin
                self.complete_manager(store.get_task(self.sd, task["id"]))
            else:
                self.run_gate(store.get_task(self.sd, task["id"]))
        elif status in ("error", "budget_exhausted_session_unknown"):
            if not task.get("session_id"):
                store.update_task(self.sd, task["id"], status="failed", claimed_by=None,
                                  lease_expires_at=None,
                                  last_error=f"job status {status} with no durable session id")
                store.record_receipt(self.sd, task["id"], {
                    "type": "failed",
                    "reason": f"job reached {status} and no durable session id is recorded; "
                              f"locate the id in {job}/events-attempt-*.jsonl or export-attempt-*/export.json "
                              f"then `run.py resume {job} --session <UUID>` (never from scratch)",
                    "job_dir": job, "job_status": status, "at": utcnow(),
                })
            else:
                self.handle_failure(task, st)
        else:
            sup = task.get("supervisor_pid")
            lease = parse_ts(task.get("lease_expires_at"))
            if sup and not store.pid_alive(sup):
                self.reattach(store.get_task(self.sd, task["id"]))
            elif lease and lease <= now() and task.get("claimed_by") != os.getpid():
                if store.claim_task(self.sd, task["id"], os.getpid(), self.lease_seconds):
                    store.record_receipt(self.sd, task["id"], {
                        "type": "reclaimed", "reason": "lease expired; re-claimed", "at": utcnow(),
                    })

    def poll_active(self):
        did = False
        for status in ("running", "gate_running"):
            for task in store.list_tasks(self.sd, status=status):
                claimed_by = task.get("claimed_by")
                lease = parse_ts(task.get("lease_expires_at"))
                if claimed_by and claimed_by != os.getpid() and store.pid_alive(claimed_by) and lease and lease > now():
                    continue  # owned by a live foreign claimer
                self.poll_task(task)
                did = True
        return did

    # ---- main loop -----------------------------------------------------------

    def run(self):
        if os.environ.get(CHILD_ENV_VAR) == "1":
            print(f"service.py: refusing to run: {CHILD_ENV_VAR}=1 is set (self-recursion guard); "
                  "a service must never be spawned from inside a dispatched child", file=sys.stderr)
            return 3
        if self.root is None:
            print("service.py: error: cannot resolve git root (set VESTRUM_ORG_ROOT or run inside the repo)",
                  file=sys.stderr)
            return 2
        if not self.acquire_lock():
            print(f"service.py: another service instance holds {self.sd}/service.lock; refusing to start",
                  file=sys.stderr)
            return 4

        def on_signal(signum, frame):
            self.stop_flag = True

        signal.signal(signal.SIGTERM, on_signal)
        signal.signal(signal.SIGINT, on_signal)
        try:
            store.connect(self.sd)
            self.ensure_manager()  # create standing-manager on first run (idempotent)
            self.recover()
            interval = self.poll
            loop = 0
            while True:
                loop += 1
                if self.stop_flag or (self.sd / "stop").exists():
                    break
                paused = (self.sd / "pause").exists()
                counts = store.queue_counts(self.sd)
                active = False
                if not paused:
                    active = self.poll_active()
                    if self.promote_blocked():
                        active = True
                    if self.dispatch():
                        active = True
                    # event-driven standing-manager wake-up: actionable events
                    # only, never on a timer; dedup via the held claim
                    if self.maybe_wake_manager():
                        active = True
                sleep_for = interval
                self.heartbeat(loop, sleep_for, counts)
                if active:
                    interval = self.poll
                else:
                    interval = min(interval * 2, self.max_idle)
                time.sleep(sleep_for)
            return 0
        finally:
            self.release_lock()


# ---- CLI commands -----------------------------------------------------------


def cmd_run(args):
    sd = resolve_state_dir(args)
    root = resolve_root(sd)
    svc = Service(sd, root, concurrency=args.concurrency, poll=args.poll, max_idle=args.max_idle)
    return svc.run()


def cmd_enqueue(args):
    sd = resolve_state_dir(args)
    brief = Path(args.brief)
    if not brief.is_file():
        print(f"service.py: error: brief file not found: {brief}", file=sys.stderr)
        return 2
    data = brief.read_bytes()
    try:
        config = json.loads(args.config_json) if args.config_json else {}
        if not isinstance(config, dict):
            raise ValueError("config-json must be a JSON object")
    except ValueError as exc:
        print(f"service.py: error: --config-json: {exc}", file=sys.stderr)
        return 2
    root = resolve_root(sd)
    base = args.base_commit or ((git(["rev-parse", "HEAD"], root) or "").strip() if root else None)
    try:
        task = store.enqueue_task(
            sd, id=args.id, kind=args.kind, name=args.name, brief_path=str(brief.resolve()),
            brief_sha256=hashlib.sha256(data).hexdigest(), branch=args.branch,
            base_commit=base or None, depends_on=args.depends_on or (), config=config,
            created_by="cli",
        )
    except ValueError as exc:
        # e.g. the manager singleton: at most one active kind="manager" task
        print(f"service.py: error: enqueue rejected: {exc}", file=sys.stderr)
        return 2
    print(json.dumps(task, indent=2))
    return 0


def cmd_list(args):
    sd = resolve_state_dir(args)
    tasks = store.list_tasks(sd, status=args.status)
    if args.json:
        print(json.dumps({"tasks": tasks}, indent=2))
    else:
        for t in tasks:
            print(f"{t['id']}\t{t['status']}\t{t['kind']}\t{t['name']}\tpriority={t['priority']}")
        if not tasks:
            print("(no tasks)")
    return 0


def cmd_status(args):
    sd = resolve_state_dir(args)
    if args.task:
        try:
            task = store.get_task(sd, args.task)
        except KeyError as exc:
            print(f"service.py: error: {exc}", file=sys.stderr)
            return 2
        receipts = store.list_receipts(sd, args.task)
        if args.json:
            print(json.dumps({"task": task, "receipts": receipts}, indent=2))
        else:
            print(json.dumps(task, indent=2))
            for r in receipts:
                print(f"receipt #{r['n']} {r['created_at']}: {json.dumps(r['receipt'])[:300]}")
        return 0
    counts = store.queue_counts(sd)
    pid_file = sd / "service.pid"
    hb_file = sd / "heartbeat"
    info = {"state_dir": str(sd), "counts": counts}
    if pid_file.exists():
        pid = read_pid_file(pid_file)
        if pid is not None:
            info["service_pid"] = pid
            info["service_alive"] = store.pid_alive(pid)
    if hb_file.exists():
        try:
            hb = json.loads(hb_file.read_text())
            hb["age_s"] = round(time.time() - hb_file.stat().st_mtime, 2)
            info["heartbeat"] = hb
        except (OSError, ValueError):
            pass
    info["pause"] = (sd / "pause").exists()
    info["stop"] = (sd / "stop").exists()
    if args.json:
        print(json.dumps(info, indent=2))
    else:
        print(json.dumps(info, indent=2))
    return 0


def _ensure_dir(sd):
    sd.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(sd, 0o700)
    except OSError:
        pass


def cmd_pause(args):
    sd = resolve_state_dir(args)
    _ensure_dir(sd)
    atomic_write_json(sd / "pause", {"ts": utcnow(), "pid": os.getpid()})
    print(f"paused: {sd}/pause written (loop keeps heartbeating, dispatches nothing)")
    return 0


def cmd_resume(args):
    sd = resolve_state_dir(args)
    _ensure_dir(sd)
    removed = []
    for name in ("pause", "stop"):
        p = sd / name
        if p.exists():
            p.unlink()
            removed.append(name)
    print(f"resumed: removed {removed or ['(nothing to remove)']} in {sd}")
    return 0


def cmd_stop(args):
    sd = resolve_state_dir(args)
    _ensure_dir(sd)
    atomic_write_json(sd / "stop", {"ts": utcnow(), "pid": os.getpid()})
    print(f"stop requested: {sd}/stop written (service exits after the current loop iteration)")
    return 0


def cmd_verify(args):
    sd = resolve_state_dir(args)
    root = resolve_root(sd)
    report = {"state_dir": str(sd), "checked_at": utcnow(), "ok": True, "checks": {}}

    def fail(name, detail):
        report["checks"][name] = detail
        report["ok"] = False

    conn = store.connect(sd)
    try:
        row = conn.execute("SELECT value FROM meta WHERE key='schema_version'").fetchone()
        db_version = int(row["value"]) if row else None
    finally:
        conn.close()
    report["checks"]["schema_version"] = {
        "expected": store.SCHEMA_VERSION, "db": db_version,
        "ok": db_version == store.SCHEMA_VERSION,
    }
    if db_version != store.SCHEMA_VERSION:
        report["ok"] = False

    lock_path = sd / "service.lock"
    lock_state = "free"
    lock_fd = None
    if lock_path.exists():
        lock_fd = os.open(lock_path, os.O_RDWR | os.O_CREAT, 0o600)
        try:
            fcntl.flock(lock_fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            lock_state = "free"
            fcntl.flock(lock_fd, fcntl.LOCK_UN)
        except BlockingIOError:
            lock_state = "held"
        finally:
            os.close(lock_fd)
    pid_file = sd / "service.pid"
    pid_info = {"present": pid_file.exists(), "format": "plain '<pid>\\n'"}
    if pid_file.exists():
        pid = read_pid_file(pid_file)
        if pid is None:
            pid_info["readable"] = False
            report["ok"] = False
        else:
            pid_info["pid"] = pid
            pid_info["alive"] = store.pid_alive(pid)
            pid_info["consistent_with_lock"] = (lock_state == "held") == bool(pid_info["alive"]) or lock_state == "free"
    report["checks"]["service_lock"] = {"state": lock_state, "pid_file": pid_info}

    hb_path = sd / "heartbeat"
    hb = {"present": hb_path.exists()}
    if hb_path.exists():
        age = time.time() - hb_path.stat().st_mtime
        hb["age_s"] = round(age, 2)
        hb["fresh"] = age <= 120
        try:
            data = json.loads(hb_path.read_text())
            hb["loop"] = data.get("loop")
            hb["interval"] = data.get("interval")
            hb["counts"] = data.get("counts")
        except (OSError, ValueError):
            hb["readable"] = False
            report["ok"] = False
        if not hb["fresh"]:
            report["ok"] = False
    report["checks"]["heartbeat"] = hb

    receipts_dir = sd / "receipts"
    rmode = oct(receipts_dir.stat().st_mode & 0o777) if receipts_dir.is_dir() else None
    report["checks"]["receipts_dir"] = {"mode": rmode, "ok": rmode == "0o700"}
    if rmode != "0o700":
        report["ok"] = False

    policy = load_policy(root)
    protected = policy.get("protected_paths", [])
    ack = set(policy.get("protected_acknowledged", []))
    prot = {}
    if root is not None:
        for p in protected:
            out = git(["-C", str(root), "status", "--porcelain", "--", str(p)], root)
            clean = (out is not None and out.strip() == "")
            state = "clean" if clean else ("acknowledged" if p in ack else "modified")
            prot[p] = state
            if state == "modified":
                report["ok"] = False
    report["checks"]["protected_paths"] = prot
    report["checks"]["queue_counts"] = store.queue_counts(sd)
    print(json.dumps(report, indent=2))
    return 0 if report["ok"] else 1


def cmd_ops(args):
    sd = resolve_state_dir(args)
    ops_path = _HERE / "ops.py"
    if not ops_path.exists():
        print("service.py: the ops layer is not installed: orchestration/org/ops.py is absent. "
              "It is owned by the parallel ops session; core service subcommands (run/enqueue/list/"
              "status/pause/resume/stop/verify) work without it.", file=sys.stderr)
        return 2
    spec = importlib.util.spec_from_file_location("orchestration.org.ops", ops_path)
    mod = importlib.util.module_from_spec(spec)
    sys.modules["orchestration.org.ops"] = mod
    spec.loader.exec_module(mod)
    rc = mod.main(list(args.ops_args or []), sd)
    return int(rc or 0)


def build_parser():
    common = argparse.ArgumentParser(add_help=False)
    common.add_argument("--state-dir", default=None, help="state dir (default <git-root>/artifacts/organization)")
    parser = argparse.ArgumentParser(prog="service.py", description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    p_run = sub.add_parser("run", parents=[common], help="foreground service loop")
    p_run.add_argument("--concurrency", type=int, default=None)
    p_run.add_argument("--poll", type=float, default=DEFAULT_POLL)
    p_run.add_argument("--max-idle", type=float, default=DEFAULT_MAX_IDLE)
    p_run.set_defaults(func=cmd_run)

    p_enq = sub.add_parser("enqueue", parents=[common], help="enqueue a task (idempotent on --id)")
    p_enq.add_argument("name")
    p_enq.add_argument("--kind", required=True, choices=KINDS)
    p_enq.add_argument("--brief", required=True, help="path to the task brief file")
    p_enq.add_argument("--id", default=None)
    p_enq.add_argument("--depends-on", nargs="*", default=[])
    p_enq.add_argument("--branch", default=None)
    p_enq.add_argument("--base-commit", default=None)
    p_enq.add_argument("--config-json", default=None)
    p_enq.set_defaults(func=cmd_enqueue)

    p_list = sub.add_parser("list", parents=[common])
    p_list.add_argument("--status", default=None)
    p_list.add_argument("--json", action="store_true")
    p_list.set_defaults(func=cmd_list)

    p_status = sub.add_parser("status", parents=[common])
    p_status.add_argument("task", nargs="?", default=None)
    p_status.add_argument("--json", action="store_true")
    p_status.set_defaults(func=cmd_status)

    p_pause = sub.add_parser("pause", parents=[common])
    p_pause.set_defaults(func=cmd_pause)
    p_resume = sub.add_parser("resume", parents=[common])
    p_resume.set_defaults(func=cmd_resume)
    p_stop = sub.add_parser("stop", parents=[common])
    p_stop.set_defaults(func=cmd_stop)

    p_verify = sub.add_parser("verify", parents=[common])
    p_verify.set_defaults(func=cmd_verify)

    p_ops = sub.add_parser("_ops", parents=[common], help=argparse.SUPPRESS)
    p_ops.add_argument("ops_args", nargs=argparse.REMAINDER)
    p_ops.set_defaults(func=cmd_ops)
    return parser


def main(argv=None):
    parser = build_parser()
    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
