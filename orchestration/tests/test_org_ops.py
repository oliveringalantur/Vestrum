"""Tests for the organization ops layer (orchestration/org/ops.py, detach.py).

Run from the repository root:

    python3 orchestration/tests/test_org_ops.py

All tests use temporary directories only. The real service is never started
and nothing is written to ~/Library/LaunchAgents.

Store interaction: the tests use the real ``orchestration/org/store.py`` when
it is importable (branch workforce/org-core may land in parallel). When it is
absent, store-dependent cases run against an in-test stub that implements the
documented store contract exactly (SCHEMA_VERSION=1, connect, idempotent
enqueue_task by explicit id, ready/blocked status from deps, get_task,
list_tasks, update_task, claim_task, release_task, record_receipt); the output
says loudly which mode was used.
"""
from __future__ import annotations

import contextlib
import hashlib
import importlib
import io
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
import time
import uuid

REPO_ROOT = Path(__file__).resolve().parents[2]
ORG_DIR = REPO_ROOT / "orchestration" / "org"
for p in (str(REPO_ROOT), str(ORG_DIR)):
    if p not in sys.path:
        sys.path.insert(0, p)

import detach  # noqa: E402
import ops  # noqa: E402

# ---------------------------------------------------------------------------
# store: real module if importable, else a contract stub
# ---------------------------------------------------------------------------

TERMINAL_GOOD = {"accepted", "integrated", "archived"}


class ContractStubStore:
    """Minimal implementation of the documented store contract (see task
    handoff). Used ONLY when orchestration/org/store.py is not importable."""

    SCHEMA_VERSION = 1

    def __init__(self):
        self.tasks: dict[str, dict] = {}
        self.receipts: dict[str, list] = {}

    def connect(self, state_dir):
        Path(state_dir).mkdir(parents=True, exist_ok=True)
        return self

    def enqueue_task(self, state_dir, *, id=None, kind, name, brief_path=None,
                     brief_sha256=None, worktree=None, branch=None, base_commit=None,
                     depends_on=(), priority=100, config=None, created_by="service"):
        self.connect(state_dir)
        if id is None:
            id = uuid.uuid4().hex
        if id in self.tasks:
            return self.tasks[id]  # idempotent by explicit id
        deps = list(depends_on or ())
        deps_ok = all(self.tasks.get(d, {}).get("status") in TERMINAL_GOOD for d in deps)
        task = {
            "id": id, "kind": kind, "name": name, "brief_path": brief_path,
            "brief_sha256": brief_sha256, "worktree": worktree, "branch": branch,
            "base_commit": base_commit, "depends_on": deps, "priority": priority,
            "config": dict(config or {}), "created_by": created_by,
            "status": "ready" if deps_ok else "blocked",
            "created_at": "stub", "claimed_by": None,
        }
        self.tasks[id] = task
        return task

    def get_task(self, state_dir, task_id):
        return self.tasks.get(task_id)

    def list_tasks(self, state_dir, status=None):
        tasks = list(self.tasks.values())
        if status is not None:
            tasks = [t for t in tasks if t.get("status") == status]
        return tasks

    def update_task(self, state_dir, task_id, **fields):
        if task_id not in self.tasks:
            raise KeyError(task_id)
        self.tasks[task_id].update(fields)
        return self.tasks[task_id]

    def claim_task(self, state_dir, task_id, **kw):
        self.tasks[task_id]["claimed_by"] = kw.get("claimed_by", "stub")
        return self.tasks[task_id]

    def release_task(self, state_dir, task_id, **kw):
        if task_id in self.tasks:
            self.tasks[task_id]["claimed_by"] = None
        return self.tasks.get(task_id)

    def record_receipt(self, state_dir, task_id, receipt):
        self.receipts.setdefault(task_id, []).append(receipt)
        return receipt

    def list_receipts(self, state_dir, task_id=None):
        if task_id is None:
            out = []
            for tid, recs in self.receipts.items():
                for i, r in enumerate(recs, 1):
                    out.append({"task_id": tid, "n": i, "receipt": r})
            return out
        return [{"task_id": task_id, "n": i, "receipt": r}
                for i, r in enumerate(self.receipts.get(task_id, []), 1)]


def load_store():
    """Return (module, mode). mode is 'real' or 'stub'."""
    try:
        mod = importlib.import_module("orchestration.org.store")
        return mod, "real"
    except ImportError:
        pass
    try:
        mod = importlib.import_module("store")
        return mod, "real"
    except ImportError:
        return ContractStubStore(), "stub"


STORE, STORE_MODE = load_store()


# ---------------------------------------------------------------------------
# tiny test harness
# ---------------------------------------------------------------------------

RESULTS = []


def check(cond, msg):
    if not cond:
        raise AssertionError(msg)


def run_test(fn):
    name = fn.__name__
    try:
        fn()
        RESULTS.append((name, True, ""))
        print(f"PASS {name}")
    except Exception as exc:  # noqa: BLE001
        RESULTS.append((name, False, f"{type(exc).__name__}: {exc}"))
        print(f"FAIL {name}: {type(exc).__name__}: {exc}")


