#!/usr/bin/env python3
"""Tests for orchestration/org/service.py + orchestration/org/store.py.

Run from the repository root:
    python3 orchestration/tests/test_org_service.py

Everything is synthetic and lives in temporary directories: a sandbox git
repo (with a copy of orchestration/org/policy.json), a fake runner that
emulates the live orchestration/run.py CLI contract (start/status/resume,
detached worker, FAKE_CALLS jsonl log, FAKE_SCENARIO outcomes) and gate
scripts. No real Vibe CLI, no real queue, no network: the service is pointed
at the fake runner via VESTRUM_ORG_RUNNER, and VIBE_HOME is redirected so the
real ~/.vibe is never touched.

Covered: (a) happy path enqueue->dispatch->completed->gate pass->awaiting_review;
(b) kill -9 restart re-attaches with the SAME session id and no duplicate job
dir; (c) lease expiry + dead pid re-attach; (d) non-budget error backoff to
the failure cap with attempts <= cap+1 (no respawn storm); (e) empty queue
keeps the service alive with growing poll interval then clean stop; (f)
VESTRUM_ORG_CHILD self-recursion guard; (g) idempotent enqueue by id;
(h) protected-path gate rejection + auto remediate; plus dependency
promotion and single-instance lock tests. Regression tests for the
independent review findings: (k) F1 runner_status parses the FULL stdout of
an INDENTED multi-line `status --json` document (the fake runner emits the
real run.py shape), (l) F2 service.pid is plain '<pid>\\n' with started_at in
the heartbeat sidecar, (m/n) F3 ensure_worktree reuses a pre-existing branch
or worktree path (with receipts) and picks a suffixed path on branch
conflicts.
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
FAKE_SID = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"

sys.path.insert(0, str(REPO))
from orchestration.org import store  # noqa: E402
from orchestration.org import service as org_service  # noqa: E402

FAKE_RUNNER = r'''#!/usr/bin/env python3
"""Fake of the live orchestration/run.py CLI contract for org-service tests.

start NAME BRIEF --workdir W --jobs-root J --vibe V [--turns N --seconds S]
resume JOB --session SID --workdir W --vibe V
status JOB --json
_worker JOB SID RESUMED
Scenarios via FAKE_SCENARIO (ok|sleep|error), FAKE_DELAY, FAKE_SLEEP,
FAKE_ERROR, FAKE_TOUCH_PROTECTED. Every invocation is logged to FAKE_CALLS.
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
    scenario = os.environ.get("FAKE_SCENARIO", "ok")
    job = Path(job)
    if scenario == "sleep":
        time.sleep(float(os.environ.get("FAKE_SLEEP", "30")))
    else:
        time.sleep(float(os.environ.get("FAKE_DELAY", "0.3")))
    st = load(job)
    if scenario == "ok" or scenario == "sleep":
        if os.environ.get("FAKE_TOUCH_PROTECTED") == "1":
            wt = Path(st.get("workdir") or ".")
            target = wt / "orchestration" / "org" / "policy.json"
            target.parent.mkdir(parents=True, exist_ok=True)
            target.write_text(target.read_text() + "\n<!-- candidate tamper -->\n")
            subprocess.run(["git", "-C", str(wt), "add", "-A"], capture_output=True)
            subprocess.run(["git", "-C", str(wt), "-c", "user.email=fake@fake",
                            "-c", "user.name=fake", "commit", "-m", "candidate change"],
                           capture_output=True)
        st["status"] = "completed"
        st["outcome"] = {"status": "completed", "session_id": sid, "exit_code": 0}
    elif scenario == "error":
        err = os.environ.get("FAKE_ERROR", "boom")
        (job / "stderr-attempt-1.log").write_text(f"Error: {err}\n")
        st["status"] = "error"
        st["outcome"] = {"status": "error", "exit_code": 1, "error": err,
                         "session_id": sid, "message": "non-budget error; no automatic resume"}
    save(job, st)


