#!/usr/bin/env python3
"""Long-running Vibe job orchestration for a trusted synthetic workspace.

Commands:
  start   NAME BRIEF [--resume SESSION_ID] [budgets...]   launch a detached job
  status  JOB [--json]                                     inspect a job
  resume  JOB [--session UUID] [--brief PATH] [budgets..]  attach another attempt
  cancel  JOB                                              stop a running job

Each job runs under its own directory (default artifacts/orchestration/, which
is git-ignored, so raw logs stay out of git). Every engineering attempt runs
the installed Vibe CLI headless with `--output streaming` (NDJSON on stdout,
kept in events-attempt-N.jsonl), stderr in a separate file and `--output-dir`
per attempt. state.json is rewritten atomically (tmp + fsync + rename) and
records live PID(s), the durable session ID, attempts, timestamps and the
structured outcome.

The start command returns promptly: it spawns a detached supervisor
(start_new_session) which owns the Vibe child in its own session, so a shell
execution timeout killing the caller's process group cannot kill the job.

On time/turn budget exhaustion (Vibe exit 3, outcome turn_limit/deadline) the
supervisor automatically resumes the SAME session ID with a fresh full budget;
there is no cap on budget-exhaustion resumes. Completion, user cancellation
or any non-budget error stop the job. If the session ID is unknown after a
budget exit, the job never restarts from scratch: it reports an actionable
status and preserves the workspace edits. An exclusive flock prevents double
writers on concurrent resume.

Every attempt is pinned to mistral-large-4-0 with high reasoning effort.
Vibe 3.1.4 rejects `--model`/`--thinking` together with `--resume`
("--model only applies to a new session"), so the pin is enforced in two
complementary ways: fresh sessions carry `--model mistral-large-4-0
--thinking high`, and EVERY resume (manual `resume` or automatic
budget-exhaustion continuation) first validates the persisted session in
Vibe's unified session index ($VIBE_HOME/logs/session/unified/.session-index.json).
The validation fails closed: the session must be present, its
metadata.active_model must be exactly mistral-large-4-0 and its
metadata.reasoning_effort exactly high, unambiguous across duplicate index
entries, and the session must not be live elsewhere (index status "running"
or an active lock with a live foreign pid) — a live session is never taken
over. Absent, unreadable or ambiguous data stops the job safely instead of
guessing.

The `--model` CLI flag is still accepted for CLI compatibility, but it must
equal REQUIRED_MODEL: every attempt is pinned to mistral-large-4-0 with high
effort, so any other value is rejected (fail closed) before anything runs.

Session-ID recovery after a silent budget exit is equally strict. The old
approach picked the newest same-cwd entry in the unified index, which can
guess a DIFFERENT session that happens to share the directory (including a
live interactive session in the same worktree — observed on this host).
Recovery now requires positive evidence: exactly one index entry whose cwd
matches the job workdir, created within the job's time window, pinned to
the required model/effort, well-formed UUID and not live. Zero or several
candidates means stop safely in budget_exhausted_session_unknown; nothing is
ever restarted from scratch.

Observed against the installed Vibe 3.1.4: streaming lines are journal
entries with a `sessionId` field; `--output-dir` writes export.json with
{outcome, stop_reason, exit_code, session_id, limits, usage, cost_usd,
vibe_version, ...}; exit 0 = finished, exit 3 = turn_limit/deadline
(resumable via --resume UUID), exit 1 = usage error (e.g. unknown session).
No --max-price/--max-tokens caps are passed; budgets default to 160 turns
and 45 minutes per attempt.
"""
import argparse
import datetime as dt
import fcntl
import hashlib
import json
import os
import re
import shlex
import signal
import subprocess
import sys
import time
import uuid
from pathlib import Path

DEFAULT_TURNS = 160
DEFAULT_SECONDS = 45 * 60  # 45 minutes
REQUIRED_MODEL = "mistral-large-4-0"
REQUIRED_THINKING = "high"
NAME_RE = re.compile(r"[a-z0-9][a-z0-9-]{0,60}")
BUDGET_OUTCOMES = {"turn_limit", "deadline", "interrupted"}
FINISHED_OUTCOMES = {"finished"}
WATCHDOG_GRACE_S = 120


def utcnow():
    return dt.datetime.now(dt.timezone.utc).isoformat()


def open_private(path, mode):
    fd = os.open(path, mode, 0o600)
    return os.fdopen(fd, "ab" if mode & os.O_APPEND else "wb")