def tmp():
    return tempfile.TemporaryDirectory(prefix="org-ops-test-")


def run_main(argv, state_dir):
    """Run ops.main capturing stdout; returns (rc, stdout_text)."""
    buf = io.StringIO()
    with contextlib.redirect_stdout(buf):
        rc = ops.main(argv, state_dir)
    return rc, buf.getvalue()


def git_init(path: Path, branch="main") -> None:
    path.mkdir(parents=True, exist_ok=True)
    subprocess.run(["git", "init", "-b", branch, str(path)], check=True,
                   capture_output=True)
    subprocess.run(["git", "-C", str(path), "-c", "user.email=t@t", "-c", "user.name=t",
                    "commit", "--allow-empty", "-m", "init"], check=True, capture_output=True)


SLEEPERS = []


def spawn_sleeper(seconds=120):
    p = subprocess.Popen([sys.executable, "-c", f"import time; time.sleep({seconds})"],
                         stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                         stderr=subprocess.DEVNULL)
    SLEEPERS.append(p)
    return p


def kill_sleepers():
    for p in SLEEPERS:
        if p.poll() is None:
            p.kill()
    for p in SLEEPERS:
        try:
            p.wait(timeout=5)
        except Exception:
            pass
    SLEEPERS.clear()


def task_receipts(task_id):
    lr = getattr(STORE, "list_receipts", None)
    if callable(lr) and CURRENT_STATE_DIR[0]:
        rows = lr(CURRENT_STATE_DIR[0], task_id) or []
        return [r.get("receipt") if isinstance(r, dict) and "receipt" in r else r for r in rows]
    if isinstance(STORE, ContractStubStore):
        return STORE.receipts.get(task_id, [])
    return []


CURRENT_STATE_DIR = [None]


# ---------------------------------------------------------------------------
# tests
# ---------------------------------------------------------------------------

def test_plist_template_renders_and_parses():
    with tmp() as t:
        root = Path(t) / "repo"
        root.mkdir()
        sd = Path(t) / "state"
        # template itself parses as a plist
        tpl = plistlib.loads((ORG_DIR / "ai.vestrum.org.service.plist").read_bytes())
        check(tpl["Label"] == "ai.vestrum.org.service", "template Label")
        raw = ops.render_plist(root, sd).decode()
        for ph in ("__PYTHON__", "__ROOT__", "__STATE_DIR__"):
            check(ph not in raw, f"placeholder {ph} still present after render")
        data = ops.render_plist_dict(root, sd)
        check(data["Label"] == "ai.vestrum.org.service", "Label")
        expected_args = [ops._python(), str(root / "orchestration" / "org" / "service.py"),
                         "run", "--state-dir", str(sd)]
        check(data["ProgramArguments"] == expected_args, f"ProgramArguments {data['ProgramArguments']}")
        check(data["RunAtLoad"] is True, "RunAtLoad")
        check(data["KeepAlive"] is True, "KeepAlive")
        check(data["ThrottleInterval"] == 10, "ThrottleInterval")
        check(data["StandardOutPath"] == str(sd / "logs" / "service.out.log"), "StandardOutPath")
        check(data["StandardErrorPath"] == str(sd / "logs" / "service.err.log"), "StandardErrorPath")
        env = data["EnvironmentVariables"]
        check(env.get("VESTRUM_ORG") == "1", "VESTRUM_ORG=1")
        check("VESTRUM_ORG_CHILD" not in env, "VESTRUM_ORG_CHILD must NOT be in the service plist")
        check(bool(env.get("PATH")), "PATH present")
        # re-serializes through plistlib (valid plist round-trip)
        plistlib.loads(plistlib.dumps(data))


def test_install_dry_run():
    with tmp() as t:
        t = Path(t)
        sd = t / "state"
        pdir = t / "plists"
        rc, out = run_main(["install", "--plist-dir", str(pdir), "--state-dir", str(sd), "--dry-run"], str(sd))
        check(rc == 0, f"install dry-run rc={rc}")
        plan = json.loads(out)
        check(plan["dry_run"] is True and plan["bootstrapped"] is False, "dry-run plan")
        plist_path = pdir / "ai.vestrum.org.service.plist"
        check(plist_path.is_file(), "plist written into --plist-dir override even in dry-run")
        data = plistlib.loads(plist_path.read_bytes())
        check(data["Label"] == "ai.vestrum.org.service", "written plist Label")
        check("__ROOT__" not in plist_path.read_text(), "no placeholders in written plist")
        # dry-run with the DEFAULT plist dir must not write to ~/Library/LaunchAgents
        default_plist = Path.home() / "Library" / "LaunchAgents" / "ai.vestrum.org.service.plist"
        existed_before = default_plist.exists()
        rc, out = run_main(["install", "--state-dir", str(sd), "--dry-run"], str(sd))
        check(rc == 0, "default-dir dry-run rc")
        check(default_plist.exists() == existed_before,
              "dry-run must not write into ~/Library/LaunchAgents")
        if not existed_before:
            check(not default_plist.exists(), "~/Library plist must not exist after dry-run")