def main():
    argv = sys.argv[1:]
    cmd = argv[0]
    log("runner", cmd=cmd, argv=argv)
    if cmd == "start":
        name, brief = argv[1], argv[2]
        jobs_root = Path(opt(argv, "--jobs-root", "jobs")).resolve()
        jobs_root.mkdir(parents=True, exist_ok=True)
        job = jobs_root / f"{name}-{uuid.uuid4().hex[:12]}"
        job.mkdir(mode=0o700)
        sid = os.environ.get("FAKE_SESSION_ID", "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee")
        st = {"version": 1, "task": name, "workdir": opt(argv, "--workdir"),
              "session_id": sid, "status": "running", "attempts": [{"n": 1}],
              "pids": {}, "created_at": time.strftime("%Y-%m-%dT%H:%M:%S+00:00", time.gmtime())}
        sup = spawn_worker(job, sid, False)
        st["pids"] = {"supervisor": sup, "child": sup}
        save(job, st)
        print(json.dumps({"job": str(job), "supervisor_pid": sup, "status": "running"}))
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
        print(json.dumps({"job": str(job), "supervisor_pid": sup, "session_id": sid, "status": "running"}))
        return 0
    if cmd == "status":
        job = Path(argv[1])
        if not (job / "state.json").exists():
            print("no such job", file=sys.stderr)
            return 2
        st = load(job)
        st["live"] = {k: pid_alive(v) for k, v in st.get("pids", {}).items()}
        # The REAL run.py prints `status --json` INDENTED multi-line (last line
        # is '}'); emit the same shape so the whole suite exercises the F1 fix.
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


