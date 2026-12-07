"""Ops layer for the Vestrum organization control plane.

Dispatched from ``orchestration/org/service.py`` as the hidden ``_ops``
plugin (``service.py _ops <cmd> ...`` calls ``main(argv, state_dir)``), and
also runnable directly::

    python3 orchestration/org/ops.py [--state-dir DIR] <command> ...

Commands:
    install        render the launchd plist and bootstrap the service
                   (launchd preferred; detached supervisor fallback)
    uninstall      bootout + remove plist (+ stop detached supervisor)
    verify-restart verified restart command: kickstart -k (or detached kill
                   + restart), then assert new pid, liveness, heartbeat and
                   ``service.py verify``; prints a JSON receipt
    adopt          adopt live run.py jobs and workforce/* worktrees into the
                   durable queue as poll-only ``adopted`` tasks
    milestone      write the machine-readable milestone receipt
                   (default artifacts/organization/bootstrap-milestone.json;
                   --out artifacts/organization/standing-manager-milestone.json
                   selects the standing-manager milestone; preconditions
                   enforced before anything is written)

The queue itself is owned by ``orchestration/org/store.py`` (schema v1,
implemented on branch workforce/org-core); this module only calls its
documented contract and never edits it.
"""
from __future__ import annotations

import argparse
import datetime as dt
import glob as globmod
import hashlib
import importlib
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import time

ORG_DIR = Path(__file__).resolve().parent
PLIST_TEMPLATE = ORG_DIR / "ai.vestrum.org.service.plist"
PLIST_LABEL = "ai.vestrum.org.service"
PLIST_FILENAME = PLIST_LABEL + ".plist"
MILESTONE_NAME = "bootstrap-milestone.json"
SERVICE_MODE_FILE = "service-mode"
SUCCESSOR_STATUSES = {"ready", "running", "gate_running", "awaiting_review"}

# Live run.py/supervisor job status -> durable queue status for adopted tasks.
# Adopted tasks are poll-only (config.adopted: true), so the queue status is
# informational; the mapping records what the live job actually was.
ADOPT_STATUS_MAP = {
    "running": "running",
    "completed": "awaiting_review",
    "error": "failed",
    "cancelled": "failed",
    "budget_exhausted_session_unknown": "blocked",
    # legacy run.py statuses
    "finished": "awaiting_review",
    "interrupted": "failed",
}


class OpsError(Exception):
    """Operator-facing failure; main() turns it into a non-zero exit."""


# --------------------------------------------------------------------------
# store access (lazy; injectable for tests via set_store)
# --------------------------------------------------------------------------

_store_module = None


def set_store(module) -> None:
    global _store_module
    _store_module = module


def get_store():
    global _store_module
    if _store_module is not None:
        return _store_module
    try:
        from . import store as mod  # package context: orchestration.org.ops
        _store_module = mod
        return mod
    except ImportError:
        pass
    root = str(default_root())
    if root not in sys.path:
        sys.path.insert(0, root)
    try:
        _store_module = importlib.import_module("orchestration.org.store")
    except ImportError:
        # script mode: service.py/ops.py run with the org dir on sys.path[0]
        _store_module = importlib.import_module("store")
    return _store_module


def default_root() -> Path:
    try:
        out = subprocess.check_output(
            ["git", "rev-parse", "--show-toplevel"],
            cwd=str(ORG_DIR), text=True, stderr=subprocess.DEVNULL,
        ).strip()
        if out:
            return Path(out)
    except (OSError, subprocess.CalledProcessError):
        pass
    return ORG_DIR.parents[1]


def default_state_dir(root: Path | None = None) -> Path:
    root = Path(root) if root else default_root()
    return root / "artifacts" / "organization"


def utcnow() -> str:
    return dt.datetime.now(dt.timezone.utc).isoformat()


def _python() -> str:
    exe = sys.executable or ""
    return exe if Path(exe).name.startswith("python") else "python3"


def _emit(obj) -> None:
    print(json.dumps(obj, indent=2))


# --------------------------------------------------------------------------
# plist rendering / launchd
# --------------------------------------------------------------------------

def render_plist(root: Path, state_dir: Path, python: str | None = None) -> bytes:
    text = PLIST_TEMPLATE.read_text()
    python = python or _python()
    out = (
        text.replace("__PYTHON__", python)
        .replace("__ROOT__", str(root))
        .replace("__STATE_DIR__", str(state_dir))
    )
    for ph in ("__PYTHON__", "__ROOT__", "__STATE_DIR__"):
        if ph in out:
            raise OpsError(f"unsubstituted placeholder {ph} in rendered plist")
    return out.encode()


def render_plist_dict(root: Path, state_dir: Path, python: str | None = None,
                      inherit_path: bool = True) -> dict:
    data = plistlib.loads(render_plist(root, state_dir, python))
    if inherit_path:
        # launchd does not inherit the shell environment; carry the invoking
        # shell's PATH into the agent at render time.
        path = os.environ.get("PATH")
        if path:
            data.setdefault("EnvironmentVariables", {})["PATH"] = path
    return data