def atomic_write_json(path, obj):
    # Unique tmp name: concurrent writers (e.g. a racing double launch) must
    # not share one tmp file; os.replace keeps the swap atomic.
    tmp = path.with_name(f"{path.name}.{os.getpid()}.tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump(obj, f, indent=2)
        f.write("\n")
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)


def load_state(job):
    return json.loads((job / "state.json").read_text())


def save_state(job, state):
    state["updated_at"] = utcnow()
    atomic_write_json(job / "state.json", state)


def pid_alive(pid):
    if not pid:
        return False
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def lock_job(job):
    """Exclusive non-blocking lock; the holder is the single active writer."""
    fd = os.open(job / ".lock", os.O_RDWR | os.O_CREAT, 0o600)
    try:
        fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError:
        os.close(fd)
        return None
    return fd


def valid_uuid(value):
    try:
        uuid.UUID(value)
        return True
    except (ValueError, AttributeError, TypeError):
        return False


def git_root():
    return Path(
        subprocess.check_output(["git", "rev-parse", "--show-toplevel"], text=True).strip()
    )


def tail_session_id(path, offset):
    """Scan new complete NDJSON lines for a sessionId; return (sid, offset)."""
    sid = None
    try:
        with open(path, "rb") as f:
            f.seek(offset)
            data = f.read()
            offset += len(data)
        for line in data.split(b"\n"):
            line = line.strip()
            if not line:
                continue
            try:
                obj = json.loads(line)
            except ValueError:
                continue
            if obj.get("sessionId"):
                sid = obj["sessionId"]
    except FileNotFoundError:
        pass
    return sid, offset


def vibe_home():
    return Path(os.environ.get("VIBE_HOME", Path.home() / ".vibe"))


def session_index_path():
    return vibe_home() / "logs" / "session" / "unified" / ".session-index.json"


def active_lock_path(sid):
    return vibe_home() / "logs" / "session" / "active" / f"{sid}.lock.json"


def load_index_entries():
    """Return the unified session index entries, or None when absent/unreadable.

    None (as opposed to []) means the data is missing or corrupt; callers
    fail closed on it instead of treating it as an empty index.
    """
    try:
        data = json.loads(session_index_path().read_text())
    except FileNotFoundError:
        return None
    except (OSError, ValueError):
        return None
    entries = data.get("entries") if isinstance(data, dict) else None
    return entries if isinstance(entries, list) else None


def entry_sid(e):
    return e.get("session_id") or (e.get("identity") or {}).get("session_id")


def entry_cwd(e):
    meta = e.get("metadata") or {}
    return meta.get("cwd") or meta.get("origin_cwd")


def entry_model(e):
    return (e.get("metadata") or {}).get("active_model")


def entry_effort(e):
    return (e.get("metadata") or {}).get("reasoning_effort")


def entry_created_ms(e):
    return (e.get("session") or {}).get("createdAt") or 0


def entry_status(e):
    return ((e.get("session") or {}).get("status") or {}).get("type")


def session_live_reasons(sid, entries):
    """Positive evidence that a session is live elsewhere.

    An index status of "running" or an active lock naming a live foreign pid
    both count. Anything else is treated as not live (but see
    validate_resume_session for the fail-closed model/effort checks).
    """
    reasons = []
    for e in entries:
        if entry_sid(e) == sid and entry_status(e) == "running":
            reasons.append("session index status is 'running'")
    try:
        lock = json.loads(active_lock_path(sid).read_text())
        pid = lock.get("process_id")
        if pid and pid_alive(pid) and pid != os.getpid():
            reasons.append(f"active lock held by live pid {pid}")
    except FileNotFoundError:
        pass
    except (OSError, ValueError):
        reasons.append("active lock present but unreadable (fail closed)")
    return reasons


def session_dir_evidence(sid):
    """Per-session directory evidence for when the unified index has no entry.

    The index can lag: observed live, a real finished manager session had a
    directory (meta.json + listing-summary.json) but no .session-index.json
    entry, and the index-only check refused its resume. Accept the directory
    ONLY when it positively pins BOTH model and effort; otherwise return None
    (the caller fails closed).
    """
    base = vibe_home() / "logs" / "session" / "unified" / sid
    try:
        meta = json.loads((base / "meta.json").read_text())
        listing = json.loads((base / "listing-summary.json").read_text())
    except (FileNotFoundError, OSError, ValueError):
        return None
    cfg = meta.get("config") or {}
    model = cfg.get("active_model") or cfg.get("model_name")
    lmeta = (listing.get("entry") or {}).get("metadata") or {}
    effort = (lmeta.get("reasoning_effort") or listing.get("reasoning_effort")
              or cfg.get("reasoning_effort"))
    if not model or not effort:
        return None
    return model, effort