class OrgCase(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="org-svc-test-"))
        self.state = self.tmp / "state"
        self.root = self.tmp / "repo"
        self.worktrees = self.tmp / "worktrees"
        # sandbox git repo containing the protected policy file
        (self.root / "orchestration" / "org").mkdir(parents=True)
        shutil.copy(REPO / "orchestration" / "org" / "policy.json",
                    self.root / "orchestration" / "org" / "policy.json")
        (self.root / "README.md").write_text("synthetic sandbox repo\n")
        self.git("init", "-q")
        self.git("add", "-A")
        self.git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "base")
        self.base = self.git("rev-parse", "HEAD").strip()
        self.brief = self.tmp / "brief.md"
        self.brief.write_text("Synthetic task brief. Do the synthetic thing and reply DONE.\n")
        self.calls = self.tmp / "calls.jsonl"
        self.fake_runner = self.tmp / "fake_runner.py"
        self.fake_runner.write_text(FAKE_RUNNER)
        self.gate_ok = self.tmp / "gate_ok.py"
        self.gate_ok.write_text("import sys\nsys.exit(0)\n")
        self.gate_fail = self.tmp / "gate_fail.py"
        self.gate_fail.write_text("import sys\nprint('gate failure')\nsys.exit(1)\n")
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

    def svc(self, *args, env=None, timeout=60, expect=None):
        proc = subprocess.run([sys.executable, str(SERVICE), *args],
                              capture_output=True, text=True, env=env or self.env,
                              cwd=str(REPO), timeout=timeout)
        if expect is not None:
            self.assertEqual(proc.returncode, expect, (proc.returncode, proc.stdout, proc.stderr))
        return proc

    def env_with(self, scenario, **extra):
        e = dict(self.env, FAKE_SCENARIO=scenario)
        e.update(extra)
        return e

    def enqueue(self, name, kind="implement", task_id=None, depends_on=(), config=None):
        cfg = config if config is not None else {"gate": [[sys.executable, str(self.gate_ok)]]}
        args = ["enqueue", name, "--kind", kind, "--brief", str(self.brief),
                "--state-dir", str(self.state), "--config-json", json.dumps(cfg)]
        if task_id:
            args += ["--id", task_id]
        for d in depends_on:
            args += ["--depends-on", d]
        proc = self.svc(*args)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return json.loads(proc.stdout)

    def start_service(self, scenario="ok", extra_env=None, extra_args=()):
        env = self.env_with(scenario)
        if extra_env:
            env.update(extra_env)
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
            last = store.get_task(self.state, task_id)
            if pred(last):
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

    def job_dirs(self):
        jobs = self.state / "jobs"
        return sorted(p.name for p in jobs.iterdir()) if jobs.is_dir() else []

    def stop_service(self, proc, timeout=15):
        self.svc("stop", env=self.env)
        rc = proc.wait(timeout=timeout)
        self.assertEqual(rc, 0, proc.stderr.read() if proc.stderr else "")
        return rc

    def heartbeat(self):
        return json.loads((self.state / "heartbeat").read_text())

    # ---- (a) happy path ---------------------------------------------------

    def test_a_happy_path_dispatch_gate_awaiting_review(self):
        task = self.enqueue("alpha", task_id="alpha-1")
        proc = self.start_service("ok")
        task = self.wait_task("alpha-1", lambda t: t["status"] in ("awaiting_review", "rejected", "failed"))
        self.assertEqual(task["status"], "awaiting_review", task)
        # worktree + branch created under the worktree root, not the primary checkout
        wt = Path(task["worktree"])
        self.assertTrue(wt.is_dir())
        self.assertTrue(str(wt).startswith(str(self.worktrees)))
        self.assertEqual(self.git_wt(wt, "branch", "--show-current").strip(), "workforce/alpha")
        self.assertEqual(task["branch"], "workforce/alpha")
        self.assertEqual(task["base_commit"], self.base)
        # exactly one job dir; dispatched via runner start with the fake vibe
        self.assertEqual(len(self.job_dirs()), 1)
        runner_calls = [c for c in self.calls_log() if c["kind"] == "runner"]
        self.assertEqual(runner_calls[0]["cmd"], "start")
        vibe_calls = [c for c in self.calls_log() if c["kind"] == "vibe"]
        self.assertEqual(len(vibe_calls), 1)
        self.assertNotIn("--resume", vibe_calls[0]["argv"])
        # receipts: worktree + start + gate, mirrored as 0600 files
        receipts = store.list_receipts(self.state, "alpha-1")
        types = [r["receipt"]["type"] for r in receipts]
        self.assertIn("worktree", types)
        self.assertIn("start", types)
        self.assertIn("gate", types)
        gate = [r for r in receipts if r["receipt"]["type"] == "gate"][0]["receipt"]
        self.assertTrue(gate["passed"])
        self.assertEqual(len(gate["output_sha256"]), 64)
        for r in receipts:
            p = Path(r["path"]) if "path" in r else self.state / "receipts" / f"alpha-1-{r['n']}.json"
            self.assertTrue(p.exists())
            self.assertEqual(stat.S_IMODE(p.stat().st_mode), 0o600)
        # service heartbeating and alive; verify reports a healthy state dir
        hb = self.heartbeat()
        self.assertGreaterEqual(hb["loop"], 1)
        self.assertIn("counts", hb)
        self.assertIsNone(proc.poll())
        v = self.svc("verify")
        self.assertEqual(v.returncode, 0, v.stdout + v.stderr)
        report = json.loads(v.stdout)
        self.assertTrue(report["ok"], report)
        self.assertEqual(report["checks"]["schema_version"]["db"], 1)
        self.stop_service(proc)
        self.assertFalse((self.state / "service.pid").exists())

    def git_wt(self, wt, *args):
        return subprocess.run(["git", "-C", str(wt), *args], capture_output=True, text=True).stdout

    # ---- (b) kill -9 restart: same-session re-attach ----------------------

    def test_b_restart_recovery_resumes_same_session_no_duplicate_job(self):
        self.enqueue("gamma", task_id="gamma-1")
        proc = self.start_service("sleep", extra_env={"FAKE_SLEEP": "30"})
        task = self.wait_task("gamma-1", lambda t: t["status"] == "running" and t["job_dir"])
        self.assertEqual(len(self.job_dirs()), 1)
        sup = task["supervisor_pid"]
        # hard kill: service AND the job supervisor die (host crash simulation)
        os.kill(proc.pid, signal.SIGKILL)
        proc.wait(timeout=10)
        os.kill(sup, signal.SIGKILL)
        # new service on the same state dir
        proc2 = self.start_service("ok")
        self.assertNotEqual(proc2.pid, proc.pid)
        task = self.wait_task("gamma-1", lambda t: t["status"] in ("awaiting_review", "rejected", "failed"))
        self.assertEqual(task["status"], "awaiting_review", task)
        # the fake calls log shows a resume with the SAME session id
        entries = self.calls_log()
        resumes = [c for c in entries if c["kind"] == "runner" and c["cmd"] == "resume"]
        self.assertTrue(resumes, json.dumps(entries)[:1500])
        self.assertEqual(resumes[0]["argv"][resumes[0]["argv"].index("--session") + 1], FAKE_SID)
        vibe_resumes = [c for c in entries if c["kind"] == "vibe" and c["resumed"]]
        self.assertTrue(vibe_resumes)
        self.assertEqual(vibe_resumes[0]["session"], FAKE_SID)
        self.assertEqual(vibe_resumes[0]["argv"][vibe_resumes[0]["argv"].index("--resume") + 1], FAKE_SID)
        # no duplicate job directory was created
        self.assertEqual(len(self.job_dirs()), 1)
        # receipts record the recovery and the resume
        types = [r["receipt"]["type"] for r in store.list_receipts(self.state, "gamma-1")]
        self.assertIn("recovered", types)
        self.assertIn("resume", types)
        self.stop_service(proc2)

    # ---- (c) lease staleness after simulated sleep --------------------------

    def test_c_expired_lease_dead_pid_reattaches_same_session(self):
        self.enqueue("delta", task_id="delta-1")
        proc = self.start_service("sleep", extra_env={"FAKE_SLEEP": "30"})
        task = self.wait_task("delta-1", lambda t: t["status"] == "running" and t["job_dir"])
        # simulate host sleep: lease in the past and the supervisor pid dead
        store.update_task(self.state, "delta-1",
                          lease_expires_at="2020-01-01T00:00:00+00:00")
        os.kill(task["supervisor_pid"], signal.SIGKILL)
        entries = self.wait_calls(
            lambda es: any(c["kind"] == "vibe" and c["resumed"] and c["session"] == FAKE_SID for c in es),
            timeout=30,
        )
        resume = [c for c in entries if c["kind"] == "runner" and c["cmd"] == "resume"][0]
        self.assertEqual(resume["argv"][resume["argv"].index("--session") + 1], FAKE_SID)
        self.assertEqual(len(self.job_dirs()), 1)
        task = store.get_task(self.state, "delta-1")
        self.assertGreaterEqual(task["attempts"], 2)
        self.assertEqual(task["status"], "running")
        self.stop_service(proc)

    # ---- (d) non-budget error: backoff, cap, no respawn storm ---------------

    def test_d_error_backoff_then_failed_with_bounded_attempts(self):
        cfg = {"gate": [[sys.executable, str(self.gate_ok)]],
               "failure_cap": 3, "backoff_base": 0.2, "backoff_temporary_base": 0.2,
               "backoff_cap": 1.0}
        self.enqueue("epsilon", task_id="epsilon-1", config=cfg)
        proc = self.start_service("error", extra_env={"FAKE_ERROR": "503 Service Unavailable from api gateway"})
        task = self.wait_task("epsilon-1", lambda t: t["status"] == "failed", timeout=60)
        self.assertEqual(task["consecutive_failures"], 3)
        self.assertLessEqual(task["attempts"], 4, "attempts must stay <= cap+1 (no respawn storm)")
        self.assertEqual(task["attempts"], 3)
        vibe_calls = [c for c in self.calls_log() if c["kind"] == "vibe"]
        self.assertEqual(len(vibe_calls), 3)
        self.assertNotIn("--resume", vibe_calls[0]["argv"])
        for c in vibe_calls[1:]:
            self.assertEqual(c["argv"][c["argv"].index("--resume") + 1], FAKE_SID)
        receipts = [r["receipt"] for r in store.list_receipts(self.state, "epsilon-1")]
        failures = [r for r in receipts if r["type"] == "failure"]
        self.assertEqual(len(failures), 3)
        self.assertTrue(all(f["temporary"] for f in failures), "503 must classify as temporary API failure")
        self.assertTrue(any(r["type"] == "failed" for r in receipts))
        # backoff was actually applied between attempts (receipts are timestamped)
        ts = [store.parse_ts(f["at"]) for f in failures]
        self.assertTrue(all((b - a).total_seconds() >= 0.15 for a, b in zip(ts, ts[1:])),
                        "backoff delay must separate attempts")
        self.stop_service(proc)

    # ---- (e) empty queue: alive, growing interval, clean stop ----------------

    def test_e_empty_queue_idle_backoff_and_clean_stop(self):
        proc = self.start_service("ok")
        intervals = []
        mtimes = []
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline and (not intervals or intervals[-1] < 0.8):
            try:
                hb = self.heartbeat()
                mt = (self.state / "heartbeat").stat().st_mtime
                if not mtimes or mtimes[-1] != mt:
                    mtimes.append(mt)
                if not intervals or intervals[-1] != hb["interval"]:
                    intervals.append(hb["interval"])
            except (OSError, ValueError):
                pass
            time.sleep(0.05)
        self.assertEqual(intervals, [0.2, 0.4, 0.8], f"poll interval must double to the cap: {intervals}")
        self.assertIsNone(proc.poll(), "service must never exit on an empty queue")
        if len(mtimes) > 2:
            gaps = [b - a for a, b in zip(mtimes, mtimes[1:])]
            self.assertGreater(min(gaps), 0.1, f"no busy spin: heartbeat gaps {gaps}")
        self.stop_service(proc)
        self.assertFalse((self.state / "service.pid").exists())

    # ---- (f) self-recursion guard --------------------------------------------

    def test_f_child_env_guard_refuses_run(self):
        env = dict(self.env, VESTRUM_ORG_CHILD="1")
        proc = self.svc("run", env=env, timeout=30)
        self.assertEqual(proc.returncode, 3, (proc.returncode, proc.stdout, proc.stderr))
        self.assertIn("VESTRUM_ORG_CHILD", proc.stderr)
        # the guard leaves no lock behind: a clean run still starts
        proc2 = self.start_service("ok")
        time.sleep(1.0)
        self.assertIsNone(proc2.poll())
        self.stop_service(proc2)

    # ---- (g) idempotent enqueue by id -----------------------------------------

    def test_g_idempotent_enqueue_by_id(self):
        t1 = self.enqueue("eta", task_id="eta-1")
        args = ["enqueue", "eta-renamed", "--kind", "review", "--brief", str(self.brief),
                "--id", "eta-1", "--state-dir", str(self.state)]
        proc = self.svc(*args)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        t2 = json.loads(proc.stdout)
        self.assertEqual(t2["id"], "eta-1")
        self.assertEqual(t2["name"], "eta", "existing row must be returned unchanged")
        self.assertEqual(t2["created_at"], t1["created_at"])
        tasks = store.list_tasks(self.state)
        self.assertEqual(len(tasks), 1)
        # enqueue without an explicit id generates a fresh id
        t3 = self.enqueue("theta")
        self.assertNotEqual(t3["id"], "eta-1")
        self.assertEqual(len(store.list_tasks(self.state)), 2)

    # ---- (h) protected-path gate ----------------------------------------------

    def test_h_protected_path_gate_rejects_and_enqueues_remediate(self):
        self.enqueue("zeta", task_id="zeta-1")
        proc = self.start_service("ok", extra_env={"FAKE_TOUCH_PROTECTED": "1", "FAKE_DELAY": "0.3"})
        task = self.wait_task("zeta-1", lambda t: t["status"] in ("rejected", "awaiting_review", "failed"))
        self.assertEqual(task["status"], "rejected", task)
        receipts = [r["receipt"] for r in store.list_receipts(self.state, "zeta-1")]
        gate = [r for r in receipts if r["type"] == "gate"][0]
        self.assertFalse(gate["passed"])
        self.assertIn("orchestration/org/policy.json", gate["protected_violations"])
        # the candidate diff really touched the protected file
        diff = self.git_wt(Path(task["worktree"]), "diff", "--name-only", f"{self.base}...HEAD").split()
        self.assertIn("orchestration/org/policy.json", diff)
        # auto-enqueued remediate task on the same worktree/branch with a generated brief
        rem = [t for t in store.list_tasks(self.state) if t["kind"] == "remediate"]
        self.assertEqual(len(rem), 1)
        self.assertEqual(rem[0]["worktree"], task["worktree"])
        self.assertEqual(rem[0]["branch"], task["branch"])
        self.assertTrue(Path(rem[0]["brief_path"]).is_file())
        self.assertIn("zeta-1-remediate.md", rem[0]["brief_path"])
        self.assertIn("orchestration/org/policy.json", Path(rem[0]["brief_path"]).read_text())
        self.stop_service(proc)

    # ---- extra: dependency promotion -------------------------------------------

    def test_i_blocked_promoted_when_dep_satisfied(self):
        self.enqueue("parent", task_id="parent-1")
        child = self.enqueue("child", task_id="child-1", kind="review", depends_on=["parent-1"])
        self.assertEqual(child["status"], "blocked")
        # dep in a non-satisfying live state keeps the child blocked at enqueue time
        store.update_task(self.state, "parent-1", status="running")
        child2 = self.enqueue("child2", task_id="child-2", kind="review", depends_on=["parent-1"])
        self.assertEqual(child2["status"], "blocked")
        # dep at gate-pass (awaiting_review) satisfies the dep: review tasks start then
        store.update_task(self.state, "parent-1", status="awaiting_review")
        child3 = self.enqueue("child3", task_id="child-3", kind="review", depends_on=["parent-1"])
        self.assertEqual(child3["status"], "ready")
        # live promotion through the service loop
        proc = self.start_service("ok")
        child = self.wait_task("child-1", lambda t: t["status"] in ("ready", "running", "awaiting_review"))
        self.assertIn(child["status"], ("ready", "running", "awaiting_review"))
        self.wait_task("child-1", lambda t: t["status"] == "awaiting_review")
        self.stop_service(proc)

    # ---- extra: single instance -------------------------------------------------

    def test_j_single_instance_lock(self):
        proc = self.start_service("ok")
        time.sleep(1.0)
        self.assertIsNone(proc.poll())
        second = self.svc("run", timeout=30)
        self.assertEqual(second.returncode, 4, (second.returncode, second.stdout, second.stderr))
        self.assertIn("service.lock", second.stderr)
        self.assertIsNone(proc.poll(), "first instance must keep running")
        self.stop_service(proc)

    def test_p_gate_env_drops_recursion_guard(self):
        # Workers keep the guard (a Vibe worker must never spawn the service)...
        self.assertEqual(org_service.child_env().get(org_service.CHILD_ENV_VAR), "1")
        # ...but service-owned gate commands run WITHOUT it, so gate suites that
        # legitimately spawn `service.py run` in tmp sandboxes are not refused
        # with rc=3. Root cause of repeated ~324 s gate failures and false
        # rejections when the service ran the org suites as its own gate.
        self.assertNotIn(org_service.CHILD_ENV_VAR, org_service.gate_env())
        task = self.enqueue("gateenv", task_id="gateenv-1",
                            config={"gate": [[sys.executable, "-c",
                              "import os,sys; sys.exit(7 if os.environ.get('VESTRUM_ORG_CHILD') else 0)"]]})
        store.update_task(self.state, "gateenv-1", worktree=str(self.root))
        svc = org_service.Service(str(self.state), str(self.root))
        svc.run_gate(store.get_task(self.state, "gateenv-1"))
        gate = [r for r in store.list_receipts(self.state, "gateenv-1")
                if r["receipt"]["type"] == "gate"][0]["receipt"]
        self.assertEqual(gate["commands"][0]["exit_code"], 0, gate)
        self.assertTrue(gate["passed"], gate)

    # ---- (k) F1 regression: runner_status parses FULL (indented) stdout -------

    def test_k_runner_status_parses_indented_multiline_json(self):
        # Review finding F1: the live run.py prints `status --json` as an
        # INDENTED multi-line document whose last line is '}'. runner_status
        # must parse the FULL stdout, not just the last line.
        doc = {"job": "j", "status": "completed", "session_id": FAKE_SID,
               "outcome": {"exit_code": 0, "outcome": "finished"},
               "attempts": [{"n": 1}, {"n": 2}], "pids": {"supervisor": 4242}}
        stub = self.tmp / "stub_runner.py"
        docfile = self.tmp / "stub_doc.json"
        docfile.write_text(json.dumps(doc))
        stub.write_text(
            "import json, sys\n"
            "print(json.dumps(json.loads(open(sys.argv[1]).read()), indent=2))\n"
        )
        os.environ["VESTRUM_ORG_RUNNER"] = f"{sys.executable} {stub} {docfile}"
        try:
            svc = org_service.Service(str(self.state), str(self.root))
            st = svc.runner_status("/nonexistent-job")
        finally:
            os.environ.pop("VESTRUM_ORG_RUNNER", None)
        self.assertEqual(st["status"], "completed")
        self.assertEqual(st["session_id"], FAKE_SID)
        self.assertEqual(st["attempts"][-1], {"n": 2})
        # prove the piped document really is multi-line with '}' last, i.e. the
        # pre-F1 last-line parse would have raised on exactly this input
        rendered = json.dumps(doc, indent=2)
        self.assertGreater(len(rendered.strip().splitlines()), 1)
        self.assertEqual(rendered.strip().splitlines()[-1], "}")
        with self.assertRaises(ValueError):
            json.loads(rendered.strip().splitlines()[-1])

    # ---- (l) F2 regression: plain '<pid>\n' service.pid, started_at in heartbeat

    def test_l_pid_file_plain_int_format_and_started_at_in_heartbeat(self):
        proc = self.start_service("ok")
        try:
            pid_file = self.state / "service.pid"
            deadline = time.monotonic() + 10
            while not pid_file.exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            self.assertTrue(pid_file.exists())
            while not (self.state / "heartbeat").exists() and time.monotonic() < deadline:
                time.sleep(0.05)
            raw = pid_file.read_text()
            self.assertEqual(raw, f"{proc.pid}\n", "service.pid must be plain '<pid>\\n'")
            self.assertEqual(int(raw.strip()), proc.pid, "ops.py/detach.py parse the pid with int()")
            hb = self.heartbeat()
            self.assertEqual(hb["pid"], proc.pid)
            self.assertIn("started_at", hb)
            self.assertIsNotNone(hb["started_at"])
            st = json.loads(self.svc("status", "--json").stdout)
            self.assertEqual(st["service_pid"], proc.pid)
            self.assertTrue(st["service_alive"])
            self.assertIn("started_at", st["heartbeat"])
            v = self.svc("verify")
            self.assertEqual(v.returncode, 0, v.stdout + v.stderr)
            report = json.loads(v.stdout)
            self.assertTrue(report["ok"], report)
            pid_info = report["checks"]["service_lock"]["pid_file"]
            self.assertEqual(pid_info["pid"], proc.pid)
            self.assertTrue(pid_info["alive"])
        finally:
            self.stop_service(proc)
        self.assertFalse((self.state / "service.pid").exists())

    # ---- (m) F3 regression: pre-existing branch is reused on dispatch ---------

    def test_m_preexisting_branch_is_reused_on_dispatch(self):
        # Review finding F3: `git worktree add -b workforce/<name>` fails
        # permanently when the branch already exists (task burns its failure
        # cap). The service must reuse the existing branch.
        self.git("branch", "workforce/live-x")  # branch exists, no worktree on it
        self.enqueue("live-x", task_id="live-x-1")
        proc = self.start_service("ok")
        task = self.wait_task("live-x-1", lambda t: t["status"] in ("awaiting_review", "rejected", "failed"))
        self.assertEqual(task["status"], "awaiting_review", task)
        wt = Path(task["worktree"])
        self.assertTrue(wt.is_dir())
        self.assertTrue(str(wt).startswith(str(self.worktrees)))
        self.assertEqual(self.git_wt(wt, "branch", "--show-current").strip(), "workforce/live-x")
        self.assertEqual(task["branch"], "workforce/live-x")
        receipts = [r["receipt"] for r in store.list_receipts(self.state, "live-x-1")]
        wtr = [r for r in receipts if r["type"] == "worktree"]
        self.assertEqual(len(wtr), 1, receipts)
        self.assertTrue(wtr[0].get("reused_branch"), wtr[0])
        self.assertEqual(wtr[0]["branch"], "workforce/live-x")
        starts = [c for c in self.calls_log() if c["kind"] == "runner" and c["cmd"] == "start"]
        self.assertEqual(len(starts), 1)
        self.assertEqual(len(self.job_dirs()), 1)
        self.stop_service(proc)

    # ---- (n) F3 unit variants of ensure_worktree reuse -------------------------

    def test_n_ensure_worktree_reuse_variants(self):
        os.environ["VESTRUM_ORG_WORKTREE_ROOT"] = str(self.worktrees)
        try:
            svc = org_service.Service(str(self.state), str(self.root))

            # (1) branch exists, checked out nowhere -> worktree add WITHOUT -b
            self.git("branch", "workforce/reuse-a")
            store.enqueue_task(self.state, id="reuse-a-1", kind="implement", name="reuse-a",
                               brief_path=str(self.brief), base_commit=self.base)
            path = svc.ensure_worktree(store.get_task(self.state, "reuse-a-1"))
            self.assertTrue(Path(path).is_dir())
            self.assertEqual(self.git_wt(Path(path), "branch", "--show-current").strip(), "workforce/reuse-a")
            rec = store.list_receipts(self.state, "reuse-a-1")[-1]["receipt"]
            self.assertEqual(rec["type"], "worktree")
            self.assertTrue(rec.get("reused_branch"), rec)

            # (2) worktree path already exists ON the wanted branch -> reuse the path
            path_b = self.worktrees / "reuse-b-reuseb1" / "VestrumApp"  # id8("reuse-b-1") = "reuseb1"
            self.git("worktree", "add", str(path_b), "-b", "workforce/reuse-b", self.base)
            store.enqueue_task(self.state, id="reuse-b-1", kind="implement", name="reuse-b",
                               brief_path=str(self.brief), base_commit=self.base)
            path = svc.ensure_worktree(store.get_task(self.state, "reuse-b-1"))
            self.assertEqual(os.path.realpath(path), os.path.realpath(str(path_b)))
            rec = store.list_receipts(self.state, "reuse-b-1")[-1]["receipt"]
            self.assertTrue(rec.get("reused"), rec)
            self.assertIn("reused", rec["reason"])

            # (3) worktree path exists on a DIFFERENT branch -> fresh suffixed path
            path_c = self.worktrees / "reuse-c-reusec1" / "VestrumApp"  # id8("reuse-c-1") = "reusec1"
            self.git("worktree", "add", str(path_c), "-b", "workforce/other-c", self.base)
            store.enqueue_task(self.state, id="reuse-c-1", kind="implement", name="reuse-c",
                               brief_path=str(self.brief), base_commit=self.base)
            path = svc.ensure_worktree(store.get_task(self.state, "reuse-c-1"))
            self.assertNotEqual(os.path.realpath(path), os.path.realpath(str(path_c)))
            self.assertIn("reuse-c-reusec1-2", path)
            self.assertTrue(Path(path).is_dir())
            self.assertEqual(self.git_wt(Path(path), "branch", "--show-current").strip(), "workforce/reuse-c")

            # (4) branch exists and is checked out in ANOTHER worktree -> reuse that path
            self.git("branch", "workforce/reuse-d")
            path_d = self.worktrees / "reuse-d-holder" / "VestrumApp"
            self.git("worktree", "add", str(path_d), "workforce/reuse-d")
            store.enqueue_task(self.state, id="reuse-d-1", kind="implement", name="reuse-d2",
                               brief_path=str(self.brief), base_commit=self.base, branch="workforce/reuse-d")
            path = svc.ensure_worktree(store.get_task(self.state, "reuse-d-1"))
            self.assertEqual(os.path.realpath(path), os.path.realpath(str(path_d)))
            rec = store.list_receipts(self.state, "reuse-d-1")[-1]["receipt"]
            self.assertTrue(rec.get("reused"), rec)
            self.assertIn("workforce/reuse-d", rec["reason"])
        finally:
            os.environ.pop("VESTRUM_ORG_WORKTREE_ROOT", None)

    def test_o_stale_worktree_path_is_not_reused(self):
        """Review #2 condition R2: a worktree directory removed out-of-band without
        `git worktree prune` leaves stale `git worktree list` metadata; the service
        must not 'reuse' the dead path (which would burn the failure cap)."""
        os.environ["VESTRUM_ORG_WORKTREE_ROOT"] = str(self.worktrees)
        try:
            svc = org_service.Service(str(self.state), str(self.root))
            self.git("branch", "workforce/stale-e")
            path_e = self.worktrees / "stale-e-holder" / "VestrumApp"
            self.git("worktree", "add", str(path_e), "workforce/stale-e")
            self.assertIn(os.path.realpath(str(path_e)), svc._worktree_branches())
            # remove the directory out-of-band WITHOUT `git worktree prune`
            shutil.rmtree(path_e.parent)
            branches = svc._worktree_branches()
            self.assertNotIn(os.path.realpath(str(path_e)), branches)
            store.enqueue_task(self.state, id="stale-e-1", kind="implement", name="stale-e",
                               brief_path=str(self.brief), base_commit=self.base,
                               branch="workforce/stale-e")
            path = svc.ensure_worktree(store.get_task(self.state, "stale-e-1"))
            self.assertTrue(Path(path).is_dir())
            self.assertNotEqual(os.path.realpath(path), os.path.realpath(str(path_e)))
            self.assertEqual(self.git_wt(Path(path), "branch", "--show-current").strip(),
                             "workforce/stale-e")
        finally:
            os.environ.pop("VESTRUM_ORG_WORKTREE_ROOT", None)


if __name__ == "__main__":
    unittest.main(verbosity=2)