def launchd_domain() -> str:
    return f"gui/{os.getuid()}"


def pick_mode(requested: str) -> str:
    if requested in ("launchd", "detached"):
        return requested
    if sys.platform == "darwin" and shutil.which("launchctl"):
        return "launchd"
    return "detached"


def _launchctl(*args: str) -> subprocess.CompletedProcess:
    return subprocess.run(["launchctl", *args], capture_output=True, text=True)


def _write_file_atomic(path: Path, data: bytes, mode: int = 0o644) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(path.name + ".tmp")
    with tmp.open("wb") as fh:
        fh.write(data)
        fh.flush()
        os.fsync(fh.fileno())
    os.chmod(tmp, mode)
    os.replace(tmp, path)


def _write_mode_marker(state_dir: Path, mode: str) -> None:
    _write_file_atomic(Path(state_dir) / SERVICE_MODE_FILE, (mode + "\n").encode())


def _read_mode_marker(state_dir: Path) -> str | None:
    try:
        return (Path(state_dir) / SERVICE_MODE_FILE).read_text().strip() or None
    except OSError:
        return None


# --------------------------------------------------------------------------
# install / uninstall
# --------------------------------------------------------------------------

def cmd_install(args, state_dir) -> int:
    root = Path(args.root) if args.root else default_root()
    sd = Path(args.state_dir) if args.state_dir else Path(state_dir)
    if args.plist_dir:
        plist_dir = Path(args.plist_dir)
        explicit_plist_dir = True
    else:
        plist_dir = Path.home() / "Library" / "LaunchAgents"
        explicit_plist_dir = False
    plist_path = plist_dir / PLIST_FILENAME

    rendered = render_plist_dict(root, sd)
    mode = pick_mode(args.mode)
    plan = {
        "label": PLIST_LABEL,
        "plist_path": str(plist_path),
        "plist_dir_explicit": explicit_plist_dir,
        "state_dir": str(sd),
        "root": str(root),
        "mode": mode,
        "dry_run": bool(args.dry_run),
        "bootstrap_command": f"launchctl bootstrap {launchd_domain()} {plist_path}" if mode == "launchd" else None,
        "restart_guard": "KeepAlive=true + ThrottleInterval=10 (launchd); service-level backoff",
    }

    # Render (and, only for an explicit --plist-dir, persist) the plist.
    # A --dry-run never writes into the default ~/Library/LaunchAgents.
    if args.dry_run and not explicit_plist_dir:
        plan["plist_written"] = False
        plan["note"] = "dry-run: plist rendered and validated but not written (default plist dir)"
    else:
        (sd / "logs").mkdir(parents=True, exist_ok=True)
        _write_file_atomic(plist_path, plistlib.dumps(rendered))
        plan["plist_written"] = True

    receipt = dict(plan)
    if args.dry_run:
        receipt["bootstrapped"] = False
        receipt["note"] = (receipt.get("note", "") + "; bootstrap skipped (dry-run)").strip("; ")
        _emit(receipt)
        return 0

    if mode == "launchd":
        r = _launchctl("bootstrap", launchd_domain(), str(plist_path))
        if r.returncode != 0:
            sys.stderr.write(
                f"launchctl bootstrap failed (rc={r.returncode}): {r.stderr.strip() or r.stdout.strip()}\n"
                "falling back to the detached supervisor (see docs/organization/README.md)\n"
            )
            mode = "detached"
            receipt["launchd_error"] = (r.stderr.strip() or r.stdout.strip())
        else:
            receipt["bootstrapped"] = True
    if mode == "detached":
        try:
            from . import detach
        except ImportError:
            sys.path.insert(0, str(ORG_DIR))
            import detach  # type: ignore
        result = detach.start(sd, root=root)
        receipt["mode"] = "detached"
        receipt["pid"] = result["pid"]
        receipt["log"] = result["log"]
        _write_mode_marker(sd, "detached")
    _emit(receipt)
    return 0