def validate_resume_session(sid):
    """Fail-closed validation before ANY resume (manual or automatic).

    Returns (ok, reason, info). The session must be provably present with an
    unambiguous active_model == REQUIRED_MODEL and reasoning_effort ==
    REQUIRED_THINKING — from the unified index, or, when the index has no
    entry for it, from the session's own directory (meta.json +
    listing-summary.json) — and must not be live elsewhere. Absent, unreadable
    or ambiguous data refuses the resume; we never guess and never take over
    another live session.
    """
    if not valid_uuid(sid):
        return False, f"session id {sid!r} is not a UUID", None
    entries = load_index_entries()
    if entries is None:
        return False, (
            f"unified session index absent or unreadable at {session_index_path()}; "
            "refusing to resume (fail closed)"
        ), None
    matches = [e for e in entries if entry_sid(e) == sid]
    if not matches:
        dir_ev = session_dir_evidence(sid)
        if dir_ev is None:
            return False, (
                f"session {sid} is not present in the unified session index and has "
                f"no pinned session directory under "
                f"{vibe_home() / 'logs' / 'session' / 'unified' / sid}; "
                "refusing to resume (fail closed)"
            ), None
        models, efforts = {dir_ev[0]}, {dir_ev[1]}
    else:
        models = {entry_model(e) for e in matches}
        efforts = {entry_effort(e) for e in matches}
    if None in models or len(models) != 1:
        return False, (
            f"session {sid} has absent or ambiguous active_model "
            f"({sorted(str(m) for m in models)}); refusing to resume (fail closed)"
        ), None
    if None in efforts or len(efforts) != 1:
        return False, (
            f"session {sid} has absent or ambiguous reasoning_effort "
            f"({sorted(str(x) for x in efforts)}); refusing to resume (fail closed)"
        ), None
    model = models.pop()
    effort = efforts.pop()
    if model != REQUIRED_MODEL:
        return False, (
            f"session {sid} has active_model {model!r}, but every attempt is pinned "
            f"to {REQUIRED_MODEL!r}; refusing to resume"
        ), None
    if effort != REQUIRED_THINKING:
        return False, (
            f"session {sid} has reasoning_effort {effort!r}, but every attempt is "
            f"pinned to {REQUIRED_THINKING!r}; refusing to resume"
        ), None
    live = session_live_reasons(sid, entries)
    if live:
        return False, (
            f"session {sid} appears live elsewhere ({'; '.join(live)}); "
            "never taking over another live session"
        ), None
    return True, "ok", {"active_model": model, "reasoning_effort": effort}


def recover_session_id(workdir, since_ms):
    """Durable session ID after a silent budget exit — positive evidence only.

    Risk investigated: matching on cwd alone can pick a DIFFERENT session that
    happens to share the directory (e.g. a live interactive session in the
    same worktree). Therefore a candidate must satisfy ALL of: well-formed
    UUID, cwd exactly equal to the job workdir, created within the job's time
    window, active_model/reasoning_effort present and equal to the pinned
    values, and not live. Exactly one candidate is required; zero or several
    means we stop safely (return None) rather than guess.
    """
    entries = load_index_entries()
    if entries is None:
        return None
    candidates = set()
    for e in entries:
        sid = entry_sid(e)
        if not sid or not valid_uuid(sid):
            continue
        if entry_cwd(e) != str(workdir):
            continue
        if entry_created_ms(e) < since_ms - 60000:
            continue
        if entry_model(e) != REQUIRED_MODEL or entry_effort(e) != REQUIRED_THINKING:
            continue
        if session_live_reasons(sid, [e]):
            continue
        candidates.add(sid)
    if len(candidates) == 1:
        return candidates.pop()
    return None


def build_command(vibe, workdir, prompt_file, export_dir, turns, seconds, sid):
    cmd = shlex.split(vibe) + [
        "--trust",
        "--auto-approve",
        "--workdir",
        str(workdir),
        "--output",
        "streaming",
        "--output-dir",
        str(export_dir),
        "--prompt-file",
        str(prompt_file),
        "--max-turns",
        str(turns),
        "--time-limit",
        str(seconds),
    ]
    if sid:
        # Vibe rejects --model/--thinking together with --resume ("only applies
        # to a new session"), so resumed attempts are pinned by fail-closed
        # validation of the persisted session instead (validate_resume_session).
        cmd += ["--resume", sid]
    else:
        cmd += ["--model", REQUIRED_MODEL, "--thinking", REQUIRED_THINKING]
    return cmd


