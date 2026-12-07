"""Durable local task queue for the Vestrum organization control plane.

Python 3 stdlib only (sqlite3, fcntl-free here, json, hashlib, os, ...).
The queue lives in a single SQLite database (WAL mode) under a state dir:

    <state_dir>/queue.db          task rows + append-only receipts + events (WAL)
    <state_dir>/receipts/         one atomically written JSON file per receipt

Every mutation is transactional and every task row carries created_at /
updated_at UTC ISO timestamps. Receipts are append-only: record_receipt()
never mutates an existing receipt, it appends the next sequence number and
mirrors it to <state_dir>/receipts/<task_id>-<n>.json (tmp + fsync +
os.replace, mode 0600).

The events table (id INTEGER PRIMARY KEY AUTOINCREMENT, ts, type, task_id,
detail JSON) is the actionable log behind the standing manager: every status
transition and every gate/review receipt appends one row (see record_event /
list_events / max_event_id / actionable_tasks). At most one task with
kind="manager" may be non-terminal at any time (enforced in enqueue_task and
claim_task).

The ops layer (orchestration/org/ops.py, owned by a parallel session) and
orchestration/org/service.py both depend on the exact contract below.
"""
import datetime as dt
import json
import os
import re
import sqlite3
import uuid
from pathlib import Path

SCHEMA_VERSION = 1

# All task statuses. "adopted-done" is the terminal status of externally-owned
# (config adopted: true) jobs once their polled job completes.
STATUSES = (
    "queued",
    "blocked",
    "ready",
    "running",
    "gate_running",
    "awaiting_review",
    "accepted",
    "rejected",
    "integrated",
    "failed",
    "archived",
    "adopted-done",
)

# A dependency is satisfied when the depended-on task is in one of these.
# A dependency is satisfied when the dep reached a terminal-good state OR passed
# the deterministic gate (awaiting_review) -- review/remediate tasks start at
# gate-pass, not at acceptance.
DEP_SATISFIED = frozenset({"accepted", "integrated", "archived", "adopted-done", "awaiting_review"})

# Statuses that end a task's lifecycle; a task in one of these is no longer
# active (used for the manager singleton and for actionable computation).
TERMINAL_STATUSES = frozenset({
    "accepted", "rejected", "integrated", "failed", "archived", "adopted-done",
})

# The standing manager task: exactly one task with kind="manager" may be in a
# non-terminal status at any time (enforced in enqueue_task and claim_task).
MANAGER_KIND = "manager"

# Field whitelist for update_task().
TASK_FIELDS = frozenset({
    "kind", "name", "brief_path", "brief_sha256", "worktree", "branch",
    "base_commit", "depends_on", "priority", "config", "status",
    "created_by", "attempts", "consecutive_failures", "next_attempt_at",
    "claimed_by", "lease_expires_at", "job_dir", "supervisor_pid",
    "session_id", "last_error",
})

_SAFE_ID = re.compile(r"[^A-Za-z0-9._-]")


def utcnow():
    return dt.datetime.now(dt.timezone.utc).isoformat()


def parse_ts(value):
    if not value:
        return None
    try:
        return dt.datetime.fromisoformat(value)
    except ValueError:
        return None