def cmd_uninstall(args, state_dir) -> int:
    root = Path(args.root) if args.root else default_root()
    sd = Path(args.state_dir) if args.state_dir else Path(state_dir)
    plist_dir = Path(args.plist_dir) if args.plist_dir else Path.home() / "Library" / "LaunchAgents"
    plist_path = plist_dir / PLIST_FILENAME
    mode = args.mode or _read_mode_marker(sd) or pick_mode("auto")

    steps = []
    if mode == "detached":
        steps.append({"step": "detach.stop", "state_dir": str(sd)})
    else:
        steps.append({"step": "launchctl bootout", "command": f"launchctl bootout {launchd_domain()}/{PLIST_LABEL}"})
    steps.append({"step": "remove plist", "path": str(plist_path)})
    receipt = {"mode": mode, "plist_path": str(plist_path), "state_dir": str(sd), "dry_run": bool(args.dry_run), "steps": steps}
    if args.dry_run:
        _emit(receipt)
        return 0

    if mode == "detached":
        try:
            from . import detach
        except ImportError:
            sys.path.insert(0, str(ORG_DIR))
            import detach  # type: ignore
        receipt["detach_stop"] = detach.stop(sd)
    else:
        r = _launchctl("bootout", f"{launchd_domain()}/{PLIST_LABEL}")
        # bootout fails when the agent is not loaded; that is a success state here.
        receipt["bootout_rc"] = r.returncode
        receipt["bootout_output"] = (r.stderr.strip() or r.stdout.strip()) or None
    if plist_path.exists():
        plist_path.unlink()
        receipt["plist_removed"] = True
    else:
        receipt["plist_removed"] = False
    (sd / SERVICE_MODE_FILE).unlink(missing_ok=True)
    _emit(receipt)
    return 0


# --------------------------------------------------------------------------
# verify-restart
# --------------------------------------------------------------------------

def _service_verify(root: Path, state_dir: Path):
    """Run ``service.py verify`` and return (ok, report)."""
    cmd = [_python(), str(Path(root) / "orchestration" / "org" / "service.py"),
           "verify", "--state-dir", str(state_dir)]
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=120)
    except (OSError, subprocess.TimeoutExpired) as exc:
        return False, {"ok": False, "error": f"{type(exc).__name__}: {exc}"}
    try:
        report = json.loads(r.stdout)
    except (ValueError, TypeError):
        report = {"ok": False, "rc": r.returncode, "stdout_tail": r.stdout[-400:], "stderr_tail": r.stderr[-400:]}
    ok = report.get("ok") is True or report.get("status") == "ok"
    return bool(ok), report


def _restart_launchd() -> subprocess.CompletedProcess:
    return _launchctl("kickstart", "-k", f"{launchd_domain()}/{PLIST_LABEL}")


def _default_restart(state_dir: Path, root: Path, mode: str, old_pid: int):
    if mode == "launchd":
        return _restart_launchd()
    try:
        from . import detach
    except ImportError:
        sys.path.insert(0, str(ORG_DIR))
        import detach  # type: ignore
    detach.stop(state_dir)
    return detach.start(state_dir, root=root)


def _default_verify(root: Path, state_dir: Path):
    return _service_verify(root, state_dir)


def _pid_alive(pid: int | None) -> bool:
    if not pid:
        return False
    try:
        # reap a dead child of this process: os.kill(pid, 0) succeeds for zombies
        wpid, _ = os.waitpid(pid, os.WNOHANG)
        if wpid == pid:
            return False
    except (ChildProcessError, OSError):
        pass
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def _parse_pid_text(text: str) -> int:
    """Parse a ``service.pid`` payload in either supported format.

    F2 remediation: the pid-file writer changed between plain ``<pid>\\n``
    (current service.py / detach.py) and JSON ``{"pid": ..., ...}`` (older
    service.py) on the parallel core branch. Readers on this branch accept
    BOTH so the two branches interoperate in either merge order.
    Keep in sync with ``detach._parse_pid_text``.
    """
    s = text.strip()
    if not s:
        raise ValueError("empty pid file")
    try:
        return int(s)
    except ValueError:
        pass
    try:
        obj = json.loads(s)
    except ValueError as exc:
        raise ValueError(f"unrecognized pid file payload: {exc}") from exc
    if isinstance(obj, dict) and "pid" in obj:
        return int(obj["pid"])
    if isinstance(obj, int) and not isinstance(obj, bool):
        return int(obj)
    raise ValueError("pid file JSON must be an object with a 'pid' key")


def _read_pid_file(state_dir: Path) -> int:
    pid_file = Path(state_dir) / "service.pid"
    try:
        return _parse_pid_text(pid_file.read_text())
    except (OSError, ValueError) as exc:
        raise OpsError(f"cannot read service pid from {pid_file}: {exc}") from exc


def _try_read_pid_file(state_dir: Path) -> int | None:
    try:
        return _read_pid_file(state_dir)
    except OpsError:
        return None