def spawn_supervisor(job, args, resume_sid=None):
    cmd = [
        sys.executable,
        os.path.abspath(__file__),
        "_supervise",
        str(job),
        "--turns",
        str(args.turns),
        "--seconds",
        str(args.seconds),
        "--vibe",
        args.vibe,
        "--workdir",
        str(args.workdir),
        "--poll",
        str(getattr(args, "poll", 0.25)),
    ]
    if args.model:
        cmd += ["--model", args.model]
    if resume_sid:
        cmd += ["--resume", resume_sid]
    log = open_private(job / "supervisor.log", os.O_WRONLY | os.O_CREAT | os.O_APPEND)
    proc = subprocess.Popen(
        cmd,
        stdin=subprocess.DEVNULL,
        stdout=log,
        stderr=subprocess.STDOUT,
        start_new_session=True,  # detached: survives the caller's process group
    )
    log.close()
    return proc.pid


def wait_running(job, timeout=15.0, expect_sup=None):
    """Wait until the supervisor reports a running attempt with live pids.

    With expect_sup, return early as soon as a DIFFERENT supervisor pid is
    recorded, so a double launch that lost the flock race is detected instead
    of being mistaken for success.
    """
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            state = load_state(job)
        except (OSError, ValueError):
            time.sleep(0.1)
            continue
        sup = state.get("pids", {}).get("supervisor")
        if expect_sup and sup and sup != expect_sup:
            return state  # another writer won the lock
        if (
            state.get("status") == "running"
            and state.get("pids", {}).get("child")
            and (expect_sup is None or sup == expect_sup)
        ):
            return state
        if state.get("status") in {"error", "completed", "cancelled", "resume_refused"}:
            return state
        time.sleep(0.1)
    return load_state(job)