def pid_alive(pid):
    """True when a signal-0 probe finds the process (or a foreign owner)."""
    if not pid:
        return False
    try:
        os.kill(int(pid), 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    except (TypeError, ValueError):
        return False
    return True


def _safe_name(task_id):
    return _SAFE_ID.sub("_", str(task_id))


def _row_to_dict(row):
    d = dict(row)
    for key in ("depends_on", "config"):
        if isinstance(d.get(key), str):
            try:
                d[key] = json.loads(d[key])
            except ValueError:
                d[key] = [] if key == "depends_on" else {}
    return d


_TASKS_DDL = """
CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    name TEXT NOT NULL,
    brief_path TEXT,
    brief_sha256 TEXT,
    worktree TEXT,
    branch TEXT,
    base_commit TEXT,
    depends_on TEXT NOT NULL DEFAULT '[]',
    priority INTEGER NOT NULL DEFAULT 100,
    config TEXT NOT NULL DEFAULT '{}',
    status TEXT NOT NULL CHECK (status IN (__STATUSES__)),
    created_by TEXT NOT NULL DEFAULT 'service',
    attempts INTEGER NOT NULL DEFAULT 0,
    consecutive_failures INTEGER NOT NULL DEFAULT 0,
    next_attempt_at TEXT,
    claimed_by INTEGER,
    lease_expires_at TEXT,
    job_dir TEXT,
    supervisor_pid INTEGER,
    session_id TEXT,
    last_error TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL
)
""".replace("__STATUSES__", ",".join(repr(s) for s in STATUSES))

_RECEIPTS_DDL = """
CREATE TABLE IF NOT EXISTS receipts (
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    n INTEGER NOT NULL,
    created_at TEXT NOT NULL,
    receipt TEXT NOT NULL,
    PRIMARY KEY (task_id, n)
)
"""

# Append-only event log. Every status transition (including claim/release and
# enqueue) and every gate/review receipt appends exactly one row here; the
# service computes queue actionability from events, never on a timer.
_EVENTS_DDL = """
CREATE TABLE IF NOT EXISTS events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    ts TEXT NOT NULL,
    type TEXT NOT NULL,
    task_id TEXT,
    detail TEXT NOT NULL DEFAULT '{}'
)
"""


def _record_event_conn(conn, type, task_id=None, detail=None):
    """Insert one event row inside the caller's transaction; returns the id."""
    cur = conn.execute(
        "INSERT INTO events (ts, type, task_id, detail) VALUES (?,?,?,?)",
        (utcnow(), str(type), task_id, json.dumps(detail or {}, sort_keys=True)),
    )
    return int(cur.lastrowid)


def _event_row_to_dict(row):
    d = dict(row)
    try:
        d["detail"] = json.loads(d["detail"])
    except (ValueError, TypeError):
        d["detail"] = {}
    return d


def connect(state_dir):
    """Open (creating if needed) the queue DB under state_dir.

    Creates state_dir with mode 0700, the receipts dir (0700) and queue.db
    in WAL mode with foreign keys on; the schema is migrated idempotently.
    """
    sd = Path(state_dir)
    sd.mkdir(parents=True, exist_ok=True)
    try:
        os.chmod(sd, 0o700)
    except OSError:
        pass
    receipts = sd / "receipts"
    receipts.mkdir(exist_ok=True)
    try:
        os.chmod(receipts, 0o700)
    except OSError:
        pass
    conn = sqlite3.connect(str(sd / "queue.db"), timeout=30.0, isolation_level=None)
    conn.row_factory = sqlite3.Row
    conn.execute("PRAGMA busy_timeout=30000")
    conn.execute("PRAGMA journal_mode=WAL")
    conn.execute("PRAGMA foreign_keys=ON")
    conn.execute("CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL)")
    conn.execute("BEGIN IMMEDIATE")
    try:
        row = conn.execute("SELECT value FROM meta WHERE key='schema_version'").fetchone()
        if row is None:
            conn.execute("INSERT INTO meta (key, value) VALUES ('schema_version', ?)", (str(SCHEMA_VERSION),))
        else:
            existing = int(row["value"])
            if existing > SCHEMA_VERSION:
                conn.execute("ROLLBACK")
                conn.close()
                raise RuntimeError(
                    f"queue schema version {existing} is newer than supported {SCHEMA_VERSION}; refusing to open"
                )
            conn.execute("UPDATE meta SET value=? WHERE key='schema_version'", (str(SCHEMA_VERSION),))
        conn.execute(_TASKS_DDL)
        conn.execute(_RECEIPTS_DDL)
        conn.execute(_EVENTS_DDL)
        conn.execute("COMMIT")
    except Exception:
        try:
            conn.execute("ROLLBACK")
        except sqlite3.Error:
            pass
        conn.close()
        raise
    return conn


def enqueue_task(state_dir, *, id=None, kind, name, brief_path=None, brief_sha256=None,
                 worktree=None, branch=None, base_commit=None, depends_on=(), priority=100,
                 config=None, created_by="service"):
    """Insert a task; idempotent on an explicit id (ON CONFLICT DO NOTHING).

    Status is computed as "ready" when every dep is in DEP_SATISFIED
    ({accepted, integrated, archived, adopted-done, awaiting_review}),
    else "blocked".
    Returns the task row as a dict (the existing row on an id conflict).
    """
    task_id = id or f"{kind}-{uuid.uuid4().hex[:12]}"
    deps = list(depends_on or [])
    cfg = config if config is not None else {}
    now = utcnow()
    conn = connect(state_dir)
    try:
        conn.execute("BEGIN IMMEDIATE")
        try:
            row = conn.execute("SELECT * FROM tasks WHERE id=?", (task_id,)).fetchone()
            if row is not None:
                conn.execute("COMMIT")
                return _row_to_dict(row)
            satisfied = True
            if deps:
                marks = ",".join("?" for _ in deps)
                rows = conn.execute(f"SELECT id, status FROM tasks WHERE id IN ({marks})", deps).fetchall()
                status_by_id = {r["id"]: r["status"] for r in rows}
                satisfied = all(status_by_id.get(d) in DEP_SATISFIED for d in deps)
            status = "ready" if satisfied else "blocked"
            if kind == MANAGER_KIND:
                # Manager singleton: reject a second ACTIVE manager task. A
                # manager row in a terminal status does not block (the service
                # may revive the standing manager after a failure cap).
                marks = ",".join(repr(s) for s in sorted(TERMINAL_STATUSES))
                other = conn.execute(
                    f"SELECT id, status FROM tasks WHERE kind=? AND id<>? AND status NOT IN ({marks})",
                    (MANAGER_KIND, task_id),
                ).fetchone()
                if other is not None:
                    raise ValueError(
                        f"manager singleton: task {other['id']!r} is already an active manager "
                        f"(status {other['status']!r}); at most one non-terminal kind='manager' task may exist"
                    )
            conn.execute(
                "INSERT INTO tasks (id, kind, name, brief_path, brief_sha256, worktree, branch,"
                " base_commit, depends_on, priority, config, status, created_by, attempts,"
                " consecutive_failures, created_at, updated_at)"
                " VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?,0,0,?,?)"
                " ON CONFLICT(id) DO NOTHING",
                (task_id, kind, name, brief_path, brief_sha256, worktree, branch, base_commit,
                 json.dumps(deps), int(priority), json.dumps(cfg), status, created_by, now, now),
            )
            _record_event_conn(conn, "enqueue", task_id, {"kind": kind, "status": status})
            row = conn.execute("SELECT * FROM tasks WHERE id=?", (task_id,)).fetchone()
            conn.execute("COMMIT")
            return _row_to_dict(row)
        except Exception:
            conn.execute("ROLLBACK")
            raise
    finally:
        conn.close()


def get_task(state_dir, task_id):
    conn = connect(state_dir)
    try:
        row = conn.execute("SELECT * FROM tasks WHERE id=?", (task_id,)).fetchone()
        if row is None:
            raise KeyError(f"no such task: {task_id}")
        return _row_to_dict(row)
    finally:
        conn.close()


def list_tasks(state_dir, status=None):
    conn = connect(state_dir)
    try:
        if status is None:
            rows = conn.execute("SELECT * FROM tasks ORDER BY priority ASC, created_at ASC, id ASC").fetchall()
        else:
            rows = conn.execute(
                "SELECT * FROM tasks WHERE status=? ORDER BY priority ASC, created_at ASC, id ASC",
                (status,),
            ).fetchall()
        return [_row_to_dict(r) for r in rows]
    finally:
        conn.close()


def update_task(state_dir, task_id, **fields):
    """Update whitelisted fields in a single transaction; returns the row."""
    if not fields:
        return get_task(state_dir, task_id)
    unknown = set(fields) - TASK_FIELDS
    if unknown:
        raise ValueError(f"update_task: non-whitelisted fields: {sorted(unknown)}")
    if "status" in fields and fields["status"] not in STATUSES:
        raise ValueError(f"update_task: invalid status {fields['status']!r}")
    for key in ("depends_on", "config"):
        if key in fields:
            fields[key] = json.dumps(fields[key])
    cols = list(fields) + ["updated_at"]
    sets = ", ".join(f"{c}=?" for c in cols)
    values = list(fields.values()) + [utcnow()]
    conn = connect(state_dir)
    try:
        conn.execute("BEGIN IMMEDIATE")
        try:
            old = conn.execute("SELECT status FROM tasks WHERE id=?", (task_id,)).fetchone()
            cur = conn.execute(f"UPDATE tasks SET {sets} WHERE id=?", values + [task_id])
            if cur.rowcount == 0:
                raise KeyError(f"no such task: {task_id}")
            if "status" in fields and old is not None and old["status"] != fields["status"]:
                _record_event_conn(conn, "status", task_id,
                                   {"from": old["status"], "to": fields["status"]})
            conn.execute("COMMIT")
        except Exception:
            conn.execute("ROLLBACK")
            raise
        row = conn.execute("SELECT * FROM tasks WHERE id=?", (task_id,)).fetchone()
        return _row_to_dict(row)
    finally:
        conn.close()


def claim_task(state_dir, task_id, owner_pid, lease_seconds):
    """Atomically claim a task.

    Allowed from "ready", or from "running"/"gate_running" when the recorded
    lease has expired or the recorded claim owner pid is dead (stale claim
    after a service restart or host sleep). On success the task becomes
    "running" under owner_pid with a fresh lease. Returns True/False.
    """
    lease_until = dt.datetime.now(dt.timezone.utc) + dt.timedelta(seconds=int(lease_seconds))
    conn = connect(state_dir)
    try:
        conn.execute("BEGIN IMMEDIATE")
        try:
            row = conn.execute(
                "SELECT status, claimed_by, lease_expires_at, kind FROM tasks WHERE id=?", (task_id,)
            ).fetchone()
            if row is None:
                conn.execute("COMMIT")
                return False
            status, claimed_by, lease, kind = (
                row["status"], row["claimed_by"], row["lease_expires_at"], row["kind"],
            )
            ok = status == "ready"
            if not ok and status in ("running", "gate_running"):
                expired = parse_ts(lease) is None or parse_ts(lease) <= dt.datetime.now(dt.timezone.utc)
                if expired or not pid_alive(claimed_by):
                    ok = True
            if ok and kind == MANAGER_KIND:
                # Manager singleton on the claim path too: never two live managers.
                marks = ",".join(repr(s) for s in sorted(TERMINAL_STATUSES))
                other = conn.execute(
                    f"SELECT id FROM tasks WHERE kind=? AND id<>? AND status NOT IN ({marks})",
                    (MANAGER_KIND, task_id),
                ).fetchone()
                if other is not None:
                    ok = False
            if not ok:
                conn.execute("COMMIT")
                return False
            conn.execute(
                "UPDATE tasks SET status='running', claimed_by=?, lease_expires_at=?, updated_at=? WHERE id=?",
                (int(owner_pid), lease_until.isoformat(), utcnow(), task_id),
            )
            _record_event_conn(conn, "status", task_id,
                               {"from": status, "to": "running", "claimed_by": int(owner_pid)})
            conn.execute("COMMIT")
            return True
        except Exception:
            conn.execute("ROLLBACK")
            raise
    finally:
        conn.close()


def release_task(state_dir, task_id, owner_pid):
    """Release a claim held by owner_pid back to "ready". Returns True/False."""
    conn = connect(state_dir)
    try:
        conn.execute("BEGIN IMMEDIATE")
        try:
            row = conn.execute(
                "SELECT status, claimed_by FROM tasks WHERE id=?", (task_id,)
            ).fetchone()
            if row is None:
                conn.execute("COMMIT")
                return False
            if row["claimed_by"] != int(owner_pid) or row["status"] not in ("running", "gate_running"):
                conn.execute("COMMIT")
                return False
            conn.execute(
                "UPDATE tasks SET status='ready', claimed_by=NULL, lease_expires_at=NULL, updated_at=? WHERE id=?",
                (utcnow(), task_id),
            )
            _record_event_conn(conn, "status", task_id,
                               {"from": row["status"], "to": "ready", "released_by": int(owner_pid)})
            conn.execute("COMMIT")
            return True
        except Exception:
            conn.execute("ROLLBACK")
            raise
    finally:
        conn.close()


def record_receipt(state_dir, task_id, receipt):
    """Append a receipt: DB row plus an atomic receipts/<task_id>-<n>.json file.

    Receipts are append-only; existing rows/files are never mutated. The
    file is written tmp + fsync + os.replace with mode 0600. Returns the
    stored receipt record including its sequence number n and file path.
    """
    sd = Path(state_dir)
    conn = connect(sd)
    try:
        conn.execute("BEGIN IMMEDIATE")
        try:
            row = conn.execute(
                "SELECT COALESCE(MAX(n), 0) + 1 AS n FROM receipts WHERE task_id=?", (task_id,)
            ).fetchone()
            n = int(row["n"])
            created_at = utcnow()
            conn.execute(
                "INSERT INTO receipts (task_id, n, created_at, receipt) VALUES (?,?,?,?)",
                (task_id, n, created_at, json.dumps(receipt, sort_keys=True)),
            )
            # Gate/review receipts are queue events too: the service routes
            # completions -> gate results -> review decisions from this log.
            rtype = receipt.get("type") if isinstance(receipt, dict) else None
            if isinstance(rtype, str) and (rtype == "gate" or rtype.startswith("review")):
                detail = {"receipt_type": rtype, "n": n}
                for key in ("verdict", "passed", "reviewed"):
                    if key in receipt:
                        detail[key] = receipt[key]
                _record_event_conn(conn, f"receipt:{rtype}", task_id, detail)
            conn.execute("COMMIT")
        except Exception:
            conn.execute("ROLLBACK")
            raise
    finally:
        conn.close()
    record = {
        "task_id": task_id,
        "n": n,
        "created_at": created_at,
        "receipt": receipt,
    }
    path = sd / "receipts" / f"{_safe_name(task_id)}-{n}.json"
    payload = json.dumps(record, indent=2, sort_keys=True) + "\n"
    tmp = path.with_name(f"{path.name}.{os.getpid()}.tmp")
    fd = os.open(tmp, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    with os.fdopen(fd, "w") as f:
        f.write(payload)
        f.flush()
        os.fsync(f.fileno())
    os.replace(tmp, path)
    os.chmod(path, 0o600)
    record["path"] = str(path)
    return record


def list_receipts(state_dir, task_id=None):
    conn = connect(state_dir)
    try:
        if task_id is None:
            rows = conn.execute("SELECT * FROM receipts ORDER BY task_id, n").fetchall()
        else:
            rows = conn.execute(
                "SELECT * FROM receipts WHERE task_id=? ORDER BY n", (task_id,)
            ).fetchall()
        out = []
        for r in rows:
            d = dict(r)
            try:
                d["receipt"] = json.loads(d["receipt"])
            except ValueError:
                pass
            out.append(d)
        return out
    finally:
        conn.close()


def queue_counts(state_dir):
    conn = connect(state_dir)
    try:
        rows = conn.execute("SELECT status, COUNT(*) AS n FROM tasks GROUP BY status").fetchall()
        return {r["status"]: int(r["n"]) for r in rows}
    finally:
        conn.close()


# ---- events + actionability ------------------------------------------------


def record_event(state_dir, type, task_id=None, detail=None):
    """Append one event row (own transaction). Returns the event dict."""
    conn = connect(state_dir)
    try:
        conn.execute("BEGIN IMMEDIATE")
        try:
            eid = _record_event_conn(conn, type, task_id, detail)
            conn.execute("COMMIT")
        except Exception:
            conn.execute("ROLLBACK")
            raise
    finally:
        conn.close()
    return {"id": eid, "ts": utcnow(), "type": str(type), "task_id": task_id,
            "detail": detail or {}}


def list_events(state_dir, after_id=0, task_id=None):
    """All events with id > after_id (optionally for one task), oldest first."""
    conn = connect(state_dir)
    try:
        if task_id is None:
            rows = conn.execute(
                "SELECT * FROM events WHERE id > ? ORDER BY id ASC", (int(after_id),)
            ).fetchall()
        else:
            rows = conn.execute(
                "SELECT * FROM events WHERE id > ? AND task_id = ? ORDER BY id ASC",
                (int(after_id), task_id),
            ).fetchall()
        return [_event_row_to_dict(r) for r in rows]
    finally:
        conn.close()


def max_event_id(state_dir):
    """Highest event id (0 when the log is empty)."""
    conn = connect(state_dir)
    try:
        row = conn.execute("SELECT COALESCE(MAX(id), 0) AS m FROM events").fetchone()
        return int(row["m"])
    finally:
        conn.close()


def actionable_tasks(state_dir):
    """Tasks the standing manager must look at, computed from the queue.

    A task is actionable when its state is one of:
      - "awaiting_review"   (gate passed; review/integration decision needed)
      - "ready"             (a ready task exists; manager may prioritize/route)
      - "failed" with a durable session id (recovery decision needed)
      - "blocked" with a durable session id (blocked-needing-recovery, e.g.
        an adopted job whose session became unknown after budget exhaustion)
    The standing manager task itself (kind="manager") is NEVER actionable:
    its lifecycle is owned by the service, otherwise the loop would spin.
    """
    out = []
    for task in list_tasks(state_dir):
        if task.get("kind") == MANAGER_KIND:
            continue
        status = task.get("status")
        if status in ("awaiting_review", "ready"):
            out.append(task)
        elif status in ("failed", "blocked") and task.get("session_id"):
            out.append(task)
    return out