def verify_restart(state_dir, timeout: float = 60.0, restart_fn=None, verify_fn=None,
                   root=None, poll: float = 0.2) -> dict:
    """Verified restart. Returns the receipt; ``receipt["checks"]`` says why
    a restart failed. ``restart_fn``/``verify_fn`` are injectable for tests."""
    sd = Path(state_dir)
    root = Path(root) if root else default_root()
    old_pid = _read_pid_file(sd)
    if not _pid_alive(old_pid):
        raise OpsError(f"service pid {old_pid} from {sd / 'service.pid'} is not alive")
    hb = sd / "heartbeat"
    hb_before = hb.stat().st_mtime if hb.exists() else 0.0
    mode = _read_mode_marker(sd) or pick_mode("auto")
    if mode == "launchd":
        restart_command = f"launchctl kickstart -k {launchd_domain()}/{PLIST_LABEL}"
    else:
        restart_command = f"kill -TERM {old_pid} && python3 orchestration/org/detach.py start --state-dir {sd}"

    restart_fn = restart_fn or (lambda: _default_restart(sd, root, mode, old_pid))
    verify_fn = verify_fn or (lambda: _default_verify(root, sd))

    restart_fn()
    deadline = time.monotonic() + timeout
    new_pid = old_pid
    while time.monotonic() < deadline:
        p = _try_read_pid_file(sd)
        if p and p != old_pid and _pid_alive(p):
            new_pid = p
            if hb.exists() and hb.stat().st_mtime > hb_before:
                break
        time.sleep(poll)
    p = _try_read_pid_file(sd)
    if p is not None:
        new_pid = p

    hb_ok = False
    if hb.exists():
        age = time.time() - hb.stat().st_mtime
        hb_ok = hb.stat().st_mtime > hb_before and age <= 60.0
    ok_report, report = verify_fn()
    checks = {
        "new_pid_differs": new_pid != old_pid,
        "new_pid_alive": _pid_alive(new_pid),
        "heartbeat_refreshed_within_60s": hb_ok,
        "service_verify_ok": bool(ok_report),
    }
    receipt = {
        "old_pid": old_pid,
        "new_pid": new_pid,
        "restart_command": restart_command,
        "mode": mode,
        "verified_at": utcnow(),
        "checks": checks,
        "verify_report": report,
        "ok": all(checks.values()),
    }
    return receipt


def cmd_verify_restart(args, state_dir) -> int:
    sd = Path(args.state_dir) if args.state_dir else Path(state_dir)
    root = Path(args.root) if args.root else default_root()
    receipt = verify_restart(sd, timeout=args.timeout, root=root)
    _emit(receipt)
    if not receipt["ok"]:
        sys.stderr.write(f"verify-restart FAILED: {json.dumps(receipt['checks'])}\n")
        return 3
    return 0


# --------------------------------------------------------------------------
# adopt
# --------------------------------------------------------------------------

def _git_branch(workdir: str | None) -> str | None:
    if not workdir or not Path(workdir).is_dir():
        return None
    try:
        out = subprocess.check_output(
            ["git", "-C", workdir, "rev-parse", "--abbrev-ref", "HEAD"],
            text=True, stderr=subprocess.DEVNULL,
        ).strip()
        return out or None
    except (OSError, subprocess.CalledProcessError):
        return None


def _worktree_branches(root: Path) -> list[tuple[str, str]]:
    """[(worktree_path, branch)] for every workforce/* branch worktree."""
    try:
        out = subprocess.check_output(
            ["git", "-C", str(root), "worktree", "list", "--porcelain"],
            text=True, stderr=subprocess.DEVNULL,
        )
    except (OSError, subprocess.CalledProcessError):
        return []
    result = []
    path = None
    for line in out.splitlines():
        if line.startswith("worktree "):
            path = line[len("worktree "):]
        elif line.startswith("branch refs/heads/"):
            branch = line[len("branch refs/heads/"):]
            if path and branch.startswith("workforce/"):
                result.append((path, branch))
            path = None
    return result


def _sanitize(name: str) -> str:
    out = "".join(c if (c.isalnum() and c.islower()) or c == "-" else "-" for c in name)
    return out.strip("-") or "x"


def _get_task_safe(store, state_dir, task_id):
    try:
        return store.get_task(state_dir, task_id)
    except Exception:
        return None


def _connect_store(store, state_dir):
    """Call store.connect(state_dir) when the store exposes it."""
    connect = getattr(store, "connect", None)
    if callable(connect):
        connect(state_dir)
    return store