def supervise(job, args):
    lock = lock_job(job)
    if lock is None:
        print("another writer holds the job lock; refusing to start", file=sys.stderr)
        return 4
    state = load_state(job)
    if args.resume:
        state["session_id"] = args.resume
        state["resume_of"] = args.resume
    # A fresh supervisor lifecycle starts clean: consume any stale cancel
    # marker from an earlier run so a resume after cancel is not auto-cancelled.
    try:
        os.unlink(job / "cancel")
    except FileNotFoundError:
        pass
    # Drop stale pids from a dead previous supervisor so wait_running can
    # detect which supervisor actually won the lock this time.
    old_sup = state.get("pids", {}).get("supervisor")
    if old_sup and not pid_alive(old_sup):
        state["pids"] = {}
    workdir = Path(args.workdir).resolve()
    job_started_ms = int(time.time() * 1000)
    cancelled = {"flag": False}

    def on_signal(signum, frame):
        cancelled["flag"] = True

    signal.signal(signal.SIGTERM, on_signal)
    signal.signal(signal.SIGINT, on_signal)
    try:
        while True:
            n = len(state.get("attempts", [])) + 1
            events = job / f"events-attempt-{n}.jsonl"
            stderr_log = job / f"stderr-attempt-{n}.log"
            export_dir = job / f"export-attempt-{n}"
            sid = state.get("session_id")
            if sid:
                # Fail closed before ANY resumed attempt (manual or automatic):
                # the persisted session must be pinned to the required
                # model/effort and must not be live elsewhere.
                ok, reason, info = validate_resume_session(sid)
                if not ok:
                    state["status"] = "resume_refused"
                    state["outcome"] = {
                        "status": "resume_refused", "ended_at": utcnow(),
                        "session_id": sid, "reason": reason,
                        "message": (
                            f"resume refused (fail closed): {reason}. "
                            "The job was NOT restarted from scratch and workspace "
                            "edits are preserved. Inspect the unified session index "
                            f"at {session_index_path()}; if the session is genuinely "
                            "on the pinned model with high effort and not live, "
                            "retry `run.py resume <job> --session <UUID>`."
                        ),
                    }
                    save_state(job, state)
                    return 1
            cmd = build_command(
                args.vibe, workdir, job / "brief.txt", export_dir,
                args.turns, args.seconds, sid,
            )
            attempt = {
                "n": n,
                "started_at": utcnow(),
                "command": cmd,
                "model": REQUIRED_MODEL,
                "thinking": REQUIRED_THINKING,
                "events": events.name,
                "stderr": stderr_log.name,
                "export_dir": export_dir.name,
            }
            if sid:
                attempt["session_validation"] = info
            state.setdefault("attempts", []).append(attempt)
            state["status"] = "running"
            state["pids"]["supervisor"] = os.getpid()
            save_state(job, state)
            ev_f = open_private(events, os.O_WRONLY | os.O_CREAT | os.O_TRUNC)
            se_f = open_private(stderr_log, os.O_WRONLY | os.O_CREAT | os.O_TRUNC)
            try:
                child = subprocess.Popen(
                    cmd,
                    stdin=subprocess.DEVNULL,
                    stdout=ev_f,
                    stderr=se_f,
                    cwd=workdir,
                    start_new_session=True,  # own session: immune to caller group kills
                )
            except OSError as exc:
                ev_f.close()
                se_f.close()
                attempt.update(
                    ended_at=utcnow(), exit_code=None, outcome="error",
                    stop_reason=None, error=f"failed to spawn vibe: {exc}",
                )
                state["status"] = "error"
                state["outcome"] = {
                    "status": "error", "ended_at": utcnow(),
                    "error": attempt["error"], "session_id": state.get("session_id"),
                }
                save_state(job, state)
                return 1
            finally:
                ev_f.close()
                se_f.close()
            attempt["pid"] = child.pid
            state["pids"]["child"] = child.pid
            save_state(job, state)

            offset = 0
            term_sent = False
            deadline = time.monotonic() + args.seconds + WATCHDOG_GRACE_S
            while True:
                rc = child.poll()
                found, offset = tail_session_id(events, offset)
                if found and not state.get("session_id"):
                    state["session_id"] = found
                    save_state(job, state)
                if os.path.exists(job / "cancel"):
                    cancelled["flag"] = True
                    if child.poll() is None and not term_sent:
                        term_sent = True
                        try:
                            child.terminate()
                        except ProcessLookupError:
                            pass
                if rc is not None:
                    break
                if time.monotonic() > deadline:
                    child.kill()
                    rc = child.wait()
                    attempt["watchdog"] = True
                    break
                time.sleep(args.poll)
            rc = child.wait()
            found, offset = tail_session_id(events, offset)
            if found and not state.get("session_id"):
                state["session_id"] = found

            export = {}
            export_file = export_dir / "export.json"
            if export_file.exists():
                try:
                    export = json.loads(export_file.read_text())
                except ValueError:
                    export = {}
            outcome = export.get("outcome")
            stop_reason = export.get("stop_reason")
            exit_code = export.get("exit_code")
            if exit_code is None:
                exit_code = rc
            if export.get("session_id"):
                state["session_id"] = export["session_id"]
            attempt.update(
                ended_at=utcnow(),
                exit_code=exit_code,
                outcome=outcome,
                stop_reason=stop_reason,
                export=export_file.name if export_file.exists() else None,
            )
            save_state(job, state)

            if cancelled["flag"]:
                state["status"] = "cancelled"
                state["outcome"] = {
                    "status": "cancelled", "ended_at": utcnow(), "exit_code": exit_code,
                    "outcome": outcome, "session_id": state.get("session_id"),
                    "message": "user cancellation; workspace edits are preserved in the workdir",
                }
                save_state(job, state)
                return 0
            if outcome in FINISHED_OUTCOMES or (exit_code == 0 and outcome not in BUDGET_OUTCOMES and outcome != "usage_error"):
                state["status"] = "completed"
                state["outcome"] = {
                    "status": "completed", "ended_at": utcnow(), "exit_code": exit_code,
                    "outcome": outcome, "stop_reason": stop_reason,
                    "session_id": state.get("session_id"),
                    "attempts": len(state["attempts"]),
                }
                save_state(job, state)
                return 0
            if exit_code == 3 or outcome in BUDGET_OUTCOMES:
                # Budget exhaustion: same session, fresh full budget, no retry cap.
                if not state.get("session_id"):
                    recovered = recover_session_id(workdir, job_started_ms)
                    if recovered:
                        state["session_id"] = recovered
                        state["session_recovered"] = True
                if not state.get("session_id"):
                    state["status"] = "budget_exhausted_session_unknown"
                    state["outcome"] = {
                        "status": "budget_exhausted_session_unknown",
                        "ended_at": utcnow(), "exit_code": exit_code, "outcome": outcome,
                        "session_id": None,
                        "message": (
                            "budget exhausted before a durable session ID was recorded, and "
                            "recovery found no UNAMBIGUOUS same-workdir, pinned, non-live "
                            "candidate in the unified session index (zero or several matches "
                            "stop safely; a same-directory session is never guessed). "
                            "NOT restarting from scratch. Locate the session ID in the "
                            "events-attempt-*.jsonl files, export-attempt-*/export.json or "
                            "the unified session index for this workdir, then run "
                            "`run.py resume <job> --session <UUID>`. Workspace edits are preserved."
                        ),
                    }
                    save_state(job, state)
                    return 0
                save_state(job, state)
                continue  # next attempt resumes state["session_id"] (validated at loop top)
            state["status"] = "error"
            state["outcome"] = {
                "status": "error", "ended_at": utcnow(), "exit_code": exit_code,
                "outcome": outcome, "stop_reason": stop_reason,
                "error": (export.get("error") or {}).get("message") if isinstance(export.get("error"), dict) else export.get("error"),
                "session_id": state.get("session_id"),
                "message": "non-budget error; no automatic resume. Inspect the attempt's "
                           "stderr log and export.json; resume manually with --session if a "
                           "durable session ID exists.",
            }
            save_state(job, state)
            return 1
    finally:
        fcntl.flock(lock, fcntl.LOCK_UN)
        os.close(lock)


