#!/usr/bin/env python3
"""Tests for the standing autonomous manager in the org control plane.

Run from the repository root:
    python3 orchestration/tests/test_org_manager.py

All synthetic: tmp dirs, a sandbox git repo (with copies of
orchestration/org/policy.json and the standing manager brief), a fake runner
emulating the live orchestration/run.py CLI contract (FAKE_CALLS jsonl,
FAKE_SCENARIO / FAKE_MANAGER_SCENARIO / FAKE_FAIL_MANAGER) and gate scripts.
No real Vibe CLI, no real queue, no network; VIBE_HOME is redirected.

Covered: (a) implement task completes -> gate -> awaiting_review emits an
actionable event -> the service dispatches the standing manager exactly once;
(b) while the manager runs, another event does NOT dispatch a second manager
(dedup: claim held); (c) after the manager finishes, the next actionable event
resumes it with `--resume <same session id>`; (d) empty/no-actionable queue ->
no manager dispatch and the idle heartbeat gaps grow (no spin); (e) repeated
manager spawn failures -> exponential backoff -> failed at the cap with
attempts <= cap+1 (no storm); (f) integration gate: accept receipt for the
WRONG commit sha -> not integrated + remediate enqueued; accept for the exact
tip + passed gate + clean protected diff -> integrated; (g) merge touching a
protected path -> blocked; (h) escalation in manager memory -> task stays
gated; (i) `milestone write --out` preconditions (bad reviewer receipt /
review-kind successor / escape path -> rc!=0, nothing written) and the happy
path writing standing-manager-milestone.json; (j) reviewer independence in the
integration gate (RC-1, probe B5): an accept receipt whose reviewer_session_id
equals the manager's or the candidate's session id and reviewed == exact tip
is NOT integrated (integration_rejected + remediate enqueued), while an
independent reviewer session id with exact tip + passed gate integrates.
"""
import json
import os
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
SERVICE = REPO / "orchestration" / "org" / "service.py"
ORG_DIR = REPO / "orchestration" / "org"
FAKE_SID = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"

sys.path.insert(0, str(REPO))
sys.path.insert(0, str(ORG_DIR))
from orchestration.org import store  # noqa: E402
from orchestration.org import service as org_service  # noqa: E402
from orchestration.org import manager as org_manager  # noqa: E402
import ops  # noqa: E402

FAKE_RUNNER = r'''#!/usr/bin/env python3
"""Fake of the live orchestration/run.py CLI contract for standing-manager tests.

start NAME BRIEF --workdir W --jobs-root J --vibe V [--turns N --seconds S] [--resume SID]
resume JOB --session SID --workdir W --vibe V
status JOB --json
_worker JOB SID RESUMED

Scenarios: FAKE_SCENARIO (ok|sleep|error) for worker jobs,
FAKE_MANAGER_SCENARIO overrides for jobs whose brief is the standing manager
brief. FAKE_FAIL_MANAGER=1 makes `start` of the manager brief fail with rc=1
(spawn failure). Every invocation is logged to FAKE_CALLS.
"""
import json
import os
import subprocess
import sys
import time
import uuid
from pathlib import Path


def log(kind, **entry):
    calls = os.environ.get("FAKE_CALLS")
    if not calls:
        return
    entry.update(kind=kind, ts=time.time())
    with open(calls, "a") as f:
        f.write(json.dumps(entry) + "\n")


def load(job):
    return json.loads((Path(job) / "state.json").read_text())


def save(job, st):
    st["updated_at"] = time.strftime("%Y-%m-%dT%H:%M:%S+00:00", time.gmtime())
    job = Path(job)
    tmp = job / "state.json.tmp"
    tmp.write_text(json.dumps(st, indent=2))
    os.replace(tmp, job / "state.json")


def opt(argv, name, default=None):
    return argv[argv.index(name) + 1] if name in argv else default


def pid_alive(pid):
    try:
        os.kill(int(pid), 0)
        return True
    except (ProcessLookupError, ValueError, TypeError):
        return False
    except PermissionError:
        return True


def spawn_worker(job, sid, resumed):
    me = Path(__file__).resolve()
    vibe_argv = (["vibe", "--resume", sid] if resumed
                 else ["vibe", "--model", "mistral-large-4-0", "--thinking", "high"])
    log("vibe", argv=vibe_argv, session=sid, resumed=resumed)
    return subprocess.Popen(
        [sys.executable, str(me), "_worker", str(job), sid, "1" if resumed else "0"],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        start_new_session=True, env=dict(os.environ),
    ).pid


def worker(job, sid, resumed):
    st = load(job)
    brief = st.get("brief") or ""
    scenario = os.environ.get("FAKE_SCENARIO", "ok")
    if brief.endswith("manager-standing.md") and os.environ.get("FAKE_MANAGER_SCENARIO"):
        scenario = os.environ["FAKE_MANAGER_SCENARIO"]
    job = Path(job)
    if scenario == "sleep":
        time.sleep(float(os.environ.get("FAKE_SLEEP", "30")))
    else:
        time.sleep(float(os.environ.get("FAKE_DELAY", "0.3")))
    st = load(job)
    if scenario in ("ok", "sleep"):
        st["status"] = "completed"
        st["outcome"] = {"status": "completed", "session_id": sid, "exit_code": 0}
    elif scenario == "error":
        err = os.environ.get("FAKE_ERROR", "boom")
        (job / "stderr-attempt-1.log").write_text(f"Error: {err}\n")
        st["status"] = "error"
        st["outcome"] = {"status": "error", "exit_code": 1, "error": err,
                         "session_id": sid, "message": "non-budget error"}
    save(job, st)


def main():
    argv = sys.argv[1:]
    cmd = argv[0]
    log("runner", cmd=cmd, argv=argv)
    if cmd == "start":
        name, brief = argv[1], argv[2]
        if os.environ.get("FAKE_FAIL_MANAGER") == "1" and "manager-standing" in brief:
            print("fake runner: manager spawn failed (simulated)", file=sys.stderr)
            return 1
        jobs_root = Path(opt(argv, "--jobs-root", "jobs")).resolve()
        jobs_root.mkdir(parents=True, exist_ok=True)
        job = jobs_root / f"{name}-{uuid.uuid4().hex[:12]}"
        job.mkdir(mode=0o700)
        sid = os.environ.get("FAKE_SESSION_ID", "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee")
        st = {"version": 1, "task": name, "brief": brief, "workdir": opt(argv, "--workdir"),
              "session_id": sid, "status": "running", "attempts": [{"n": 1}],
              "pids": {}, "created_at": time.strftime("%Y-%m-%dT%H:%M:%S+00:00", time.gmtime())}
        sup = spawn_worker(job, sid, "--resume" in argv)
        st["pids"] = {"supervisor": sup, "child": sup}
        save(job, st)
        print(json.dumps({"job": str(job), "supervisor_pid": sup, "status": "running",
                          "session_id": sid}))
        return 0
    if cmd == "resume":
        job = Path(argv[1])
        st = load(job)
        sid = opt(argv, "--session") or st.get("session_id")
        st["session_id"] = sid
        st["status"] = "running"
        st["attempts"].append({"n": len(st["attempts"]) + 1})
        sup = spawn_worker(job, sid, True)
        st["pids"] = {"supervisor": sup, "child": sup}
        save(job, st)
        print(json.dumps({"job": str(job), "supervisor_pid": sup, "session_id": sid,
                          "status": "running"}))
        return 0
    if cmd == "status":
        job = Path(argv[1])
        if not (job / "state.json").exists():
            print("no such job", file=sys.stderr)
            return 2
        st = load(job)
        st["live"] = {k: pid_alive(v) for k, v in st.get("pids", {}).items()}
        print(json.dumps(st, indent=2))
        return 0
    if cmd == "_worker":
        worker(Path(argv[1]), argv[2], argv[3] == "1")
        return 0
    print(f"fake runner: unknown command {cmd}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
'''