def cmd_adopt(args, state_dir) -> int:
    root = Path(args.root) if args.root else default_root()
    sd = Path(args.state_dir) if args.state_dir else Path(state_dir)
    pattern = args.jobs_glob or str(root / "artifacts" / "orchestration" / "*" / "state.json")
    if not os.path.isabs(pattern):
        pattern = str(root / pattern)

    store = None if args.dry_run else _connect_store(get_store(), sd)
    adopted, skipped = [], []
    adopted_ids: set[str] = set()
    adopted_branches: set[str] = set()

    for state_path in sorted(globmod.glob(pattern)):
        job_dir = Path(state_path).parent
        job_name = job_dir.name
        task_id = f"adopted-{job_name}"
        try:
            st = json.loads(Path(state_path).read_text())
        except (OSError, ValueError) as exc:
            skipped.append({"id": task_id, "job_dir": str(job_dir), "reason": f"unreadable state.json: {exc}"})
            continue
        workdir = st.get("workdir")
        branch = _git_branch(workdir)
        supervisor_pid = (st.get("pids") or {}).get("supervisor")
        src_status = st.get("status")
        mapped = ADOPT_STATUS_MAP.get(src_status, "awaiting_review")

        if store is not None:
            existing = _get_task_safe(store, sd, task_id)
            if existing is not None:
                skipped.append({"id": task_id, "job_dir": str(job_dir), "reason": "already adopted",
                                "status": existing.get("status") if isinstance(existing, dict) else None})
                adopted_ids.add(task_id)
                if isinstance(existing, dict):
                    cfg = existing.get("config") or {}
                    if cfg.get("branch"):
                        adopted_branches.add(cfg["branch"])
                continue

        config = {
            "adopted": True,
            "job_dir": str(job_dir),
            "session_id": st.get("session_id"),
            "supervisor_pid": supervisor_pid,
            "worktree": workdir,
            "branch": branch,
        }
        brief = job_dir / "brief.txt"
        brief_sha = st.get("brief_sha256") or st.get("prompt_sha256")
        if store is not None:
            store.enqueue_task(
                sd, id=task_id, kind="adopted", name=st.get("task") or job_name,
                brief_path=str(brief) if brief.is_file() else None,
                brief_sha256=brief_sha,
                worktree=workdir, branch=branch, base_commit=st.get("base"),
                config=config, created_by="ops-adopt",
            )
            store.update_task(sd, task_id, status=mapped)
            note = None
            if mapped in ("failed", "blocked"):
                note = f"adopted from live job status {src_status!r} -> {mapped} (poll-only, never re-dispatched)"
            elif src_status not in ADOPT_STATUS_MAP:
                note = f"unrecognized live status {src_status!r} mapped to {mapped} (poll-only)"
            if note:
                store.record_receipt(sd, task_id, {
                    "type": "adoption", "note": note, "source_status": src_status,
                    "job_dir": str(job_dir), "adopted_at": utcnow(),
                })
            if mapped == "running":
                # The live supervisor still owns the process; the queue must
                # not hold a claim on a poll-only adopted task.
                task = _get_task_safe(store, sd, task_id)
                if isinstance(task, dict) and (task.get("claimed_by") or task.get("claim")):
                    try:
                        store.release_task(sd, task_id)
                    except Exception as exc:
                        store.record_receipt(sd, task_id, {
                            "type": "adoption-warning",
                            "note": f"could not release claim on adopted task: {exc}",
                            "adopted_at": utcnow(),
                        })
        adopted.append({
            "id": task_id, "job_dir": str(job_dir), "source_status": src_status,
            "status": mapped, "session_id": st.get("session_id"),
            "branch": branch, "worktree": workdir,
        })
        adopted_ids.add(task_id)
        if branch:
            adopted_branches.add(branch)

    # worktree scan: register any workforce/* branch not already adopted
    if store is not None:
        for task in store.list_tasks(sd):
            if isinstance(task, dict) and task.get("kind") == "adopted":
                cfg = task.get("config") or {}
                if cfg.get("branch"):
                    adopted_branches.add(cfg["branch"])
                if task.get("id"):
                    adopted_ids.add(task["id"])
    for wt_path, branch in _worktree_branches(root):
        if branch in adopted_branches:
            skipped.append({"id": f"adopted-wt-{_sanitize(branch.split('/', 1)[1])}",
                            "branch": branch, "worktree": wt_path,
                            "reason": "branch already present as an adopted task"})
            continue
        task_id = f"adopted-wt-{_sanitize(branch.split('/', 1)[1])}"
        if task_id in adopted_ids:
            skipped.append({"id": task_id, "branch": branch, "worktree": wt_path, "reason": "id already adopted"})
            continue
        config = {"adopted": True, "worktree": wt_path, "branch": branch,
                  "job_dir": None, "session_id": None, "supervisor_pid": None}
        if store is not None:
            store.enqueue_task(sd, id=task_id, kind="adopted", name=branch,
                               worktree=wt_path, branch=branch, config=config,
                               created_by="ops-adopt")
        adopted.append({"id": task_id, "branch": branch, "worktree": wt_path,
                        "source_status": "worktree", "status": "ready" if store is not None else "ready (dry-run)"})
        adopted_ids.add(task_id)
        adopted_branches.add(branch)

    _emit({"adopted": adopted, "skipped": skipped,
           "dry_run": bool(args.dry_run), "jobs_glob": pattern, "state_dir": str(sd)})
    return 0


# --------------------------------------------------------------------------
# milestone
# --------------------------------------------------------------------------

def _precondition_fail(msg: str) -> int:
    line = f"precondition failed: {msg}"
    print(line)
    sys.stderr.write(line + "\n")
    return 2


# --------------------------------------------------------------------------
# milestone authority gate (F4): authenticate the reviewer receipt
# --------------------------------------------------------------------------