def test_uninstall_dry_run_and_remove():
    with tmp() as t:
        t = Path(t)
        sd = t / "state"
        pdir = t / "plists"
        pdir.mkdir()
        plist_path = pdir / "ai.vestrum.org.service.plist"
        plist_path.write_bytes(ops.render_plist(REPO_ROOT, sd))
        (sd).mkdir(parents=True, exist_ok=True)
        (sd / "service-mode").write_text("detached\n")
        rc, out = run_main(["uninstall", "--plist-dir", str(pdir), "--state-dir", str(sd),
                            "--mode", "detached", "--dry-run"], str(sd))
        check(rc == 0, "uninstall dry-run rc")
        check(plist_path.exists(), "dry-run must not remove the plist")
        rc, out = run_main(["uninstall", "--plist-dir", str(pdir), "--state-dir", str(sd),
                            "--mode", "detached"], str(sd))
        check(rc == 0, f"uninstall rc={rc} out={out}")
        check(not plist_path.exists(), "plist removed by uninstall")
        check(not (sd / "service-mode").exists(), "mode marker removed")


def _make_adopt_fixture(t: Path):
    """Build a fake root with a git repo, a workforce/* worktree and job dirs."""
    root = t / "root"
    git_init(root, "main")
    wt = t / "wt-demo"
    subprocess.run(["git", "-C", str(root), "worktree", "add", str(wt), "-b", "workforce/demo"],
                   check=True, capture_output=True)
    wt2 = t / "wt-other"
    subprocess.run(["git", "-C", str(root), "worktree", "add", str(wt2), "-b", "workforce/other"],
                   check=True, capture_output=True)
    jobs = t / "jobs"
    job1 = jobs / "job-one-aaaa"
    job1.mkdir(parents=True)
    (job1 / "brief.txt").write_text("brief one")
    (job1 / "state.json").write_text(json.dumps({
        "task": "job-one", "status": "running", "session_id": "sess-1",
        "workdir": str(wt), "base": "b" * 40, "brief_sha256": "a" * 64,
        "pids": {"supervisor": 4242, "child": 4243},
    }))
    job2 = jobs / "job-two-bbbb"
    job2.mkdir(parents=True)
    (job2 / "state.json").write_text(json.dumps({
        "task": "job-two", "status": "completed", "session_id": "sess-2",
        "workdir": str(t / "does-not-exist"), "base": "c" * 40,
    }))
    job3 = jobs / "job-three-cccc"
    job3.mkdir(parents=True)
    (job3 / "state.json").write_text(json.dumps({
        "task": "job-three", "status": "error", "session_id": "sess-3",
        "workdir": str(root), "base": "d" * 40,
    }))
    return root, jobs, wt, wt2


def test_adopt_idempotent():
    with tmp() as t:
        t = Path(t)
        root, jobs, wt, wt2 = _make_adopt_fixture(t)
        sd = t / "state"
        ops.set_store(STORE)
        if STORE_MODE == "real":
            STORE.connect(sd)
        CURRENT_STATE_DIR[0] = str(sd)
        glob_pat = str(jobs / "*" / "state.json")

        # dry-run first: must not touch the store
        rc, out = run_main(["adopt", "--root", str(root), "--state-dir", str(sd),
                            "--jobs-glob", glob_pat, "--dry-run"], str(sd))
        check(rc == 0, f"adopt dry-run rc={rc}")
        summary = json.loads(out)
        check(summary["dry_run"] is True, "dry-run flag in summary")
        check(len(summary["adopted"]) == 4, f"dry-run would adopt 3 jobs + 1 extra worktree, got {len(summary['adopted'])}")
        n_tasks = len(STORE.list_tasks(sd))
        check(n_tasks == 0, f"dry-run wrote {n_tasks} tasks to the store")

        # first real run
        rc, out = run_main(["adopt", "--root", str(root), "--state-dir", str(sd),
                            "--jobs-glob", glob_pat], str(sd))
        check(rc == 0, f"adopt rc={rc}")
        first = json.loads(out)
        ids1 = sorted(a["id"] for a in first["adopted"])
        check(ids1 == ["adopted-job-one-aaaa", "adopted-job-three-cccc",
                       "adopted-job-two-bbbb", "adopted-wt-other"], f"adopted ids {ids1}")
        skipped_branches = {s.get("branch") for s in first["skipped"]}
        check("workforce/demo" in skipped_branches, "workforce/demo already covered by job-one, skipped")
        by_id = {a["id"]: a for a in first["adopted"]}
        check(by_id["adopted-job-one-aaaa"]["status"] == "running", "running -> running")
        check(by_id["adopted-job-one-aaaa"]["branch"] == "workforce/demo", "branch from git")
        check(by_id["adopted-job-two-bbbb"]["status"] == "awaiting_review", "completed -> awaiting_review")
        check(by_id["adopted-job-three-cccc"]["status"] == "failed", "error -> failed")
        check(by_id["adopted-wt-other"]["branch"] == "workforce/other", "extra worktree branch adopted")
        check(Path(by_id["adopted-wt-other"]["worktree"]).resolve() == wt2.resolve(),
              "worktree path recorded")

        tasks1 = {t_["id"]: t_ for t_ in STORE.list_tasks(sd)}
        check(len(tasks1) == 4, f"4 tasks after first adopt, got {len(tasks1)}")
        for tid, task in tasks1.items():
            check(task.get("kind") == "adopted", f"{tid} kind")
            check((task.get("config") or {}).get("adopted") is True, f"{tid} config.adopted")
        check(tasks1["adopted-job-one-aaaa"]["status"] == "running", "store status running")
        check(tasks1["adopted-job-two-bbbb"]["status"] == "awaiting_review", "store status awaiting_review")
        check(tasks1["adopted-job-three-cccc"]["status"] == "failed", "store status failed")
        cfg1 = tasks1["adopted-job-one-aaaa"]["config"]
        check(cfg1["job_dir"].endswith("job-one-aaaa"), "config.job_dir")
        check(cfg1["session_id"] == "sess-1", "config.session_id")
        check(cfg1["supervisor_pid"] == 4242, "config.supervisor_pid")
        check(cfg1["worktree"] == str(wt), "config.worktree")
        check(cfg1["branch"] == "workforce/demo", "config.branch")
        recs = task_receipts("adopted-job-three-cccc")
        if STORE_MODE == "stub":
            check(any(r.get("type") == "adoption" for r in recs), "failed adoption receipt recorded")

        # second run: identical ids, no duplicates
        rc, out = run_main(["adopt", "--root", str(root), "--state-dir", str(sd),
                            "--jobs-glob", glob_pat], str(sd))
        check(rc == 0, "second adopt rc")
        second = json.loads(out)
        ids2 = sorted(a["id"] for a in second["adopted"])
        check(ids2 == [], f"second adopt must adopt nothing new, got {ids2}")
        check(set(s["id"] for s in second["skipped"]) == set(ids1) | {"adopted-wt-demo"},
              "all previously adopted ids now skipped")
        tasks2 = {t_["id"]: t_ for t_ in STORE.list_tasks(sd)}
        check(set(tasks2) == set(tasks1), "no duplicate tasks after re-adopt")
        check(len(tasks2) == 4, f"still 4 tasks, got {len(tasks2)}")


