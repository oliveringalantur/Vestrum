"""Standing manager support for the Vestrum organization control plane.

The standing manager is exactly ONE Large 4 engineering-manager Vibe session
(task id ``standing-manager``, kind ``manager``, brief
``orchestration/organization/briefs/manager-standing.md``) dispatched and
resumed by ``service.py`` only on actionable queue events. This module holds
the deterministic pieces the service needs around that session:

- durable manager memory (``<root>/artifacts/organization/manager-memory.json``,
  written atomically tmp + fsync + rename, mode 0600, by the MANAGER process
  after every decision): ``{session_id, last_event_id, decisions, plans,
  escalations, updated_at}``;
- ``last_processed_event_id`` — the wake-up watermark (memory first, task
  config fallback);
- the deterministic integration gate the service enforces AFTER the manager
  completes a ``git merge --no-ff`` of a reviewed branch into main:
  (a) the merge must not touch protected paths (``git diff --name-only
  <merge>^ <merge>``), (b) a reviewer receipt with verdict ``accept`` whose
  ``reviewed`` commit equals the merged branch tip EXACTLY and whose
  ``reviewer_session_id`` is independent — not a session id recorded on the
  standing manager task or the candidate task (no self-approval; mirrors
  ops.py milestone precondition iii), (c) a passed gate receipt on the
  candidate task. Any failure -> not integrated, remediate task enqueued
  instead.

Python 3 stdlib only. The queue itself is owned by store.py; this module only
calls its documented contract.
"""
from __future__ import annotations

import datetime as dt
import json
import os
import subprocess
import sys
from pathlib import Path

try:
    from orchestration.org import store
except ImportError:  # script mode: org dir on sys.path
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
    from orchestration.org import store

MANAGER_TASK_ID = "standing-manager"
MANAGER_KIND = "manager"
MANAGER_NAME = "standing-manager"
MANAGER_BRIEF_REL = "orchestration/organization/briefs/manager-standing.md"
MEMORY_FILENAME = "manager-memory.json"
MEMORY_SCHEMA_VERSION = 1


def utcnow() -> str:
    return dt.datetime.now(dt.timezone.utc).isoformat()


def memory_path(root) -> Path:
    """<root>/artifacts/organization/manager-memory.json (primary checkout).

    The manager session runs with ``--workdir <git root>``, so the path it
    writes relative to its workdir and the path the service reads are the
    same file. In production the service state dir IS
    <root>/artifacts/organization.
    """
    return Path(root) / "artifacts" / "organization" / MEMORY_FILENAME


def default_memory() -> dict:
    return {
        "schema_version": MEMORY_SCHEMA_VERSION,
        "session_id": None,
        "last_event_id": 0,
        "decisions": [],
        "plans": [],
        "escalations": [],
        "updated_at": None,
    }


def load_memory(path) -> dict:
    """Tolerant read of manager memory; missing/corrupt file -> defaults."""
    try:
        data = json.loads(Path(path).read_text())
    except (OSError, ValueError):
        return default_memory()
    if not isinstance(data, dict):
        return default_memory()
    mem = default_memory()
    mem.update(data)
    for key in ("decisions", "plans", "escalations"):
        if not isinstance(mem.get(key), list):
            mem[key] = []
    return mem


def write_memory(path, mem: dict) -> None:
    """Atomic manager-memory write: tmp + fsync + os.replace, mode 0600.

    Called by the MANAGER process after every decision (see the standing
    brief) and by the service/tests when mirroring state.
    """
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    mem = dict(mem)
    mem["updated_at"] = utcnow()
    tmp = path.with_name(f"{path.name}.{os.getpid()}.tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump(mem, f, indent=2, sort_keys=True)
        f.write("\n")
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)
    os.chmod(path, 0o600)


def append_entry(path, key: str, entry: dict) -> dict:
    """Load memory, append one entry to a list key (decisions/plans/
    escalations), write back atomically. Returns the updated memory."""
    mem = load_memory(path)
    entry = dict(entry)
    entry.setdefault("ts", utcnow())
    mem.setdefault(key, []).append(entry)
    write_memory(path, mem)
    return mem


def last_processed_event_id(state_dir, root, task=None) -> int:
    """The manager's wake-up watermark: max(memory.last_event_id, task config).

    The service reads the durable memory file first (written by the manager
    process) and falls back to the manager task's config.
    """
    values = [0]
    try:
        mem = load_memory(memory_path(root))
        if mem.get("last_event_id") is not None:
            values.append(int(mem["last_event_id"]))
    except (OSError, ValueError, TypeError):
        pass
    if task is not None:
        cfg = task.get("config") or {}
        if isinstance(cfg, dict) and cfg.get("last_event_id") is not None:
            values.append(int(cfg["last_event_id"]))
    return max(values)