class ManagerCase(unittest.TestCase):
    def setUp(self):
        # resolve() so the paths match the service's resolved root (/private/var on macOS)
        self.tmp = Path(tempfile.mkdtemp(prefix="org-mgr-test-")).resolve()
        self.root = self.tmp / "repo"
        self.state = self.root / "artifacts" / "organization"
        self.worktrees = self.tmp / "worktrees"
        # sandbox git repo ("primary checkout") with policy + manager brief
        (self.root / "orchestration" / "org").mkdir(parents=True)
        shutil.copy(REPO / "orchestration" / "org" / "policy.json",
                    self.root / "orchestration" / "org" / "policy.json")
        briefs = self.root / "orchestration" / "organization" / "briefs"
        briefs.mkdir(parents=True)
        shutil.copy(REPO / "orchestration" / "organization" / "briefs" / "manager-standing.md",
                    briefs / "manager-standing.md")
        (self.root / ".gitignore").write_text("artifacts/\n")
        (self.root / "README.md").write_text("synthetic sandbox repo\n")
        self.git("init", "-q", "-b", "main")
        self.git("add", "-A")
        self.git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "base")
        self.base = self.git("rev-parse", "HEAD").strip()
        self.brief = self.tmp / "brief.md"
        self.brief.write_text("Synthetic worker task brief. Do the synthetic thing and reply DONE.\n")
        self.manager_brief = self.root / "orchestration" / "organization" / "briefs" / "manager-standing.md"
        self.calls = self.tmp / "calls.jsonl"
        self.fake_runner = self.tmp / "fake_runner.py"
        self.fake_runner.write_text(FAKE_RUNNER)
        self.gate_ok = self.tmp / "gate_ok.py"
        self.gate_ok.write_text("import sys\nsys.exit(0)\n")
        self.env = dict(
            os.environ,
            VESTRUM_ORG_ROOT=str(self.root),
            VESTRUM_ORG_STATE_DIR=str(self.state),
            VESTRUM_ORG_WORKTREE_ROOT=str(self.worktrees),
            VESTRUM_ORG_RUNNER=f"{sys.executable} {self.fake_runner}",
            VESTRUM_ORG_VIBE="fake-vibe",
            FAKE_CALLS=str(self.calls),
            FAKE_SESSION_ID=FAKE_SID,
            VIBE_HOME=str(self.tmp / "vibe-home"),
        )
        self.procs = []

    def tearDown(self):
        for p in self.procs:
            try:
                p.kill()
            except OSError:
                pass
        subprocess.run(["pkill", "-9", "-f", str(self.fake_runner)], capture_output=True)
        shutil.rmtree(self.tmp, ignore_errors=True)

    # ---- helpers ---------------------------------------------------------

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.root), *args],
                              capture_output=True, text=True, check=True).stdout

    def git_out(self, *args):
        r = subprocess.run(["git", "-C", str(self.root), *args], capture_output=True, text=True)
        return r.returncode, r.stdout, r.stderr

    def git_commit(self, msg):
        self.git("add", "-A")
        self.git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", msg)

    def svc(self, *args, env=None, timeout=60):
        return subprocess.run([sys.executable, str(SERVICE), *args],
                              capture_output=True, text=True, env=env or self.env,
                              cwd=str(REPO), timeout=timeout)

    def env_with(self, **extra):
        e = dict(self.env)
        e.update(extra)
        return e

    def enqueue_worker(self, task_id, name=None, config=None):
        cfg = config if config is not None else {"gate": [[sys.executable, str(self.gate_ok)]]}
        return store.enqueue_task(
            self.state, id=task_id, kind="implement", name=name or task_id,
            brief_path=str(self.brief), base_commit=self.base, config=cfg, created_by="test",
        )

    def start_service(self, extra_env=None, extra_args=()):
        env = self.env_with(**(extra_env or {}))
        proc = subprocess.Popen(
            [sys.executable, str(SERVICE), "run", "--state-dir", str(self.state),
             "--poll", "0.2", "--max-idle", "0.8", "--concurrency", "2", *extra_args],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
            env=env, cwd=str(REPO),
        )
        self.procs.append(proc)
        return proc

    def wait_task(self, task_id, pred, timeout=40):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            try:
                last = store.get_task(self.state, task_id)
            except KeyError:
                last = None
            if last is not None and pred(last):
                return last
            time.sleep(0.1)
        self.fail(f"task {task_id} never matched; last={json.dumps(last, default=str)}")

    def calls_log(self):
        if not self.calls.exists():
            return []
        return [json.loads(l) for l in self.calls.read_text().splitlines() if l.strip()]

    def wait_calls(self, pred, timeout=30):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            entries = self.calls_log()
            if pred(entries):
                return entries
            time.sleep(0.1)
        self.fail(f"calls log never matched; log={json.dumps(self.calls_log(), default=str)[:2000]}")

    def manager_dispatches(self):
        """Runner calls that dispatched the standing manager (start with the
        manager brief, or resume of the manager's job dir)."""
        out = []
        mgr_job = None
        try:
            mgr_job = store.get_task(self.state, org_manager.MANAGER_TASK_ID).get("job_dir")
        except KeyError:
            pass
        for c in self.calls_log():
            if c.get("kind") != "runner":
                continue
            if c["cmd"] == "start" and any("manager-standing" in str(a) for a in c["argv"]):
                out.append(c)
            elif c["cmd"] == "resume" and mgr_job and c["argv"][1] == mgr_job:
                out.append(c)
        return out

    def manager_starts(self):
        return [c for c in self.manager_dispatches() if c["cmd"] == "start"]

    def heartbeat(self):
        return json.loads((self.state / "heartbeat").read_text())

    def stop_service(self, proc, timeout=15):
        self.svc("stop")
        rc = proc.wait(timeout=timeout)
        self.assertEqual(rc, 0, proc.stderr.read() if proc.stderr else "")
        return rc

    # ---- (a) actionable event dispatches the manager exactly once ----------

    def test_a_actionable_event_dispatches_manager_once(self):
        self.enqueue_worker("alpha-1", "alpha")
        proc = self.start_service({"FAKE_SCENARIO": "ok", "FAKE_DELAY": "0.3"})
        # implement task completes -> gate -> awaiting_review
        task = self.wait_task("alpha-1", lambda t: t["status"] in ("awaiting_review", "rejected", "failed"))
        self.assertEqual(task["status"], "awaiting_review", task)
        # the transition emitted actionable events (status + gate receipt)
        events = store.list_events(self.state, task_id="alpha-1")
        types = [e["type"] for e in events]
        self.assertIn("receipt:gate", types)
        self.assertTrue(any(t == "status" and e["detail"].get("to") == "awaiting_review"
                            for t, e in zip(types, events)))
        # the standing manager task was created by the service itself
        mt = self.wait_task(org_manager.MANAGER_TASK_ID,
                            lambda t: t["status"] == "running" and t.get("job_dir"))
        self.assertEqual(mt["kind"], "manager")
        self.assertEqual(mt["worktree"], str(self.root))  # primary checkout
        self.assertEqual(mt["brief_path"], str(self.manager_brief))
        # exactly ONE manager dispatch so far
        self.assertEqual(len(self.manager_starts()), 1)
        start = self.manager_starts()[0]
        self.assertIn(str(self.manager_brief), start["argv"])
        self.assertIn(str(self.root), start["argv"])  # --workdir = primary checkout
        # the manager finishes (fake ok) -> back to ready, watermark advanced
        mt = self.wait_task(org_manager.MANAGER_TASK_ID,
                            lambda t: t["status"] == "ready" and t.get("job_dir"))
        receipts = [r["receipt"]["type"] for r in store.list_receipts(self.state, org_manager.MANAGER_TASK_ID)]
        self.assertIn("manager-start", receipts)
        self.assertIn("manager_idle", receipts)
        # no idle spin: after completion, still exactly one manager dispatch
        time.sleep(2.5)
        self.assertEqual(len(self.manager_dispatches()), 1,
                         "manager must not be re-woken without new actionable events")
        self.assertEqual(len(self.manager_starts()), 1)
        self.stop_service(proc)

    # ---- (b) dedup while the manager runs -----------------------------------

    def test_b_no_second_dispatch_while_manager_running(self):
        self.enqueue_worker("beta-1", "beta")
        proc = self.start_service({"FAKE_SCENARIO": "ok", "FAKE_DELAY": "0.3",
                                   "FAKE_MANAGER_SCENARIO": "sleep", "FAKE_SLEEP": "30"})
        self.wait_task("beta-1", lambda t: t["status"] == "awaiting_review")
        mt = self.wait_task(org_manager.MANAGER_TASK_ID, lambda t: t["status"] == "running")
        self.assertEqual(len(self.manager_starts()), 1)
        # a NEW event arrives while the manager runs (claim held)
        self.enqueue_worker("beta-2", "beta2")
        time.sleep(2.5)
        self.assertEqual(len(self.manager_dispatches()), 1,
                         "a second wake-up while the manager runs must be a no-op (claim held)")
        mt = store.get_task(self.state, org_manager.MANAGER_TASK_ID)
        self.assertEqual(mt["status"], "running")
        self.assertTrue(store.pid_alive(mt["supervisor_pid"]))
        self.stop_service(proc)

    # ---- (c) resume with the persisted session id ----------------------------

    def test_c_next_actionable_event_resumes_same_session(self):
        self.enqueue_worker("gamma-1", "gamma")
        proc = self.start_service({"FAKE_SCENARIO": "ok", "FAKE_DELAY": "0.3"})
        self.wait_task("gamma-1", lambda t: t["status"] == "awaiting_review")
        mt = self.wait_task(org_manager.MANAGER_TASK_ID,
                            lambda t: t["status"] == "ready" and t.get("job_dir"))
        self.assertEqual(len(self.manager_starts()), 1)
        mgr_job = mt["job_dir"]
        self.assertEqual(mt["session_id"], FAKE_SID)
        self.assertEqual((mt["config"] or {}).get("session_id"), FAKE_SID,
                         "session id must be mirrored into the manager task config")
        # a new actionable event wakes the manager again -> resume, not start
        self.enqueue_worker("gamma-2", "gamma2")
        entries = self.wait_calls(
            lambda es: any(c.get("kind") == "runner" and c["cmd"] == "resume"
                           and c["argv"][1] == mgr_job for c in es),
            timeout=30,
        )
        resume = [c for c in entries if c["kind"] == "runner" and c["cmd"] == "resume"
                  and c["argv"][1] == mgr_job][0]
        self.assertEqual(resume["argv"][resume["argv"].index("--session") + 1], FAKE_SID)
        self.assertIn(str(self.root), resume["argv"])  # --workdir = primary checkout
        # still exactly one start: the manager is never started fresh while a
        # session exists
        time.sleep(1.0)
        self.assertEqual(len(self.manager_starts()), 1)
        mt = store.get_task(self.state, org_manager.MANAGER_TASK_ID)
        self.assertEqual(mt["session_id"], FAKE_SID)
        self.assertEqual((mt["config"] or {}).get("session_id"), FAKE_SID)
        self.stop_service(proc)

    # ---- (d) empty queue: no dispatch, no spin ------------------------------

    def test_d_no_actionable_no_dispatch_no_spin(self):
        proc = self.start_service({"FAKE_SCENARIO": "ok"})
        # the manager task exists (created on first run) but is not actionable
        mt = self.wait_task(org_manager.MANAGER_TASK_ID, lambda t: t["status"] == "ready")
        self.assertEqual(mt["kind"], "manager")
        intervals = []
        deadline = time.monotonic() + 4
        while time.monotonic() < deadline and (not intervals or intervals[-1] < 0.8):
            try:
                hb = self.heartbeat()
                if not intervals or intervals[-1] != hb["interval"]:
                    intervals.append(hb["interval"])
            except (OSError, ValueError):
                pass
            time.sleep(0.05)
        self.assertEqual(intervals, [0.2, 0.4, 0.8], f"idle interval must double to the cap: {intervals}")
        time.sleep(1.5)
        runner_calls = [c for c in self.calls_log() if c.get("kind") == "runner"]
        self.assertEqual(runner_calls, [], "no manager dispatch when nothing is actionable")
        self.assertEqual(self.manager_dispatches(), [])
        self.assertIsNone(proc.poll(), "service must keep running (no-spin heartbeat)")
        self.stop_service(proc)

    # ---- (e) spawn failures: backoff, cap, no storm --------------------------

    def test_e_spawn_fail_backoff_then_failed_at_cap(self):
        # pre-create the manager task with a small failure cap / backoff
        store.enqueue_task(
            self.state, id=org_manager.MANAGER_TASK_ID, kind="manager",
            name=org_manager.MANAGER_NAME, brief_path=str(self.manager_brief),
            worktree=str(self.root), base_commit=self.base,
            config={"manager": True, "gate": [], "backoff_base": 0.2,
                    "backoff_temporary_base": 0.2, "backoff_cap": 1.0, "failure_cap": 3},
            created_by="test",
        )
        # something actionable so the manager is woken
        self.enqueue_worker("eps-1", "eps")
        store.update_task(self.state, "eps-1", status="awaiting_review")
        proc = self.start_service({"FAKE_SCENARIO": "ok", "FAKE_FAIL_MANAGER": "1"})
        mt = self.wait_task(org_manager.MANAGER_TASK_ID, lambda t: t["status"] == "failed",
                            timeout=40)
        self.assertEqual(mt["consecutive_failures"], 3)
        self.assertLessEqual(mt["attempts"], 4, "attempts must stay <= cap+1 (no respawn storm)")
        self.assertEqual(mt["attempts"], 3)
        starts = self.manager_starts()
        self.assertEqual(len(starts), 3, f"exactly cap dispatch attempts, got {len(starts)}")
        receipts = [r["receipt"] for r in store.list_receipts(self.state, org_manager.MANAGER_TASK_ID)]
        failures = [r for r in receipts if r["type"] == "failure"]
        self.assertEqual(len(failures), 3)
        self.assertEqual([f["backoff_s"] for f in failures], [0.2, 0.4, 0.8],
                         "exponential backoff base 0.2 x2 capped at 1.0")
        self.assertTrue(any(r["type"] == "failed" for r in receipts))
        # no storm: after the cap the dispatch count stays put
        time.sleep(1.5)
        self.assertEqual(len(self.manager_starts()), 3)
        self.assertEqual(store.get_task(self.state, org_manager.MANAGER_TASK_ID)["status"], "failed")
        self.stop_service(proc)

    # ---- (f)/(g)/(h) integration gate + escalation --------------------------

    def _make_candidate(self, task_id, name, branch, reviewed, merge=True, touch=None):
        """Create branch <branch> with one commit (optionally touching a path),
        enqueue the candidate task, set awaiting_review, record a passed gate
        receipt and a reviewer accept receipt for `reviewed`, and optionally
        merge --no-ff into main. Returns (task, tip)."""
        self.git("checkout", "-q", "-b", branch)
        if touch:
            target = self.root / touch
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text((target.read_text() if target.exists() else "") + "\n# candidate change\n")
        else:
            doc = self.root / "docs" / f"{name}.md"
            doc.parent.mkdir(parents=True, exist_ok=True)
            doc.write_text(f"# {name}\n")
        self.git_commit(f"candidate {name}")
        tip = self.git("rev-parse", "HEAD").strip()
        self.git("checkout", "-q", "main")
        task = store.enqueue_task(
            self.state, id=task_id, kind="implement", name=name, brief_path=str(self.brief),
            branch=branch, base_commit=self.base, config={"gate": []}, created_by="test",
        )
        store.update_task(self.state, task_id, status="awaiting_review")
        store.record_receipt(self.state, task_id, {
            "type": "gate", "commands": [], "passed": True, "output_sha256": "0" * 64, "at": store.utcnow(),
        })
        store.record_receipt(self.state, task_id, {
            "type": "review", "verdict": "accept", "reviewed": reviewed,
            "reviewer_session_id": "rev-sess-1", "at": store.utcnow(),
        })
        if merge:
            rc, out, err = self.git_out("-c", "user.email=t@t", "-c", "user.name=t",
                                        "merge", "--no-ff", branch, "-m", f"merge {branch}")
            self.assertEqual(rc, 0, err)
        return store.get_task(self.state, task_id), tip

    def test_f_integration_gate_wrong_sha_then_exact_sha(self):
        svc = org_service.Service(str(self.state), str(self.root))
        # (f1) accept receipt for the WRONG commit sha -> not integrated
        task, tip = self._make_candidate("cand-1", "cand", "workforce/cand",
                                         reviewed="0" * 40, merge=True)
        res = svc.integrate_reviewed()
        self.assertEqual(len(res), 1)
        self.assertFalse(res[0]["integrated"])
        t = store.get_task(self.state, "cand-1")
        self.assertEqual(t["status"], "awaiting_review", "wrong-sha accept must NOT integrate")
        recs = [r["receipt"] for r in store.list_receipts(self.state, "cand-1")]
        rej = [r for r in recs if r["type"] == "integration_rejected"]
        self.assertEqual(len(rej), 1)
        self.assertTrue(any("exactly" in r or "exact" in r for r in rej[0]["reasons"]),
                        rej[0]["reasons"])
        rem = [x for x in store.list_tasks(self.state) if x["kind"] == "remediate"]
        self.assertEqual(len(rem), 1)
        self.assertEqual(rem[0]["id"], "cand-1-integrate-remediate")
        self.assertTrue(Path(rem[0]["brief_path"]).is_file())
        # (f2) accept for the EXACT tip + gate pass + clean protected diff -> integrated
        task2, tip2 = self._make_candidate("cand-2", "cand2", "workforce/cand2",
                                           reviewed="PLACEHOLDER", merge=False)
        # fix the receipt to the exact tip (simulating the reviewer's exact-commit receipt)
        store.record_receipt(self.state, "cand-2", {
            "type": "review", "verdict": "accept", "reviewed": tip2,
            "reviewer_session_id": "rev-sess-2", "at": store.utcnow(),
        })
        rc, out, err = self.git_out("-c", "user.email=t@t", "-c", "user.name=t",
                                    "merge", "--no-ff", "workforce/cand2", "-m", "merge cand2")
        self.assertEqual(rc, 0, err)
        res = svc.integrate_reviewed()
        integrated = [r for r in res if r["task_id"] == "cand-2"]
        self.assertEqual(len(integrated), 1)
        self.assertTrue(integrated[0]["integrated"], res)
        t2 = store.get_task(self.state, "cand-2")
        self.assertEqual(t2["status"], "integrated")
        recs = [r["receipt"] for r in store.list_receipts(self.state, "cand-2")]
        self.assertTrue(any(r["type"] == "integrated" and r["branch_tip"] == tip2 for r in recs))

    def test_g_merge_touching_protected_path_is_blocked(self):
        svc = org_service.Service(str(self.state), str(self.root))
        task, tip = self._make_candidate("cand-3", "candp", "workforce/prot",
                                         reviewed="PLACEHOLDER", merge=False,
                                         touch="orchestration/org/policy.json")
        store.record_receipt(self.state, "cand-3", {
            "type": "review", "verdict": "accept", "reviewed": tip,
            "reviewer_session_id": "rev-sess-3", "at": store.utcnow(),
        })
        rc, out, err = self.git_out("-c", "user.email=t@t", "-c", "user.name=t",
                                    "merge", "--no-ff", "workforce/prot", "-m", "merge prot")
        self.assertEqual(rc, 0, err)
        res = svc.integrate_reviewed()
        self.assertEqual(len(res), 1)
        self.assertFalse(res[0]["integrated"])
        t = store.get_task(self.state, "cand-3")
        self.assertEqual(t["status"], "awaiting_review", "protected-path merge must NOT integrate")
        recs = [r["receipt"] for r in store.list_receipts(self.state, "cand-3")]
        rej = [r for r in recs if r["type"] == "integration_rejected"]
        self.assertEqual(len(rej), 1)
        self.assertIn("orchestration/org/policy.json", rej[0]["checks"]["protected_violations"])
        rem = [x for x in store.list_tasks(self.state) if x["kind"] == "remediate"]
        self.assertEqual([x["id"] for x in rem], ["cand-3-integrate-remediate"])

    def test_h_escalation_keeps_task_gated(self):
        svc = org_service.Service(str(self.state), str(self.root))
        task, tip = self._make_candidate("cand-4", "candesc", "workforce/esc",
                                         reviewed="PLACEHOLDER", merge=False)
        store.record_receipt(self.state, "cand-4", {
            "type": "review", "verdict": "accept", "reviewed": tip,
            "reviewer_session_id": "rev-sess-4", "at": store.utcnow(),
        })
        rc, out, err = self.git_out("-c", "user.email=t@t", "-c", "user.name=t",
                                    "merge", "--no-ff", "workforce/esc", "-m", "merge esc")
        self.assertEqual(rc, 0, err)
        # the MANAGER records an escalation in its durable memory (atomic 0600)
        mem_path = org_manager.memory_path(self.root)
        mem = org_manager.default_memory()
        mem["session_id"] = FAKE_SID
        mem["last_event_id"] = store.max_event_id(self.state)
        mem["escalations"].append({
            "ts": org_manager.utcnow(), "type": "security-critical",
            "task_id": "cand-4", "detail": "sensitive retrieval/ownership policy decision; escalated",
        })
        org_manager.write_memory(mem_path, mem)
        self.assertEqual(stat.S_IMODE(mem_path.stat().st_mode), 0o600)
        loaded = org_manager.load_memory(mem_path)
        self.assertEqual(len(loaded["escalations"]), 1)
        self.assertEqual(loaded["escalations"][0]["task_id"], "cand-4")
        res = svc.integrate_reviewed()
        self.assertEqual(len(res), 1)
        self.assertFalse(res[0]["integrated"])
        self.assertTrue(res[0].get("escalated"))
        t = store.get_task(self.state, "cand-4")
        self.assertEqual(t["status"], "awaiting_review", "escalated task must stay gated")
        recs = [r["receipt"] for r in store.list_receipts(self.state, "cand-4")]
        self.assertTrue(any(r["type"] == "integration_escalated" for r in recs))
        # no remediate task for an escalation (the task stays gated instead)
        rem = [x for x in store.list_tasks(self.state) if x["kind"] == "remediate"]
        self.assertEqual(rem, [])

    # ---- (j) reviewer independence: no self-approval (RC-1 / probe B5) -------

    def _ensure_manager_task_with_session(self, sid):
        """Standing manager task as it looks after a dispatch: durable
        session id on the task row AND mirrored into config.session_id."""
        store.enqueue_task(
            self.state, id=org_manager.MANAGER_TASK_ID, kind="manager",
            name=org_manager.MANAGER_NAME, brief_path=str(self.manager_brief),
            worktree=str(self.root), base_commit=self.base,
            config={"manager": True, "gate": [], "session_id": sid},
            created_by="test",
        )
        store.update_task(self.state, org_manager.MANAGER_TASK_ID, session_id=sid)
        return store.get_task(self.state, org_manager.MANAGER_TASK_ID)

    def _merge_branch(self, branch):
        rc, out, err = self.git_out("-c", "user.email=t@t", "-c", "user.name=t",
                                    "merge", "--no-ff", branch, "-m", f"merge {branch}")
        self.assertEqual(rc, 0, err)

    def test_j_self_approved_accept_rejected_independent_accept_integrates(self):
        svc = org_service.Service(str(self.state), str(self.root))
        # standing manager with a durable session id (FAKE_SID), as after dispatch
        mt = self._ensure_manager_task_with_session(FAKE_SID)
        self.assertEqual(mt["session_id"], FAKE_SID)
        self.assertEqual((mt["config"] or {}).get("session_id"), FAKE_SID)

        # (j1) probe B5: accept receipt with reviewer_session_id == the MANAGER
        # session id and reviewed == the EXACT branch tip -> must NOT integrate
        task, tip = self._make_candidate("cand-5", "candself", "workforce/self",
                                         reviewed="PLACEHOLDER", merge=False)
        store.record_receipt(self.state, "cand-5", {
            "type": "review", "verdict": "accept", "reviewed": tip,
            "reviewer_session_id": FAKE_SID, "at": store.utcnow(),
        })
        self._merge_branch("workforce/self")
        res = svc.integrate_reviewed()
        hit = [r for r in res if r["task_id"] == "cand-5"]
        self.assertEqual(len(hit), 1)
        self.assertFalse(hit[0]["integrated"], "self-approved accept must NOT integrate (B5)")
        t = store.get_task(self.state, "cand-5")
        self.assertEqual(t["status"], "awaiting_review")
        recs = [r["receipt"] for r in store.list_receipts(self.state, "cand-5")]
        rej = [r for r in recs if r["type"] == "integration_rejected"]
        self.assertEqual(len(rej), 1)
        self.assertIn("reviewer session is the manager/candidate session (self-approval)",
                      rej[0]["reasons"], rej[0]["reasons"])
        self.assertIn(FAKE_SID, rej[0]["checks"]["self_approved_accept_receipts"])
        rem = [x for x in store.list_tasks(self.state) if x["kind"] == "remediate"]
        self.assertEqual([x["id"] for x in rem], ["cand-5-integrate-remediate"],
                         "gate failure must enqueue a remediate task")
        self.assertTrue(Path(rem[0]["brief_path"]).is_file())

        # (j2) reviewer_session_id == the CANDIDATE task's session id -> also rejected
        taskb, tipb = self._make_candidate("cand-5b", "candselfb", "workforce/selfb",
                                           reviewed="PLACEHOLDER", merge=False)
        store.update_task(self.state, "cand-5b", session_id="cand-sid-5b")
        store.record_receipt(self.state, "cand-5b", {
            "type": "review", "verdict": "accept", "reviewed": tipb,
            "reviewer_session_id": "cand-sid-5b", "at": store.utcnow(),
        })
        self._merge_branch("workforce/selfb")
        res = svc.integrate_reviewed()
        hit = [r for r in res if r["task_id"] == "cand-5b"]
        self.assertEqual(len(hit), 1)
        self.assertFalse(hit[0]["integrated"])
        self.assertEqual(store.get_task(self.state, "cand-5b")["status"], "awaiting_review")
        recs = [r["receipt"] for r in store.list_receipts(self.state, "cand-5b")]
        rej = [r for r in recs if r["type"] == "integration_rejected"]
        self.assertEqual(len(rej), 1)
        self.assertIn("reviewer session is the manager/candidate session (self-approval)",
                      rej[0]["reasons"], rej[0]["reasons"])
        rem = [x for x in store.list_tasks(self.state) if x["kind"] == "remediate"]
        self.assertEqual(sorted(x["id"] for x in rem),
                         ["cand-5-integrate-remediate", "cand-5b-integrate-remediate"])

        # (j3) CONTROL: independent reviewer session id + exact tip + passed
        # gate + clean protected diff -> integrates
        task6, tip6 = self._make_candidate("cand-6", "candctl", "workforce/ctl",
                                           reviewed="PLACEHOLDER", merge=False)
        store.record_receipt(self.state, "cand-6", {
            "type": "review", "verdict": "accept", "reviewed": tip6,
            "reviewer_session_id": "rev-sess-6", "at": store.utcnow(),
        })
        self._merge_branch("workforce/ctl")
        res = svc.integrate_reviewed()
        hit = [r for r in res if r["task_id"] == "cand-6"]
        self.assertEqual(len(hit), 1)
        self.assertTrue(hit[0]["integrated"], res)
        t6 = store.get_task(self.state, "cand-6")
        self.assertEqual(t6["status"], "integrated")
        recs = [r["receipt"] for r in store.list_receipts(self.state, "cand-6")]
        self.assertTrue(any(r["type"] == "integrated" and r["branch_tip"] == tip6 for r in recs))
        self.assertFalse(any(r["type"] == "integration_rejected" for r in recs))
        rem = [x for x in store.list_tasks(self.state) if x["kind"] == "remediate"]
        self.assertEqual(sorted(x["id"] for x in rem),
                         ["cand-5-integrate-remediate", "cand-5b-integrate-remediate"],
                         "the integrated control must not enqueue a remediate task")

    # ---- (i) milestone write --out -------------------------------------------

    def _milestone_setup(self):
        sd = self.state
        sd.mkdir(parents=True, exist_ok=True)
        store.connect(sd)
        store.enqueue_task(sd, id="succ-1", kind="task", name="successor",
                           config={"session_id": "succ-sid"}, created_by="test")
        store.enqueue_task(sd, id="cand-1", kind="task", name="candidate",
                           config={"session_id": "cand-sid"}, created_by="test")
        store.enqueue_task(sd, id="rev-1", kind="review", name="review",
                           config={}, created_by="test")
        self.sleeper = subprocess.Popen(
            [sys.executable, "-c", "import time; time.sleep(120)"],
            stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.procs.append(self.sleeper)
        (sd / "service.pid").write_text(f"{self.sleeper.pid}\n")
        self.reviewer = self.tmp / "reviewer.json"
        self.reviewer.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "rev-sess-1"}))
        import hashlib
        store.record_receipt(sd, "rev-1", {
            "type": "review", "reviewer_session_id": "rev-sess-1",
            "receipt_sha256": hashlib.sha256(self.reviewer.read_bytes()).hexdigest(),
        })
        return sd

    def _milestone_argv(self, sd, reviewer, out=None, successor="succ-1", verdict_ok=True):
        argv = ["milestone", "write", "--root", str(self.root), "--state-dir", str(sd),
                "--status", "standing", "--branch", "workforce/org-standing", "--commit", "c" * 40,
                "--packet", "docs/organization/BOOTSTRAP-PACKET.md",
                "--verify-cmd", "python3 orchestration/tests/test_org_manager.py",
                "--service-identity", str(self.sleeper.pid), "--successor", successor,
                "--reviewer", str(reviewer), "--candidate", "cand-1",
                "--limitations", "synthetic", "--decisions", "standing manager"]
        if out is not None:
            argv += ["--out", str(out)]
        return argv

    def _run_ops(self, argv, sd):
        import contextlib, io
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = ops.main(argv, sd)
        return rc, buf.getvalue()

    def test_i_milestone_out_preconditions_and_happy_path(self):
        sd = self._milestone_setup()
        standing = self.root / "artifacts" / "organization" / "standing-manager-milestone.json"
        bootstrap = self.root / "artifacts" / "organization" / "bootstrap-milestone.json"
        try:
            # happy path: --out writes standing-manager-milestone.json (0600)
            rc, out = self._run_ops(self._milestone_argv(sd, self.reviewer, out=standing), sd)
            self.assertEqual(rc, 0, f"happy path rc={rc} out={out}")
            self.assertTrue(standing.is_file())
            self.assertEqual(stat.S_IMODE(standing.stat().st_mode), 0o600)
            doc = json.loads(standing.read_text())
            self.assertEqual(doc["status"], "standing")
            self.assertEqual(doc["reviewer_session_id"], "rev-sess-1")
            self.assertEqual(doc["successor_task_id"], "succ-1")
            recs = [r["receipt"] for r in store.list_receipts(sd, "succ-1")]
            self.assertTrue(any(r["type"] == "milestone" and
                                r["milestone_path"] == str(standing) for r in recs))
            standing.unlink()

            # (i1) bad reviewer receipt (verdict reject) -> rc!=0, nothing written
            bad = self.tmp / "bad.json"
            bad.write_text(json.dumps({"verdict": "reject", "reviewer_session_id": "r"}))
            rc, out = self._run_ops(self._milestone_argv(sd, bad, out=standing), sd)
            self.assertNotEqual(rc, 0)
            self.assertFalse(standing.exists(), "nothing written on bad reviewer receipt")

            # (i2) review-kind successor -> rc!=0, nothing written
            rc, out = self._run_ops(self._milestone_argv(sd, self.reviewer, out=standing,
                                                          successor="rev-1"), sd)
            self.assertNotEqual(rc, 0)
            self.assertFalse(standing.exists())
            self.assertIn("review task", out)

            # (i3) escape path outside artifacts/organization -> rc!=0, nothing written
            evil = self.tmp / "evil" / "evil-milestone.json"
            evil.parent.mkdir(parents=True, exist_ok=True)
            rc, out = self._run_ops(self._milestone_argv(sd, self.reviewer, out=evil), sd)
            self.assertNotEqual(rc, 0)
            self.assertFalse(evil.exists())
            self.assertIn("pinned", out)
            # path in a sibling dir of artifacts/organization also rejected
            sibling = self.root / "artifacts" / "other-milestone.json"
            rc, out = self._run_ops(self._milestone_argv(sd, self.reviewer, out=sibling), sd)
            self.assertNotEqual(rc, 0)
            self.assertFalse(sibling.exists())

            # default (no --out) still writes bootstrap-milestone.json
            rc, out = self._run_ops(self._milestone_argv(sd, self.reviewer), sd)
            self.assertEqual(rc, 0, out)
            self.assertTrue(bootstrap.is_file())
            self.assertEqual(stat.S_IMODE(bootstrap.stat().st_mode), 0o600)
        finally:
            if self.sleeper.poll() is None:
                self.sleeper.kill()
                self.sleeper.wait()


if __name__ == "__main__":
    unittest.main(verbosity=2)