def _milestone_setup(t: Path):
    """root is a git repo; the state dir lives at <root>/artifacts/organization
    so `milestone write` can pin --root to the primary checkout (F4)."""
    root = t / "root"
    git_init(root, "main")
    sd = root / "artifacts" / "organization"
    sd.mkdir(parents=True)
    ops.set_store(STORE)
    if STORE_MODE == "real":
        STORE.connect(sd)
    CURRENT_STATE_DIR[0] = str(sd)
    STORE.enqueue_task(sd, id="succ-1", kind="task", name="successor",
                       config={"session_id": "succ-sid"}, created_by="test")
    STORE.enqueue_task(sd, id="cand-1", kind="task", name="candidate",
                       config={"session_id": "cand-sid"}, created_by="test")
    STORE.enqueue_task(sd, id="succ-archived", kind="task", name="old",
                       config={}, created_by="test")
    STORE.update_task(sd, "succ-archived", status="archived")
    STORE.enqueue_task(sd, id="rev-1", kind="review", name="review",
                       config={}, created_by="test")
    sleeper = spawn_sleeper()
    (sd / "service.pid").write_text(f"{sleeper.pid}\n")
    reviewer = t / "reviewer.json"
    reviewer.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "rev-sess-1"}))
    # authorize the reviewer receipt: its sha256 recorded as a receipt on the review task
    STORE.record_receipt(sd, "rev-1", {
        "type": "review", "reviewer_session_id": "rev-sess-1",
        "receipt_sha256": hashlib.sha256(reviewer.read_bytes()).hexdigest(),
    })
    return root, sd, sleeper, reviewer


def _milestone_argv(root, sd, reviewer, successor="succ-1", identity=None,
                    candidate=None, candidate_session=None):
    try:
        pid = str(ops._read_pid_file(sd))
    except ops.OpsError:
        pid = (sd / "service.pid").read_text().strip()
    argv = ["milestone", "write", "--root", str(root), "--state-dir", str(sd),
            "--status", "accepted", "--branch", "workforce/org-ops", "--commit", "c" * 40,
            "--packet", "artifacts/organization/packet.md",
            "--verify-cmd", "python3 orchestration/tests/test_org_ops.py",
            "--service-identity", identity or pid, "--successor", successor,
            "--reviewer", str(reviewer),
            "--limitations", "stub evidence", "--decisions", "none yet"]
    if candidate:
        argv += ["--candidate", candidate]
    if candidate_session:
        argv += ["--candidate-session", candidate_session]
    return argv