def manager_is_live(task, now=None) -> bool:
    """True when the manager task has a live claim: running/gate_running with
    a live supervisor pid and an unexpired lease. Otherwise the service may
    (re-)claim it — e.g. after host sleep or a service restart."""
    if not task:
        return False
    if task.get("status") not in ("running", "gate_running"):
        return False
    sup = task.get("supervisor_pid")
    if not store.pid_alive(sup):
        return False
    lease = store.parse_ts(task.get("lease_expires_at"))
    if lease is None:
        return False
    if now is None:
        now = dt.datetime.now(dt.timezone.utc)
    return lease > now


def ensure_manager_task(state_dir, root, policy=None) -> dict:
    """Create the standing manager task on first run (idempotent by id).

    kind="manager", id="standing-manager", brief
    orchestration/organization/briefs/manager-standing.md, worktree = the
    PRIMARY checkout (the manager integrates there; no worker worktree).
    The store enforces the manager singleton, so this never creates a second
    active manager.
    """
    try:
        return store.get_task(state_dir, MANAGER_TASK_ID)
    except KeyError:
        pass
    root = Path(root)
    brief = root / MANAGER_BRIEF_REL
    brief_sha = None
    try:
        if brief.is_file():
            import hashlib
            brief_sha = hashlib.sha256(brief.read_bytes()).hexdigest()
    except OSError:
        pass
    base = _git(["rev-parse", "HEAD"], root)
    policy = policy or {}
    cfg = {
        "manager": True,
        "gate": [],  # the manager runs no worker gate; the service runs the
                     # deterministic integration gate after it completes
        "backoff_base": float(policy.get("manager_backoff_base", 60)),
        "backoff_temporary_base": float(policy.get("manager_backoff_base", 60)),
        "backoff_cap": float(policy.get("manager_backoff_cap", 1800)),
        "failure_cap": int(policy.get("manager_failure_cap", policy.get("failure_cap_default", 5))),
    }
    return store.enqueue_task(
        state_dir, id=MANAGER_TASK_ID, kind=MANAGER_KIND, name=MANAGER_NAME,
        brief_path=str(brief) if brief.is_file() else None,
        brief_sha256=brief_sha, worktree=str(root), base_commit=base or None,
        config=cfg, created_by="service",
    )


# ---- git helpers ------------------------------------------------------------


def _git(args, cwd):
    try:
        out = subprocess.run(["git", *args], cwd=str(cwd), capture_output=True,
                             text=True, timeout=60)
    except (OSError, subprocess.TimeoutExpired):
        return None
    if out.returncode != 0:
        return None
    return out.stdout


def branch_tip(root, branch):
    """Full sha of refs/heads/<branch>, or None."""
    if not branch:
        return None
    out = _git(["rev-parse", "--verify", f"refs/heads/{branch}"], root)
    return out.strip() if out else None


def head_merge(root):
    """(head_sha, second_parent_sha) when HEAD of <root> is a merge commit."""
    out = _git(["rev-list", "--parents", "-n", "1", "HEAD"], root)
    if not out:
        return None, None
    parts = out.split()
    if len(parts) < 3:
        return parts[0] if parts else None, None
    return parts[0], parts[2]


def merge_touched_paths(root, merge_sha):
    """Paths changed by the merge commit: git diff --name-only <merge>^ <merge>."""
    out = _git(["diff", "--name-only", f"{merge_sha}^", merge_sha], root)
    if out is None:
        return None
    return [n for n in out.splitlines() if n.strip()]


def protected_violations_in(paths, protected):
    """Intersect changed paths with policy protected_paths (exact or dir prefix)."""
    violations = []
    for name in paths or []:
        for p in protected or []:
            if name == p or (str(p).endswith("/") and name.startswith(p)):
                violations.append(name)
                break
    return sorted(set(violations))


# ---- integration gate --------------------------------------------------------


def candidate_receipts(state_dir, task) -> list:
    """All receipts that can adjudicate this candidate: receipts on the task
    itself plus receipts on tasks that depend on it (e.g. its review task)."""
    out = [r["receipt"] for r in store.list_receipts(state_dir, task["id"])]
    for other in store.list_tasks(state_dir):
        if task["id"] in (other.get("depends_on") or []):
            out.extend(r["receipt"] for r in store.list_receipts(state_dir, other["id"]))
    return out