def new_job_dir(jobs_root, name):
    fresh = not jobs_root.exists()
    jobs_root.mkdir(parents=True, exist_ok=True)
    if fresh:
        os.chmod(jobs_root, 0o700)
    job = jobs_root / f"{name}-{uuid.uuid4().hex[:12]}"
    job.mkdir(mode=0o700)
    os.chmod(job, 0o700)
    return job


def cmd_start(args):
    if not NAME_RE.fullmatch(args.name):
        parser_error("Use a lowercase task name like 'passage-repair'.")
    if args.turns <= 0 or args.seconds <= 0:
        parser_error("Budgets must be positive (defaults: 160 turns, 2700 seconds).")
    if args.resume and not valid_uuid(args.resume):
        parser_error("--resume must be a session UUID.")
    if args.model and args.model != REQUIRED_MODEL:
        parser_error(f"--model must be {REQUIRED_MODEL!r}; every attempt is pinned to it.")
    if args.resume:
        # Early failure: validate the persisted session BEFORE creating anything.
        ok, reason, _ = validate_resume_session(args.resume)
        if not ok:
            print(f"run.py: error: refusing to start on session {args.resume}: {reason}", file=sys.stderr)
            return 2
    if not args.brief.is_file():
        parser_error(f"brief file not found: {args.brief}")
    root = git_root()
    args.workdir = str(Path(args.workdir).resolve() if args.workdir else root)
    jobs_root = Path(args.jobs_root).resolve() if args.jobs_root else root / "artifacts" / "orchestration"
    job = new_job_dir(jobs_root, args.name)
    brief = args.brief.read_bytes()
    fd = os.open(job / "brief.txt", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "wb") as f:
        f.write(brief)
    state = {
        "version": 1,
        "task": args.name,
        "base": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
        "workdir": args.workdir,
        "brief_sha256": hashlib.sha256(brief).hexdigest(),
        "vibe": args.vibe,
        "model": REQUIRED_MODEL,
        "thinking": REQUIRED_THINKING,
        "budget": {"turns": args.turns, "seconds": args.seconds},
        "resume_of": args.resume,
        "session_id": args.resume,
        "status": "starting",
        "attempts": [],
        "pids": {},
        "created_at": utcnow(),
        "updated_at": utcnow(),
    }
    save_state(job, state)
    sup_pid = spawn_supervisor(job, args, resume_sid=args.resume)
    state = wait_running(job, expect_sup=sup_pid)
    ok = (
        state.get("status") == "running"
        and state.get("pids", {}).get("supervisor") == sup_pid
        and state.get("pids", {}).get("child")
    )
    print(json.dumps({"job": str(job), "supervisor_pid": sup_pid, "status": state.get("status")}))
    return 0 if ok else 1