def test_milestone_preconditions():
    with tmp() as t:
        t = Path(t)
        root, sd, sleeper, reviewer = _milestone_setup(t)
        mpath = root / "artifacts" / "organization" / "bootstrap-milestone.json"
        try:
            # (a) missing reviewer file
            rc, out = run_main(_milestone_argv(root, sd, t / "nope.json"), str(sd))
            check(rc != 0, f"missing reviewer must fail, rc={rc}")
            check(not mpath.exists(), "no milestone file on failure")
            check("precondition failed" in out and "reviewer receipt" in out, "prints missing precondition")

            # (b) invalid JSON
            bad = t / "bad.json"
            bad.write_text("{not json")
            rc, out = run_main(_milestone_argv(root, sd, bad), str(sd))
            check(rc != 0 and not mpath.exists(), "invalid JSON reviewer fails, no file")

            # (c) verdict != accept
            rej = t / "reject.json"
            rej.write_text(json.dumps({"verdict": "reject", "reviewer_session_id": "r"}))
            rc, out = run_main(_milestone_argv(root, sd, rej), str(sd))
            check(rc != 0 and not mpath.exists(), "verdict!=accept fails, no file")
            check("verdict" in out, "verdict precondition printed")

            # (d) accept but no reviewer_session_id
            nosid = t / "nosid.json"
            nosid.write_text(json.dumps({"verdict": "accept"}))
            rc, out = run_main(_milestone_argv(root, sd, nosid), str(sd))
            check(rc != 0 and not mpath.exists(), "missing reviewer_session_id fails, no file")

            # (e) unknown successor
            rc, out = run_main(_milestone_argv(root, sd, reviewer, successor="nope"), str(sd))
            check(rc != 0 and not mpath.exists(), "unknown successor fails, no file")
            check("successor" in out, "successor precondition printed")

            # (f) successor in a disallowed status
            rc, out = run_main(_milestone_argv(root, sd, reviewer, successor="succ-archived"), str(sd))
            check(rc != 0 and not mpath.exists(), "archived successor fails, no file")

            # (g) service identity mismatch
            rc, out = run_main(_milestone_argv(root, sd, reviewer, identity="999999"), str(sd))
            check(rc != 0 and not mpath.exists(), "identity mismatch fails, no file")
            check("identity" in out.lower(), "identity precondition printed")

            # (h) service pid not alive
            dead = spawn_sleeper(1)
            dead.wait()
            (sd / "service.pid").write_text(f"{dead.pid}\n")
            rc, out = run_main(_milestone_argv(root, sd, reviewer), str(sd))
            check(rc != 0 and not mpath.exists(), "dead service pid fails, no file")
            (sd / "service.pid").write_text(f"{sleeper.pid}\n")

            # no tmp leftovers from failed attempts
            leftovers = list((root / "artifacts" / "organization").glob("*.tmp")) \
                if (root / "artifacts" / "organization").exists() else []
            check(not leftovers, f"tmp leftovers: {leftovers}")

            # happy path (store-recorded receipt sha256 on the review task,
            # reviewer session independent of candidate/successor sessions)
            rc, out = run_main(_milestone_argv(root, sd, reviewer, candidate="cand-1"), str(sd))
            check(rc == 0, f"happy path rc={rc} out={out}")
            check(mpath.is_file(), "milestone file written")
            doc = json.loads(mpath.read_text())
            check(doc["status"] == "accepted", "status")
            check(doc["branch"] == "workforce/org-ops", "branch")
            check(doc["commit"] == "c" * 40, "commit")
            check(doc["packet"] == "artifacts/organization/packet.md", "packet")
            check(doc["verification_command"] == "python3 orchestration/tests/test_org_ops.py", "verification_command")
            check(doc["service_identity"] == str(sleeper.pid), "service_identity")
            check(doc["successor_task_id"] == "succ-1", "successor_task_id")
            check(doc["reviewer_receipt"] == str(reviewer), "reviewer_receipt")
            check(doc["reviewer_receipt_sha256"] == hashlib.sha256(reviewer.read_bytes()).hexdigest(),
                  "reviewer_receipt_sha256")
            check(doc["reviewer_session_id"] == "rev-sess-1", "reviewer_session_id")
            check(doc.get("candidate_task_id") == "cand-1", "candidate_task_id")
            check(doc["limitations"] == "stub evidence", "limitations")
            check(doc["strategic_decisions"] == "none yet", "strategic_decisions")
            check(doc["schema_version"] == 1, "schema_version")
            check(doc["written_at"], "written_at")
            mode = mpath.stat().st_mode & 0o777
            check(mode == 0o600, f"milestone mode {oct(mode)} must be 0600")
            recs = task_receipts("succ-1")
            check(any(isinstance(r, dict) and r.get("type") == "milestone" and r.get("commit") == "c" * 40
                      for r in recs),
                  "milestone receipt recorded on successor")
        finally:
            kill_sleepers()