REVIEW_RECEIPT_PREFIX = "review-"
REVIEW_RECEIPT_SUFFIX = ".receipt.json"


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with Path(path).open("rb") as fh:
        for chunk in iter(lambda: fh.read(65536), b""):
            h.update(chunk)
    return h.hexdigest()


def _string_values(obj) -> set:
    out = set()
    if isinstance(obj, str):
        out.add(obj)
    elif isinstance(obj, dict):
        for v in obj.values():
            out |= _string_values(v)
    elif isinstance(obj, (list, tuple)):
        for v in obj:
            out |= _string_values(v)
    return out


def _task_receipts(store, state_dir, task) -> list:
    """Receipts recorded on a task, via store.list_receipts when available."""
    tid = task.get("id") if isinstance(task, dict) else None
    list_receipts = getattr(store, "list_receipts", None)
    if callable(list_receipts) and tid:
        try:
            rows = list_receipts(state_dir, tid) or []
        except Exception:
            rows = []
        return [r.get("receipt") if isinstance(r, dict) and "receipt" in r else r for r in rows]
    if isinstance(task, dict):
        return task.get("receipts") or []
    return []


def _review_task_receipt_values(store, state_dir) -> set:
    """All string values recorded as receipts on tasks of kind == "review".

    AUTHORITY-GATE INVARIANT (F4): a dispatched worker cannot record receipts
    on review tasks through the normal workflow. service.py calls
    store.record_receipt only from its own loop (dispatch/gate/poll/failure
    paths), and the hidden ``service.py _ops`` plugin surface
    (install/uninstall/verify-restart/adopt/milestone) records receipts only
    on adopted-* tasks it created itself or on the milestone successor --
    which itself requires an already-authenticated reviewer receipt. No
    worker-reachable command appends an arbitrary receipt to a review task,
    so any value found here was recorded by the service/manager.
    """
    values = set()
    for task in store.list_tasks(state_dir):
        if isinstance(task, dict) and task.get("kind") == "review":
            for rec in _task_receipts(store, state_dir, task):
                values |= _string_values(rec)
    return values


def _is_protected_reviewer_path(rpath: Path, root: Path) -> bool:
    """True when rpath is a committed ``<root>/orchestration/organization/review-*.receipt.json``
    (manager-controlled protected location)."""
    try:
        org_dir = Path(os.path.realpath(root / "orchestration" / "organization"))
        rp = Path(os.path.realpath(rpath))
        rp.relative_to(org_dir)
    except (OSError, ValueError):
        return False
    if rp.parent != org_dir:
        return False
    if not (rp.name.startswith(REVIEW_RECEIPT_PREFIX) and rp.name.endswith(REVIEW_RECEIPT_SUFFIX)):
        return False
    rel = rp.relative_to(Path(os.path.realpath(root)))
    try:
        r = subprocess.run(
            ["git", "-C", str(root), "ls-files", "--error-unmatch", "--", str(rel)],
            capture_output=True, text=True,
        )
    except OSError:
        return False
    return r.returncode == 0


def _git_toplevel(path: Path):
    try:
        out = subprocess.check_output(
            ["git", "-C", str(path), "rev-parse", "--show-toplevel"],
            text=True, stderr=subprocess.DEVNULL,
        ).strip()
    except (OSError, subprocess.CalledProcessError):
        return None
    return Path(out) if out else None


def _task_session_ids(task) -> set:
    ids = set()
    if isinstance(task, dict):
        if task.get("session_id"):
            ids.add(str(task["session_id"]))
        cfg = task.get("config")
        if isinstance(cfg, dict) and cfg.get("session_id"):
            ids.add(str(cfg["session_id"]))
    return ids