def status_text(state, job):
    live = {k: pid_alive(v) for k, v in state.get("pids", {}).items()}
    attempts = state.get("attempts", [])
    last = attempts[-1] if attempts else {}
    lines = [
        f"job: {job}",
        f"task: {state.get('task')}  status: {state.get('status')}",
        f"session_id: {state.get('session_id') or 'unknown'}",
        f"attempts: {len(attempts)}  last: exit={last.get('exit_code')} outcome={last.get('outcome')} stop_reason={last.get('stop_reason')}",
        f"pids: {state.get('pids')} live: {live}",
        f"budget per attempt: {state.get('budget')}",
    ]
    status = state.get("status")
    if status == "running":
        lines.append("next: poll `status` again; `resume` is refused while running; stop with `cancel`.")
    elif status == "completed":
        lines.append(f"done. session {state.get('session_id')}; exports under {job}/export-attempt-*/")
    elif status == "error":
        out = state.get("outcome") or {}
        lines.append(f"error: {out.get('error') or out.get('message')}")
        lines.append("no automatic resume happened. Inspect stderr-attempt-*.log and export-attempt-*/export.json.")
        if state.get("session_id"):
            lines.append(f"manual attach: run.py resume {job} --session {state['session_id']}")
    elif status == "budget_exhausted_session_unknown":
        lines.append((state.get("outcome") or {}).get("message", ""))
    elif status == "resume_refused":
        out = state.get("outcome") or {}
        lines.append(f"resume refused (fail closed): {out.get('reason')}")
        lines.append(out.get("message", ""))
    elif status == "cancelled":
        lines.append("cancelled; workspace edits preserved in workdir " + str(state.get("workdir")))
    if status == "running" and not any(live.values()):
        lines.append("warning: recorded pids are dead but status says running; inspect supervisor.log.")
    return "\n".join(lines)


def cmd_status(args):
    job = Path(args.job)
    if not (job / "state.json").exists():
        print(f"no such job: {job}", file=sys.stderr)
        return 2
    state = load_state(job)
    if args.json:
        state["live"] = {k: pid_alive(v) for k, v in state.get("pids", {}).items()}
        print(json.dumps(state, indent=2))
    else:
        print(status_text(state, job))
    return 0