def test_milestone_authority_gate():
    """F4 regression probes: the reviewer receipt must be authenticated (protected
    path or store-recorded sha256 on a review task), the reviewer session must be
    independent of the candidate/successor sessions, and --root must be pinned to
    the primary checkout with no path escape."""
    with tmp() as t:
        t = Path(t)
        root, sd, sleeper, reviewer = _milestone_setup(t)
        mpath = root / "artifacts" / "organization" / "bootstrap-milestone.json"
        try:
            # (1) forged accept receipt NOT recorded in the store -> rc!=0, nothing written
            forged = t / "forged.json"
            forged.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "worker-sid"}))
            rc, out = run_main(_milestone_argv(root, sd, forged), str(sd))
            check(rc != 0, f"forged unrecorded receipt must fail, rc={rc}")
            check(not mpath.exists(), "nothing written for forged receipt")
            check("not authenticated" in out, f"auth message expected, got {out!r}")

            # (2) receipt sha256 recorded on the review task, but reviewer_session_id
            #     equals the candidate task's session id -> rc!=0 (self-approval)
            selfish = t / "selfish.json"
            selfish.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "cand-sid"}))
            STORE.record_receipt(sd, "rev-1", {
                "type": "review", "reviewer_session_id": "cand-sid",
                "receipt_sha256": hashlib.sha256(selfish.read_bytes()).hexdigest(),
            })
            rc, out = run_main(_milestone_argv(root, sd, selfish, candidate="cand-1"), str(sd))
            check(rc != 0 and not mpath.exists(), "self-approval via candidate task session must fail")
            check("self-approval" in out, f"self-approval message expected, got {out!r}")
            # same via explicit --candidate-session
            rc, out = run_main(_milestone_argv(root, sd, reviewer, candidate_session="rev-sess-1"), str(sd))
            check(rc != 0 and not mpath.exists(), "reviewer_session_id == --candidate-session must fail")
            # successor session id is forbidden too
            succself = t / "succself.json"
            succself.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "succ-sid"}))
            STORE.record_receipt(sd, "rev-1", {
                "type": "review", "reviewer_session_id": "succ-sid",
                "receipt_sha256": hashlib.sha256(succself.read_bytes()).hexdigest(),
            })
            rc, out = run_main(_milestone_argv(root, sd, succself), str(sd))
            check(rc != 0 and not mpath.exists(), "reviewer_session_id == successor session id must fail")

            # (3) receipt sha256 recorded on a NON-review task -> rc!=0
            other = t / "other.json"
            other.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "rev-sess-2"}))
            STORE.record_receipt(sd, "cand-1", {
                "type": "note",
                "receipt_sha256": hashlib.sha256(other.read_bytes()).hexdigest(),
            })
            rc, out = run_main(_milestone_argv(root, sd, other), str(sd))
            check(rc != 0 and not mpath.exists(), "receipt recorded on a non-review task must fail")
            check("not authenticated" in out, f"auth message for non-review receipt, got {out!r}")

            # (4) path escape: --root pointing at a different directory
            evil = t / "evil"
            evil.mkdir()
            rc, out = run_main(_milestone_argv(evil, sd, reviewer), str(sd))
            check(rc != 0 and not mpath.exists(), "--root != primary checkout must fail")
            check("primary checkout" in out, f"root pin message expected, got {out!r}")

            # (4b) symlink escape: <root>/artifacts symlinked outside the repo
            root2 = t / "root2"
            git_init(root2, "main")
            sd2 = root2 / "state"
            sd2.mkdir()
            ops.set_store(STORE)
            if STORE_MODE == "real":
                STORE.connect(sd2)
            CURRENT_STATE_DIR[0] = str(sd2)
            STORE.enqueue_task(sd2, id="succ-1", kind="task", name="s", config={}, created_by="test")
            STORE.enqueue_task(sd2, id="rev-1", kind="review", name="r", config={}, created_by="test")
            sleeper2 = spawn_sleeper()
            (sd2 / "service.pid").write_text(f"{sleeper2.pid}\n")
            rev2 = t / "rev2.json"
            rev2.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "rev-sess-9"}))
            STORE.record_receipt(sd2, "rev-1", {
                "type": "review", "reviewer_session_id": "rev-sess-9",
                "receipt_sha256": hashlib.sha256(rev2.read_bytes()).hexdigest(),
            })
            outside = t / "outside-artifacts"
            outside.mkdir()
            (root2 / "artifacts").symlink_to(outside, target_is_directory=True)
            rc, out = run_main(_milestone_argv(root2, sd2, rev2), str(sd2))
            check(rc != 0, f"symlinked artifacts escape must fail, rc={rc}")
            check(not (outside / "organization" / "bootstrap-milestone.json").exists(),
                  "nothing written through the symlink")
            check("resolve" in out, f"escape message expected, got {out!r}")
            CURRENT_STATE_DIR[0] = str(sd)

            # (5) happy path via protected path: committed review-*.receipt.json under
            #     <root>/orchestration/organization/
            org_dir = root / "orchestration" / "organization"
            org_dir.mkdir(parents=True, exist_ok=True)
            prot = org_dir / "review-happy.receipt.json"
            prot.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "rev-sess-3"}))
            subprocess.run(["git", "-C", str(root), "add", "-A"], check=True, capture_output=True)
            subprocess.run(["git", "-C", str(root), "-c", "user.email=t@t", "-c", "user.name=t",
                            "commit", "-m", "add review receipt"], check=True, capture_output=True)
            rc, out = run_main(_milestone_argv(root, sd, prot, candidate="cand-1"), str(sd))
            check(rc == 0, f"protected-path happy path rc={rc} out={out}")
            check(mpath.is_file(), "milestone written via protected-path receipt")
            doc = json.loads(mpath.read_text())
            check(doc["reviewer_session_id"] == "rev-sess-3", "reviewer_session_id from protected receipt")
            check(doc.get("reviewer_receipt_sha256") == hashlib.sha256(prot.read_bytes()).hexdigest(),
                  "receipt sha256 in doc")
            recs = task_receipts("succ-1")
            check(any(isinstance(r, dict) and r.get("type") == "milestone" for r in recs),
                  "milestone receipt on successor")

            # (5b) uncommitted review-*.receipt.json under the protected dir is NOT enough
            mpath.unlink()
            uncommitted = org_dir / "review-uncommitted.receipt.json"
            uncommitted.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "rev-sess-4"}))
            rc, out = run_main(_milestone_argv(root, sd, uncommitted), str(sd))
            check(rc != 0 and not mpath.exists(),
                  "uncommitted file in the protected dir must fail (sha256 not recorded either)")

            # (6) happy path via store-recorded sha256 (receipt file outside the repo)
            rc, out = run_main(_milestone_argv(root, sd, reviewer, candidate="cand-1"), str(sd))
            check(rc == 0, f"store-backed happy path rc={rc} out={out}")
            check(mpath.is_file(), "milestone written via store-recorded receipt")
            check(not list(sd.glob("*.tmp")), "no tmp leftovers")
        finally:
            kill_sleepers()