def cmd_milestone_write(args, state_dir) -> int:
    sd = Path(args.state_dir) if args.state_dir else Path(state_dir)

    # (0) pin --root to the primary checkout discovered from the state dir, and
    # confine the milestone path to <root>/artifacts/organization/<name>-milestone.json
    # (--out PATH; default bootstrap-milestone.json; standing-manager-milestone.json
    # is the standing-manager variant). No symlink or --root/--out escape.
    primary = _git_toplevel(sd)
    if primary is None:
        return _precondition_fail(
            f"state dir {sd} is not inside a git checkout; cannot pin --root to the primary checkout")
    primary = Path(os.path.realpath(primary))
    if args.root:
        root = Path(os.path.realpath(args.root))
        if root != primary:
            return _precondition_fail(
                f"--root {args.root} is not the primary checkout {primary} "
                f"(git rev-parse --show-toplevel of the state dir {sd})")
    else:
        root = primary
    org_artifacts = root / "artifacts" / "organization"
    org_artifacts_real = Path(os.path.realpath(org_artifacts))
    if args.out:
        out_path = Path(args.out)
        if not out_path.is_absolute():
            out_path = Path.cwd() / out_path
        resolved = Path(os.path.realpath(out_path))
        if resolved.parent != org_artifacts_real or not resolved.name.endswith("-milestone.json"):
            return _precondition_fail(
                f"--out {args.out} resolves to {resolved}, which is not a *-milestone.json file "
                f"directly under {org_artifacts} (pinned; no escape)")
        milestone_path = resolved
    else:
        milestone_path = org_artifacts / MILESTONE_NAME
        resolved = Path(os.path.realpath(milestone_path))
        if resolved != milestone_path:
            return _precondition_fail(
                f"milestone path {milestone_path} would resolve to {resolved}, outside "
                f"{org_artifacts}/{MILESTONE_NAME}")

    store = _connect_store(get_store(), sd)

    # (i) reviewer receipt: exists, valid JSON, verdict == accept, has reviewer_session_id,
    #     and is AUTHENTICATED -- either a committed review-*.receipt.json under
    #     <root>/orchestration/organization/ (manager-controlled), or its sha256 is
    #     recorded as a receipt on a kind=review task in the queue (see
    #     _review_task_receipt_values for why a worker cannot forge that)
    rpath = Path(args.reviewer)
    if not rpath.is_file():
        return _precondition_fail(f"reviewer receipt file not found: {rpath}")
    try:
        receipt_bytes = rpath.read_bytes()
        receipt = json.loads(receipt_bytes)
    except (OSError, ValueError) as exc:
        return _precondition_fail(f"reviewer receipt {rpath} is not valid JSON: {exc}")
    if not isinstance(receipt, dict) or receipt.get("verdict") != "accept":
        verdict = receipt.get("verdict") if isinstance(receipt, dict) else None
        return _precondition_fail(f"reviewer receipt verdict is {verdict!r}, expected 'accept' ({rpath})")
    reviewer_session_id = receipt.get("reviewer_session_id")
    if not reviewer_session_id:
        return _precondition_fail(f"reviewer receipt {rpath} has no reviewer_session_id")
    receipt_sha256 = _sha256_file(rpath)
    authenticated = _is_protected_reviewer_path(rpath, root) or \
        receipt_sha256 in _review_task_receipt_values(store, sd)
    if not authenticated:
        return _precondition_fail(
            f"reviewer receipt {rpath} (sha256 {receipt_sha256}) is not authenticated: it is neither a "
            f"committed review-*.receipt.json under {root}/orchestration/organization/ nor recorded "
            f"(sha256) as a receipt on a review task in the queue at {sd}")

    # (ii) successor task exists and is in an acceptable status
    successor = _get_task_safe(store, sd, args.successor)
    if successor is None:
        return _precondition_fail(f"successor task {args.successor!r} not found in queue at {sd}")
    succ_status = successor.get("status") if isinstance(successor, dict) else None
    if succ_status not in SUCCESSOR_STATUSES:
        return _precondition_fail(
            f"successor task {args.successor!r} status {succ_status!r} not in {sorted(SUCCESSOR_STATUSES)}")
    # R1 (review #2 condition): milestone receipts may only be recorded on
    # non-review tasks, otherwise the receipt write itself could plant a value
    # on a kind=review task that later authenticates a forged receipt.
    succ_kind = successor.get("kind") if isinstance(successor, dict) else None
    if succ_kind == "review":
        return _precondition_fail(
            f"successor task {args.successor!r} is a review task; milestone receipts are only "
            "recorded on non-review successor tasks (review #2 condition R1)")

    # (iii) reviewer independence: reviewer_session_id must differ from every session id
    #      recorded on the candidate and successor tasks (no self-approval)
    candidate = _get_task_safe(store, sd, args.candidate) if args.candidate else None
    if args.candidate and candidate is None:
        return _precondition_fail(f"candidate task {args.candidate!r} not found in queue at {sd}")
    forbidden = _task_session_ids(candidate) | _task_session_ids(successor)
    if args.candidate_session:
        forbidden.add(str(args.candidate_session))
    if str(reviewer_session_id) in forbidden:
        return _precondition_fail(
            f"reviewer_session_id {reviewer_session_id!r} matches a session id recorded on the "
            f"candidate/successor task (self-approval rejected)")

    # (iv) service identity matches service.pid liveness (pid file read in either
    #      plain or JSON format -- F2 interop)
    try:
        pid = _read_pid_file(sd)
    except OpsError as exc:
        return _precondition_fail(str(exc))
    if not _pid_alive(pid):
        return _precondition_fail(f"service pid {pid} from {sd / 'service.pid'} is not alive")
    if str(args.service_identity).strip() != str(pid):
        return _precondition_fail(
            f"service identity mismatch: --service-identity {args.service_identity!r} != service.pid {pid}")

    doc = {
        "status": args.status,
        "branch": args.branch,
        "commit": args.commit,
        "packet": args.packet,
        "verification_command": args.verify_cmd,
        "service_identity": str(args.service_identity),
        "successor_task_id": args.successor,
        "reviewer_receipt": str(rpath),
        "reviewer_receipt_sha256": receipt_sha256,
        "reviewer_session_id": reviewer_session_id,
        "limitations": args.limitations or "",
        "strategic_decisions": args.decisions or "",
        "written_at": utcnow(),
        "schema_version": 1,
    }
    if args.candidate:
        doc["candidate_task_id"] = args.candidate
    _write_file_atomic(milestone_path, (json.dumps(doc, indent=2) + "\n").encode(), mode=0o600)

    store.record_receipt(sd, args.successor, {
        "type": "milestone",
        "milestone_path": str(milestone_path),
        "status": args.status,
        "branch": args.branch,
        "commit": args.commit,
        "reviewer_session_id": reviewer_session_id,
        "written_at": doc["written_at"],
    })
    _emit({"written": str(milestone_path), "milestone": doc})
    return 0