def task_session_ids(task) -> set:
    """Session ids recorded on a task: the task row's ``session_id`` plus the
    ``config.session_id`` mirror (dispatch mirrors it there). Mirrors
    ``ops._task_session_ids`` so the integration gate enforces reviewer
    independence exactly like the ops milestone writer (precondition iii)."""
    ids = set()
    if isinstance(task, dict):
        if task.get("session_id"):
            ids.add(str(task["session_id"]))
        cfg = task.get("config")
        if isinstance(cfg, dict) and cfg.get("session_id"):
            ids.add(str(cfg["session_id"]))
    return ids


def manager_session_ids(state_dir) -> set:
    """Session ids recorded on the standing manager task (empty set when the
    manager task does not exist, e.g. before the service's first run)."""
    try:
        mt = store.get_task(state_dir, MANAGER_TASK_ID)
    except KeyError:
        return set()
    return task_session_ids(mt)


SELF_APPROVAL_REASON = "reviewer session is the manager/candidate session (self-approval)"


def check_integration(state_dir, root, policy, task, merge_sha=None, tip=None) -> dict:
    """Deterministic integration gate for a reviewed branch merged into main.

    Checks (all must pass):
      (a) the merge commit touches no protected path from policy.json
          (git diff --name-only <merge>^ <merge>);
      (b) a reviewer receipt with verdict "accept" whose "reviewed" commit
          equals the merged branch tip EXACTLY (exact-commit match), AND whose
          "reviewer_session_id" is independent: it must NOT be one of the
          session ids recorded on the standing manager task or on the
          candidate task (reviewer independence / no self-approval, RC-1 —
          mirrors ops.py milestone precondition iii). A self-approved accept
          receipt is rejected with SELF_APPROVAL_REASON;
      (c) a passed gate receipt on the candidate task.
    Returns {"ok", "reasons", "checks", "merge_commit", "branch_tip"}.
    """
    root = Path(root)
    protected = (policy or {}).get("protected_paths", [])
    if merge_sha is None or tip is None:
        head, second = head_merge(root)
        merge_sha = merge_sha or head
        tip = tip or branch_tip(root, task.get("branch"))
    reasons = []
    checks = {}
    # (a) protected paths in the merge diff
    paths = merge_touched_paths(root, merge_sha)
    violations = protected_violations_in(paths, protected) if paths is not None else ["<git diff failed>"]
    checks["protected_violations"] = violations
    if violations:
        reasons.append(f"merge {merge_sha[:12]} touches protected paths: {violations}")
    # (b) reviewer accept receipt for the EXACT branch tip, recorded by an
    #     INDEPENDENT reviewer session (RC-1 / finding F-1: no self-approval).
    #     An accept receipt whose reviewer_session_id is a session id recorded
    #     on the standing manager task or the candidate task is rejected
    #     outright (mirrors ops.py milestone precondition iii).
    receipts = candidate_receipts(state_dir, task)
    accepts = [r for r in receipts
               if isinstance(r, dict) and r.get("verdict") == "accept" and r.get("reviewed")]
    forbidden = manager_session_ids(state_dir) | task_session_ids(task)

    def _self_approved(r) -> bool:
        sid = r.get("reviewer_session_id")
        return sid is not None and str(sid) in forbidden

    self_approved = [r for r in accepts if _self_approved(r)]
    independent = [r for r in accepts if not _self_approved(r)]
    exact = [r for r in independent if r.get("reviewed") == tip]
    checks["accept_receipts"] = len(accepts)
    checks["self_approved_accept_receipts"] = sorted(
        {str(r.get("reviewer_session_id")) for r in self_approved})
    checks["exact_tip_accept"] = bool(exact)
    if self_approved:
        reasons.append(SELF_APPROVAL_REASON)
    if not exact:
        if accepts and not self_approved:
            reviewed = sorted({str(r.get("reviewed"))[:12] for r in accepts})
            reasons.append(
                f"reviewer accept receipt(s) exist (reviewed={reviewed}) but none matches the "
                f"merged branch tip {str(tip)[:12]} exactly (exact-commit match required)")
        elif not accepts:
            reasons.append("no reviewer accept receipt with a 'reviewed' commit found for the candidate")
    # (c) passed gate receipt on the candidate task
    gate_ok = any(
        isinstance(r, dict) and isinstance(r.get("receipt"), dict)
        and r["receipt"].get("type") == "gate" and r["receipt"].get("passed")
        for r in store.list_receipts(state_dir, task["id"])
    )
    checks["gate_passed"] = gate_ok
    if not gate_ok:
        reasons.append("no passed gate receipt on the candidate task")
    return {
        "ok": not reasons,
        "reasons": reasons,
        "checks": checks,
        "merge_commit": merge_sha,
        "branch_tip": tip,
    }