def test_milestone_r1_review_kind_successor_rejected():
    """Review #2 condition R1: milestone write must refuse a kind=review successor --
    its own receipt write must never be able to plant a value on a review task that
    could later authenticate a forged receipt (probe J chain)."""
    with tmp() as t:
        t = Path(t)
        root, sd, sleeper, reviewer = _milestone_setup(t)
        mpath = root / "artifacts" / "organization" / "bootstrap-milestone.json"
        try:
            # rev-1 is kind=review and in an allowed status; the R1 check must fire
            rc, out = run_main(_milestone_argv(root, sd, reviewer, successor="rev-1"), str(sd))
            check(rc != 0, f"review-kind successor must fail, rc={rc}")
            check(not mpath.exists(), "nothing written for review-kind successor")
            check("review task" in out, f"R1 message expected, got {out!r}")
            check(not task_receipts("rev-1") or all(
                not (isinstance(r, dict) and r.get("type") == "milestone")
                for r in task_receipts("rev-1")), "no milestone receipt recorded on review task")
        finally:
            kill_sleepers()


def test_verify_restart_with_fakes():
    with tmp() as t:
        t = Path(t)
        sd = t / "state"
        sd.mkdir()
        root = t / "root"
        root.mkdir()
        (sd / "service-mode").write_text("detached\n")
        p1 = spawn_sleeper()
        # F2 interop: the pid file may be JSON (older service.py) while the fake
        # restart below writes a plain pid -- verify_restart must read both
        (sd / "service.pid").write_text(json.dumps({"pid": p1.pid, "started_at": "2026-12-06T00:00:00+00:00"}) + "\n")
        hb = sd / "heartbeat"
        hb.write_text("old\n")
        old_mtime = hb.stat().st_mtime
        p2 = spawn_sleeper()
        try:
            def fake_restart():
                p1.kill()
                p1.wait()
                (sd / "service.pid").write_text(f"{p2.pid}\n")
                time.sleep(0.05)
                hb.write_text("new\n")
                return {"restarted": True}

            def fake_verify():
                return True, {"ok": True, "tasks": 0}

            receipt = ops.verify_restart(sd, restart_fn=fake_restart, verify_fn=fake_verify, root=root)
            check(receipt["old_pid"] == p1.pid, "old_pid")
            check(receipt["new_pid"] == p2.pid, "new_pid")
            check(receipt["new_pid"] != receipt["old_pid"], "pids differ")
            check(all(receipt["checks"].values()), f"checks {receipt['checks']}")
            check(receipt["ok"] is True, "receipt ok")
            check("kill" in receipt["restart_command"] or "detach" in receipt["restart_command"],
                  "detached restart command recorded")
            check(hb.stat().st_mtime > old_mtime, "heartbeat refreshed by fake restart")

            # failing restart: pid never changes (short timeout, this is the negative case)
            def no_restart():
                return None
            receipt2 = ops.verify_restart(sd, timeout=2.0, restart_fn=no_restart,
                                          verify_fn=fake_verify, root=root)
            check(receipt2["ok"] is False, "no-change restart must fail")
            check(receipt2["checks"]["new_pid_differs"] is False, "new_pid_differs False")

            # through main() with monkeypatched defaults
            orig_restart, orig_verify = ops._default_restart, ops._default_verify
            ops._default_restart = lambda sd_, root_, mode_, old_pid: fake_restart()
            ops._default_verify = lambda root_, sd_: fake_verify()
            try:
                p3 = spawn_sleeper()
                (sd / "service.pid").write_text(f"{p3.pid}\n")
                hb.write_text("x\n")

                def fake_restart2():
                    p3.kill()
                    p3.wait()
                    p4 = spawn_sleeper()
                    # plain format written by the "new" writer; reader must cope
                    (sd / "service.pid").write_text(f"{p4.pid}\n")
                    hb.write_text("y\n")
                    return {"restarted": True}
                ops._default_restart = lambda sd_, root_, mode_, old_pid: fake_restart2()
                rc, out = run_main(["verify-restart", "--state-dir", str(sd), "--root", str(root)], str(sd))
                check(rc == 0, f"main verify-restart rc={rc} out={out}")
                r = json.loads(out)
                check(r["ok"] is True and r["new_pid"] != r["old_pid"], "main receipt")
            finally:
                ops._default_restart, ops._default_verify = orig_restart, orig_verify
        finally:
            for p in (p1, p2):
                if p.poll() is None:
                    p.kill()
                    p.wait()