# --------------------------------------------------------------------------
# CLI
# --------------------------------------------------------------------------

def build_parser() -> argparse.ArgumentParser:
    p = argparse.ArgumentParser(prog="ops", description=__doc__)
    sub = p.add_subparsers(dest="cmd", required=True)

    def common(sp):
        sp.add_argument("--state-dir", default=None, help="override the state dir passed by service.py")
        sp.add_argument("--root", default=None, help="override the repository root (testing)")

    sp = sub.add_parser("install", help="render the launchd plist and start the supervised service")
    common(sp)
    sp.add_argument("--plist-dir", default=None, help="override ~/Library/LaunchAgents (tests)")
    sp.add_argument("--mode", choices=["auto", "launchd", "detached"], default="auto")
    sp.add_argument("--dry-run", action="store_true")
    sp.set_defaults(func=cmd_install)

    sp = sub.add_parser("uninstall", help="bootout the agent and remove the plist")
    common(sp)
    sp.add_argument("--plist-dir", default=None)
    sp.add_argument("--mode", choices=["auto", "launchd", "detached"], default=None)
    sp.add_argument("--dry-run", action="store_true")
    sp.set_defaults(func=cmd_uninstall)

    sp = sub.add_parser("verify-restart", help="verified restart command; prints a JSON receipt")
    common(sp)
    sp.add_argument("--timeout", type=float, default=60.0)
    sp.set_defaults(func=cmd_verify_restart)

    sp = sub.add_parser("adopt", help="adopt live jobs/worktrees into the durable queue")
    common(sp)
    sp.add_argument("--jobs-glob", default=None,
                    help="glob for job state.json files (default <root>/artifacts/orchestration/*/state.json)")
    sp.add_argument("--dry-run", action="store_true")
    sp.set_defaults(func=cmd_adopt)

    sp = sub.add_parser("milestone", help="milestone receipt writer")
    msub = sp.add_subparsers(dest="mcmd", required=True)
    sp = msub.add_parser("write", help="write a milestone receipt under artifacts/organization/")
    common(sp)
    sp.add_argument("--out", default=None,
                    help="milestone output path; must resolve to a *-milestone.json file directly "
                         "under <root>/artifacts/organization/ (default: bootstrap-milestone.json; "
                         "use standing-manager-milestone.json for the standing-manager milestone)")
    sp.add_argument("--status", required=True)
    sp.add_argument("--branch", required=True)
    sp.add_argument("--commit", required=True)
    sp.add_argument("--packet", required=True)
    sp.add_argument("--verify-cmd", required=True)
    sp.add_argument("--service-identity", required=True)
    sp.add_argument("--successor", required=True)
    sp.add_argument("--reviewer", required=True)
    sp.add_argument("--candidate", default=None,
                    help="candidate task id; its recorded session ids must differ from reviewer_session_id")
    sp.add_argument("--candidate-session", default=None,
                    help="explicit candidate session id; must differ from reviewer_session_id")
    sp.add_argument("--limitations", default=None)
    sp.add_argument("--decisions", default=None)
    sp.set_defaults(func=cmd_milestone_write)
    return p


def _extract_state_dir(argv: list[str], state_dir):
    """Allow `python3 ops.py --state-dir D <cmd>`: pull --state-dir out of argv."""
    argv = list(argv)
    if state_dir is not None:
        return argv, state_dir
    for i, a in enumerate(argv):
        if a == "--state-dir" and i + 1 < len(argv):
            return argv[:i] + argv[i + 2:], argv[i + 1]
        if a.startswith("--state-dir="):
            return argv[:i] + argv[i + 1:], a.split("=", 1)[1]
    return argv, state_dir or str(default_state_dir())


def main(argv, state_dir=None) -> int:
    argv, state_dir = _extract_state_dir(list(argv or []), state_dir)
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return args.func(args, state_dir)
    except OpsError as exc:
        sys.stderr.write(f"ops error: {exc}\n")
        return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
