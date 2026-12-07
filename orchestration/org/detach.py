"""Detached supervisor fallback for the Vestrum organization service.

launchd is the preferred supervisor (KeepAlive at the OS level). When
launchd/launchctl is unavailable or fails, this module starts
``orchestration/org/service.py run`` as a detached session leader:

* ``setsid`` (the util-linux binary when present, otherwise the equivalent
  ``setsid(2)`` via ``Popen(start_new_session=True)``) puts the service in
  its own session with no controlling terminal;
* ``nohup`` (when present) additionally ignores SIGHUP;
* stdin comes from /dev/null, stdout/stderr go to
  ``<state_dir>/logs/service.out.log``;
* the service pid is written to ``<state_dir>/service.pid``.

The fallback is equivalent to the launchd agent minus OS-level KeepAlive:
nothing respawns the service if it exits on its own, so ``ops verify-restart``
(kill + restart) is the supported restart path in detached mode.

CLI:
    python3 orchestration/org/detach.py start --state-dir DIR [--root R] [-- CMD...]
    python3 orchestration/org/detach.py stop  --state-dir DIR
    python3 orchestration/org/detach.py status --state-dir DIR
"""
from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time


def default_root() -> Path:
    """Repository root containing this file (worktree-aware)."""
    try:
        out = subprocess.check_output(
            ["git", "rev-parse", "--show-toplevel"],
            cwd=str(Path(__file__).resolve().parent),
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
        if out:
            return Path(out)
    except (OSError, subprocess.CalledProcessError):
        pass
    return Path(__file__).resolve().parents[2]


def service_command(root: Path, state_dir: Path) -> list[str]:
    python = sys.executable if Path(sys.executable).name.startswith("python") else "python3"
    return [python, str(root / "orchestration" / "org" / "service.py"), "run", "--state-dir", str(state_dir)]


def pid_path(state_dir: Path) -> Path:
    return Path(state_dir) / "service.pid"


def _parse_pid_text(text: str) -> int:
    """Parse a ``service.pid`` payload in either supported format.

    F2 remediation: the pid-file writer changed between plain ``<pid>\\n``
    (this module) and JSON ``{"pid": ..., ...}`` (older service.py) on the
    parallel core branch. Readers accept BOTH so the branches interoperate
    in either merge order. Keep in sync with ``ops._parse_pid_text``.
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


def read_pid(state_dir: Path) -> int | None:
    try:
        return _parse_pid_text(pid_path(state_dir).read_text())
    except (OSError, ValueError):
        return None


def _reap_if_child(pid: int) -> bool:
    """If pid is a dead child of THIS process, reap it and report dead.

    os.kill(pid, 0) succeeds for zombies, so a child we spawned ourselves
    (tests, same-process restarts) must be reaped via waitpid to be seen
    as gone.
    """
    try:
        wpid, _ = os.waitpid(pid, os.WNOHANG)
    except (ChildProcessError, OSError):
        return False
    return wpid == pid


def pid_alive(pid: int | None) -> bool:
    if not pid:
        return False
    if _reap_if_child(pid):
        return False
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def start(state_dir: Path, command: list[str] | None = None, root: Path | None = None) -> dict:
    """Start the service detached. Returns a dict with the pid and log path."""
    state_dir = Path(state_dir)
    root = Path(root) if root else default_root()
    command = list(command) if command else service_command(root, state_dir)
    logs = state_dir / "logs"
    logs.mkdir(parents=True, exist_ok=True)
    state_dir.mkdir(parents=True, exist_ok=True)
    log_path = logs / "service.out.log"

    env = dict(os.environ)
    # The service itself is the org root process: VESTRUM_ORG=1.
    # VESTRUM_ORG_CHILD is set only by service.py for its children.
    env["VESTRUM_ORG"] = "1"
    env.pop("VESTRUM_ORG_CHILD", None)

    setsid_bin = shutil.which("setsid")
    nohup_bin = shutil.which("nohup")
    with log_path.open("ab") as log:
        if setsid_bin:
            # Without start_new_session the child is not a process-group
            # leader, so setsid(1) execs the command directly and Popen.pid
            # is the service pid in a brand-new session.
            argv = [setsid_bin] + ([nohup_bin] if nohup_bin else []) + command
            proc = subprocess.Popen(
                argv, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                env=env, close_fds=True,
            )
        else:
            # No setsid binary (stock macOS): the equivalent setsid(2) is
            # applied by start_new_session=True; nohup adds SIGHUP immunity
            # when available. A new session has no controlling terminal.
            argv = ([nohup_bin] if nohup_bin else []) + command
            proc = subprocess.Popen(
                argv, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
                env=env, close_fds=True, start_new_session=True,
            )

    # The service process writes its own service.pid at startup (service.py run).
    # nohup/wrapper re-exec can change the pid, so prefer the service's own pid
    # file when it appears; fall back to the Popen pid.
    pid_file = pid_path(state_dir)
    try:
        pid_file.unlink()
    except FileNotFoundError:
        pass

    def _alive(p):
        try:
            os.kill(p, 0)
            return True
        except ProcessLookupError:
            return False
        except PermissionError:
            return True

    pid = None
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        try:
            candidate = read_pid(state_dir)
        except Exception:
            candidate = None
        if candidate and _alive(candidate):
            pid = candidate
            break
        if proc.poll() is not None:
            break
        time.sleep(0.1)
    if pid is None:
        pid = proc.pid
        tmp = pid_file.with_suffix(".pid.tmp")
        with tmp.open("w") as fh:
            fh.write(f"{pid}\n")
            fh.flush()
            os.fsync(fh.fileno())
        os.replace(tmp, pid_file)
    return {"pid": pid, "log": str(log_path), "state_dir": str(state_dir), "command": command, "mode": "detached"}


def stop(state_dir: Path, timeout: float = 5.0) -> dict:
    """Stop the detached service recorded in service.pid. Returns a report."""
    state_dir = Path(state_dir)
    pid = read_pid(state_dir)
    if pid is None:
        return {"stopped": False, "reason": "no service.pid", "pid": None}
    if not pid_alive(pid):
        pid_path(state_dir).unlink(missing_ok=True)
        return {"stopped": False, "reason": "pid not alive", "pid": pid}
    os.kill(pid, signal.SIGTERM)
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline and pid_alive(pid):
        time.sleep(0.05)
    if pid_alive(pid):
        try:
            os.kill(pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        # reap a zombie child so the final liveness check sees it gone
        _reap_if_child(pid)
    pid_path(state_dir).unlink(missing_ok=True)
    return {"stopped": True, "pid": pid, "killed": not pid_alive(pid)}


def status(state_dir: Path) -> dict:
    pid = read_pid(state_dir)
    return {"pid": pid, "alive": pid_alive(pid), "pid_file": str(pid_path(state_dir))}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="cmd", required=True)
    for name in ("start", "stop", "status"):
        p = sub.add_parser(name)
        p.add_argument("--state-dir", required=True)
        p.add_argument("--root", default=None)
        if name == "start":
            p.add_argument("command", nargs=argparse.REMAINDER,
                           help="optional command after '--' (default: service.py run)")
    args = parser.parse_args(argv)
    state_dir = Path(args.state_dir)
    if args.cmd == "start":
        cmd = args.command
        if cmd and cmd[0] == "--":
            cmd = cmd[1:]
        result = start(state_dir, command=cmd or None, root=Path(args.root) if args.root else None)
        print(json.dumps(result, indent=2))
        return 0
    if args.cmd == "stop":
        print(json.dumps(stop(state_dir), indent=2))
        return 0
    print(json.dumps(status(state_dir), indent=2))
    return 0


if __name__ == "__main__":
    sys.exit(main())