def test_pid_file_both_formats():
    """F2: ops._read_pid_file and detach.read_pid accept BOTH plain '<pid>' and
    JSON {"pid": ...} service.pid payloads (either merge order of the branches)."""
    with tmp() as t:
        sd = Path(t) / "state"
        sd.mkdir()
        p = spawn_sleeper()
        try:
            payloads = [
                f"{p.pid}\n",
                f"{p.pid}",
                json.dumps({"pid": p.pid, "started_at": "2026-12-06T00:00:00+00:00"}) + "\n",
                json.dumps({"pid": p.pid}),
            ]
            for payload in payloads:
                (sd / "service.pid").write_text(payload)
                check(ops._read_pid_file(sd) == p.pid, f"ops._read_pid_file({payload!r})")
                check(detach.read_pid(sd) == p.pid, f"detach.read_pid({payload!r})")
                st = detach.status(sd)
                check(st["pid"] == p.pid and st["alive"] is True, f"detach.status with {payload!r}: {st}")
            for bad in ("", "not-a-pid\n", "{nope", json.dumps({"nope": 1})):
                (sd / "service.pid").write_text(bad)
                check(detach.read_pid(sd) is None, f"detach.read_pid({bad!r}) must be None")
                try:
                    ops._read_pid_file(sd)
                    check(False, f"ops._read_pid_file({bad!r}) must raise OpsError")
                except ops.OpsError:
                    pass
        finally:
            kill_sleepers()


def test_detach_start_stop():
    with tmp() as t:
        t = Path(t)
        sd = t / "state"
        root = t / "root"
        root.mkdir()
        cmd = [sys.executable, "-c", "import time; time.sleep(120)"]
        result = detach.start(sd, command=cmd, root=root)
        pid = result["pid"]
        pid_file = sd / "service.pid"
        check(pid_file.is_file(), "service.pid written")
        check(int(pid_file.read_text().strip()) == pid, "pid file content")
        check(detach.pid_alive(pid), "detached process alive")
        check((sd / "logs" / "service.out.log").is_file(), "log file created")
        st = detach.status(sd)
        check(st["alive"] is True and st["pid"] == pid, "status")
        rep = detach.stop(sd)
        check(rep["stopped"] is True, f"stop report {rep}")
        check(not detach.pid_alive(pid), "process dead after stop")
        check(not pid_file.exists(), "pid file removed after stop")
        # default service command shape
        sc = detach.service_command(root, sd)
        check(sc[1].endswith(str(Path("orchestration/org/service.py"))), f"service command {sc}")
        check(sc[2:] == ["run", "--state-dir", str(sd)], "service command args")


def test_store_mode_notice():
    print(f"STORE MODE: {STORE_MODE} "
          f"({'real orchestration/org/store.py' if STORE_MODE == 'real' else 'store.py NOT importable; store-dependent tests ran against the in-test ContractStubStore implementing the documented contract'})")
    check(True, "notice")


def main() -> int:
    print(f"python {sys.version.split()[0]}  repo={REPO_ROOT}")
    print(f"store.py importable: {STORE_MODE == 'real'}")
    tests = [
        test_store_mode_notice,
        test_pid_file_both_formats,
        test_plist_template_renders_and_parses,
        test_install_dry_run,
        test_uninstall_dry_run_and_remove,
        test_adopt_idempotent,
        test_milestone_preconditions,
        test_milestone_authority_gate,
        test_verify_restart_with_fakes,
        test_detach_start_stop,
    ]
    for fn in tests:
        try:
            run_test(fn)
        finally:
            kill_sleepers()
    failed = [r for r in RESULTS if not r[1]]
    print(f"\n{len(RESULTS) - len(failed)}/{len(RESULTS)} tests passed"
          + (f"; store mode: {STORE_MODE}" + (" (store.py absent: store cases exercised via contract stub, not skipped)"
             if STORE_MODE == "stub" else " (real store.py)")))
    if failed:
        print("FAILED:")
        for name, _, msg in failed:
            print(f"  {name}: {msg}")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