def cmd_resume(args):
    job = Path(args.job)
    if not (job / "state.json").exists():
        print(f"no such job: {job}", file=sys.stderr)
        return 2
    state = load_state(job)
    # Double-writer guard: the supervisor holds an exclusive flock for its life.
    probe = lock_job(job)
    if probe is None or (state.get("pids", {}).get("supervisor") and pid_alive(state["pids"]["supervisor"]) and state.get("status") == "running"):
        print(
            f"job {job} is already running (supervisor pid {state.get('pids', {}).get('supervisor')}); "
            "no second writer started",
            file=sys.stderr,
        )
        if probe is not None:
            fcntl.flock(probe, fcntl.LOCK_UN)
            os.close(probe)
        return 1
    if probe is not None:
        fcntl.flock(probe, fcntl.LOCK_UN)
        os.close(probe)
    sid = args.session or state.get("session_id")
    if args.session and not valid_uuid(args.session):
        parser_error("--session must be a session UUID.")
    if not sid:
        print(
            "refusing to resume: durable session ID is unknown and jobs are never "
            "restarted from scratch. Locate the ID in events-attempt-*.jsonl, "
            "export-attempt-*/export.json or the unified session index for workdir "
            f"{state.get('workdir')}, then run: run.py resume {job} --session <UUID>. "
            "Useful edits are preserved in the workdir.",
            file=sys.stderr,
        )
        return 2
    if args.model and args.model != REQUIRED_MODEL:
        parser_error(f"--model must be {REQUIRED_MODEL!r}; every attempt is pinned to it.")
    # Early failure: fail-closed validation BEFORE spawning a second writer.
    ok, reason, _ = validate_resume_session(sid)
    if not ok:
        print(f"run.py: error: refusing to resume job {job} on session {sid}: {reason}", file=sys.stderr)
        return 2
    if args.turns <= 0 or args.seconds <= 0:
        parser_error("Budgets must be positive.")
    if args.brief:
        if not args.brief.is_file():
            parser_error(f"brief file not found: {args.brief}")
        brief = args.brief.read_bytes()
        fd = os.open(job / "brief.txt", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        with os.fdopen(fd, "wb") as f:
            f.write(brief)
        state["brief_sha256"] = hashlib.sha256(brief).hexdigest()
    state["budget"] = {"turns": args.turns, "seconds": args.seconds}
    state["status"] = "starting"
    # clear stale pids of a dead supervisor so the new one is identifiable
    if state.get("pids", {}).get("supervisor") and not pid_alive(state["pids"]["supervisor"]):
        state["pids"] = {}
    save_state(job, state)
    sup_pid = spawn_supervisor(job, args, resume_sid=sid)
    state = wait_running(job, expect_sup=sup_pid)
    ok = (
        state.get("status") == "running"
        and state.get("pids", {}).get("supervisor") == sup_pid
        and state.get("pids", {}).get("child")
    )
    print(json.dumps({"job": str(job), "supervisor_pid": sup_pid, "session_id": sid, "status": state.get("status")}))
    return 0 if ok else 1


def cmd_cancel(args):
    job = Path(args.job)
    if not (job / "state.json").exists():
        print(f"no such job: {job}", file=sys.stderr)
        return 2
    fd = os.open(job / "cancel", os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    os.close(fd)
    deadline = time.monotonic() + 20
    state = load_state(job)
    while time.monotonic() < deadline:
        state = load_state(job)
        if state.get("status") in {"cancelled", "completed", "error", "resume_refused"}:
            break
        if not pid_alive(state.get("pids", {}).get("supervisor")):
            state["status"] = "cancelled"
            state["outcome"] = {"status": "cancelled", "ended_at": utcnow(), "message": "cancel requested; supervisor no longer alive"}
            save_state(job, state)
            break
        time.sleep(0.2)
    print(status_text(state, job))
    return 0


def parser_error(message):
    print(f"run.py: error: {message}", file=sys.stderr)
    raise SystemExit(2)


def main():
    global parser
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = parser.add_subparsers(dest="command", required=True)

    def common(p, brief=False):
        p.add_argument("--turns", type=int, default=DEFAULT_TURNS, help="assistant turns per attempt (default 160)")
        p.add_argument("--seconds", type=int, default=DEFAULT_SECONDS, help="time budget per attempt in seconds (default 2700 = 45 min)")
        p.add_argument("--vibe", default="vibe", help="Vibe CLI command (default 'vibe'; may be a quoted multi-word command)")
        p.add_argument("--workdir", default=None, help="workspace the job runs in (default: repository root)")
        p.add_argument("--model", default=None,
                       help=f"model alias for new sessions only; must equal {REQUIRED_MODEL} (pinned)")
        p.add_argument("--poll", type=float, default=0.25, help=argparse.SUPPRESS)
        if brief:
            p.add_argument("brief", type=Path, help="task brief file")

    p_start = sub.add_parser("start", help="launch a detached job and return promptly")
    p_start.add_argument("name")
    common(p_start, brief=True)
    p_start.add_argument("--resume", default=None, help="explicit session UUID to continue (e.g. a historical session)")
    p_start.add_argument("--jobs-root", default=None, help="job directory root (default artifacts/orchestration under the git root)")
    p_start.set_defaults(func=cmd_start)

    p_status = sub.add_parser("status", help="show job state, pids, session id and next action")
    p_status.add_argument("job")
    p_status.add_argument("--json", action="store_true")
    p_status.set_defaults(func=cmd_status)

    p_resume = sub.add_parser("resume", help="attach a new attempt to an existing job (same session ID)")
    p_resume.add_argument("job")
    common(p_resume)
    p_resume.add_argument("--session", default=None, help="explicit session UUID (required when the job never recorded one)")
    p_resume.add_argument("--brief", type=Path, default=None, help="optional new brief for the next attempt")
    p_resume.set_defaults(func=cmd_resume)

    p_cancel = sub.add_parser("cancel", help="request user cancellation of a running job")
    p_cancel.add_argument("job")
    p_cancel.set_defaults(func=cmd_cancel)

    p_sup = sub.add_parser("_supervise", help=argparse.SUPPRESS)
    p_sup.add_argument("job")
    common(p_sup)
    p_sup.add_argument("--resume", default=None)
    p_sup.set_defaults(func=None)

    args = parser.parse_args()
    # Job paths may be given relative to the caller's cwd; make them absolute
    # so the detached supervisor and the vibe child (which runs with
    # cwd=workdir) always resolve artifact paths correctly.
    if getattr(args, "job", None):
        args.job = str(Path(args.job).resolve())
    if args.command == "_supervise":
        job = Path(args.job)
        raise SystemExit(supervise(job, args))
    if "workdir" in args and not args.workdir:
        args.workdir = str(git_root())
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
