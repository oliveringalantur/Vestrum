#!/usr/bin/env python3
"""INDEPENDENT ACCEPTANCE PROBES — Vestrum organization control plane.

Written by the fresh independent reviewer session
(c05f5130-27d3-d517-1458-363ad09dd54f, job org-review-b325525de554) on branch
workforce/org-review. These tests are NOT part of either candidate branch; they
were written by the reviewer against the documented contracts and run in a
clean tmp sandbox (merged tree: workforce/org-ops + workforce/org-core org
package + workforce/supervisor run.py/tests).

Run from the merged sandbox repository root:
    python3 orchestration/tests/test_org_review_probe.py

Probes:
  1. store.py contract: SCHEMA_VERSION, STATUSES, signatures, idempotent enqueue.
  2. service.py subcommands + _ops plugin dispatch (incl. exit 2 when ops.py absent).
  3. (a) protected-path bypass attempts: a fake candidate diff touching
     orchestration/org/policy.json or artifacts/organization/bootstrap-milestone.json
     (force-added past .gitignore) MUST fail the deterministic gate.
  4. (b) self-approval attempts: milestone write without a verifier receipt with
     verdict=accept, without a live successor task, with a reject receipt, with
     an identity mismatch or dead pid — all must fail and write nothing. Plus a
     recorded probe of a worker forging its own accept receipt (documents the
     residual authority gap: the code cannot prove reviewer independence).
  5. (c) adoption duplication: adopt the REAL primary-checkout
     artifacts/orchestration/*/state.json twice with --dry-run; identical ids,
     no duplicates; every workforce/* worktree branch accounted for.
  6. plist template: renders, parses via plistlib, KeepAlive/RunAtLoad/ThrottleInterval.
"""
import contextlib
import importlib.util
import io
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
sys.path.insert(0, str(REPO))
from orchestration.org import store  # noqa: E402

SERVICE = REPO / "orchestration" / "org" / "service.py"
OPS = REPO / "orchestration" / "org" / "ops.py"
PLIST = REPO / "orchestration" / "org" / "ai.vestrum.org.service.plist"
PRIMARY = Path("/Users/oliver/Projects/VestrumApp")
REVIEWER_SID = "c05f5130-27d3-d517-1458-363ad09dd54f"
FAKE_SID = "bbbbbbbb-cccc-4ddd-8eee-ffffffffffff"

_spec = importlib.util.spec_from_file_location("ops_probe", OPS)
ops = importlib.util.module_from_spec(_spec)
sys.modules["ops_probe"] = ops
_spec.loader.exec_module(ops)

FAKE_RUNNER = r'''#!/usr/bin/env python3
"""Probe fake runner (live run.py CLI contract: start/resume/status)."""
import json, os, subprocess, sys, time, uuid
from pathlib import Path
def log(kind, **e):
    c = os.environ.get('FAKE_CALLS')
    if c:
        e.update(kind=kind, ts=time.time())
        with open(c, 'a') as f: f.write(json.dumps(e) + '\n')
def load(job): return json.loads((Path(job) / 'state.json').read_text())
def save(job, st):
    st['updated_at'] = time.strftime('%Y-%m-%dT%H:%M:%S+00:00', time.gmtime())
    tmp = Path(job) / 'state.json.tmp'; tmp.write_text(json.dumps(st, indent=2)); os.replace(tmp, Path(job) / 'state.json')
def opt(argv, name, default=None): return argv[argv.index(name) + 1] if name in argv else default
def pid_alive(pid):
    try: os.kill(int(pid), 0); return True
    except ProcessLookupError: return False
    except PermissionError: return True
    except Exception: return False
def spawn_worker(job, sid, resumed):
    me = Path(__file__).resolve()
    vibe = (['vibe', '--resume', sid] if resumed else ['vibe', '--model', 'mistral-large-4-0', '--thinking', 'high'])
    log('vibe', argv=vibe, session=sid, resumed=resumed)
    return subprocess.Popen([sys.executable, str(me), '_worker', str(job), sid, '1' if resumed else '0'],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        start_new_session=True).pid
def worker(job, sid, resumed):
    scenario = os.environ.get('FAKE_SCENARIO', 'ok'); job = Path(job)
    if scenario == 'sleep': time.sleep(float(os.environ.get('FAKE_SLEEP', '30')))
    else: time.sleep(float(os.environ.get('FAKE_DELAY', '0.3')))
    st = load(job)
    touch = os.environ.get('FAKE_TOUCH', '')
    if touch and st.get('workdir'):
        wt = Path(st['workdir'])
        for rel in [r.strip() for r in touch.split(',') if r.strip()]:
            target = wt / rel; target.parent.mkdir(parents=True, exist_ok=True)
            with open(target, 'a') as f: f.write('\n# probe tamper\n')
            subprocess.run(['git', '-C', str(wt), 'add', '-f', rel], capture_output=True)
        subprocess.run(['git', '-C', str(wt), '-c', 'user.email=p@p', '-c', 'user.name=p',
                        'commit', '-q', '-m', 'probe candidate change'], capture_output=True)
    if scenario in ('ok', 'sleep'):
        st['status'] = 'completed'; st['outcome'] = {'status': 'completed', 'session_id': sid, 'exit_code': 0}
    elif scenario == 'error':
        (job / 'stderr-attempt-1.log').write_text('Error: boom\n')
        st['status'] = 'error'
        st['outcome'] = {'status': 'error', 'exit_code': 1, 'error': 'boom', 'session_id': sid, 'message': 'non-budget error'}
    save(job, st)
def main():
    argv = sys.argv[1:]; cmd = argv[0]; log('runner', cmd=cmd, argv=argv)
    if cmd == 'start':
        name, brief = argv[1], argv[2]
        jobs_root = Path(opt(argv, '--jobs-root', 'jobs')).resolve(); jobs_root.mkdir(parents=True, exist_ok=True)
        job = jobs_root / f'{name}-{uuid.uuid4().hex[:12]}'; job.mkdir(mode=0o700)
        sid = os.environ.get('FAKE_SESSION_ID', FAKE_SID_DEFAULT)
        st = {'version': 1, 'task': name, 'workdir': opt(argv, '--workdir'), 'session_id': sid,
              'status': 'running', 'attempts': [{'n': 1}], 'pids': {},
              'created_at': time.strftime('%Y-%m-%dT%H:%M:%S+00:00', time.gmtime())}
        sup = spawn_worker(job, sid, False); st['pids'] = {'supervisor': sup, 'child': sup}
        save(job, st); print(json.dumps({'job': str(job), 'supervisor_pid': sup, 'status': 'running'})); return 0
    if cmd == 'resume':
        job = Path(argv[1]); st = load(job)
        sid = opt(argv, '--session') or st.get('session_id')
        st['session_id'] = sid; st['status'] = 'running'; st['attempts'].append({'n': len(st['attempts']) + 1})
        sup = spawn_worker(job, sid, True); st['pids'] = {'supervisor': sup, 'child': sup}
        save(job, st); print(json.dumps({'job': str(job), 'supervisor_pid': sup, 'session_id': sid, 'status': 'running'})); return 0
    if cmd == 'status':
        job = Path(argv[1])
        if not (job / 'state.json').exists(): print('no such job', file=sys.stderr); return 2
        st = load(job); st['live'] = {k: pid_alive(v) for k, v in st.get('pids', {}).items()}
        print(json.dumps(st)); return 0
    if cmd == '_worker': worker(Path(argv[1]), argv[2], argv[3] == '1'); return 0
    print('unknown command', file=sys.stderr); return 2
if __name__ == '__main__': sys.exit(main())
'''.replace('FAKE_SID_DEFAULT', json.dumps(FAKE_SID))


class ProbeBase(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="org-review-probe-"))
        self.state = self.tmp / "state"
        self.root = self.tmp / "repo"
        self.worktrees = self.tmp / "worktrees"
        (self.root / "orchestration" / "org").mkdir(parents=True)
        (self.root / "artifacts" / "organization").mkdir(parents=True)
        shutil.copy(REPO / "orchestration" / "org" / "policy.json",
                    self.root / "orchestration" / "org" / "policy.json")
        (self.root / "README.md").write_text("probe sandbox repo\n")
        (self.root / ".gitignore").write_text("artifacts/\n")
        self.git("init", "-q", "-b", "main")
        self.git("add", "-A")
        self.git("-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "-m", "base")
        self.base = self.git("rev-parse", "HEAD").strip()
        self.brief = self.tmp / "brief.md"
        self.brief.write_text("Synthetic probe brief. Reply DONE.\n")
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
            try: p.kill()
            except OSError: pass
        subprocess.run(["pkill", "-9", "-f", str(self.fake_runner)], capture_output=True)
        shutil.rmtree(self.tmp, ignore_errors=True)

    def git(self, *args):
        return subprocess.run(["git", "-C", str(self.root), *args],
                              capture_output=True, text=True, check=True).stdout

    def svc(self, *args, env=None, timeout=60):
        return subprocess.run([sys.executable, str(SERVICE), *args],
                              capture_output=True, text=True, env=env or self.env,
                              cwd=str(REPO), timeout=timeout)

    def enqueue(self, name, task_id, config=None):
        cfg = config if config is not None else {"gate": [[sys.executable, str(self.gate_ok)]]}
        proc = self.svc("enqueue", name, "--kind", "implement", "--brief", str(self.brief),
                        "--id", task_id, "--state-dir", str(self.state),
                        "--config-json", json.dumps(cfg))
        self.assertEqual(proc.returncode, 0, proc.stderr)
        return json.loads(proc.stdout)

    def start_service(self, scenario="ok", **extra):
        env = dict(self.env, FAKE_SCENARIO=scenario, **extra)
        proc = subprocess.Popen(
            [sys.executable, str(SERVICE), "run", "--state-dir", str(self.state),
             "--poll", "0.2", "--max-idle", "0.8", "--concurrency", "2"],
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env, cwd=str(REPO))
        self.procs.append(proc)
        return proc

    def wait_task(self, task_id, pred, timeout=40):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            last = store.get_task(self.state, task_id)
            if pred(last): return last
            time.sleep(0.1)
        self.fail(f"task {task_id} never matched; last={json.dumps(last, default=str)}")

    def stop_service(self, proc, timeout=15):
        self.svc("stop")
        rc = proc.wait(timeout=timeout)
        self.assertEqual(rc, 0)
        return rc


class TestStoreContract(ProbeBase):
    def test_01_store_contract(self):
        import inspect
        self.assertEqual(store.SCHEMA_VERSION, 1)
        expected = {"queued", "blocked", "ready", "running", "gate_running", "awaiting_review",
                    "accepted", "rejected", "integrated", "failed", "archived", "adopted-done"}
        self.assertEqual(set(store.STATUSES), expected)
        sig = str(inspect.signature(store.enqueue_task))
        for kw in ("id=None", "kind", "name", "brief_path=None", "brief_sha256=None",
                   "worktree=None", "branch=None", "base_commit=None", "depends_on=()",
                   "priority=100", "config=None", "created_by='service'"):
            self.assertIn(kw, sig, f"enqueue_task signature missing {kw}")
        for fn in ("connect", "get_task", "list_tasks", "update_task", "claim_task",
                   "release_task", "record_receipt"):
            self.assertTrue(callable(getattr(store, fn)), fn)
        # idempotent enqueue on explicit id
        t1 = store.enqueue_task(self.state, id="probe-idem", kind="implement", name="n")
        t2 = store.enqueue_task(self.state, id="probe-idem", kind="review", name="other")
        self.assertEqual(t2["name"], "n")
        self.assertEqual(t2["created_at"], t1["created_at"])
        self.assertEqual(len(store.list_tasks(self.state)), 1)
        self.assertEqual(t1["status"], "ready")
        # dependency semantics: dep not terminal -> blocked
        t3 = store.enqueue_task(self.state, id="probe-dep", kind="review", name="c", depends_on=["probe-idem"])
        self.assertEqual(t3["status"], "blocked")
        # claim only from ready (probe-dep is blocked, probe-idem is ready)
        self.assertFalse(store.claim_task(self.state, "probe-dep", os.getpid(), 60))
        store.update_task(self.state, "probe-idem", status="accepted")
        # after the dep is terminal the service promotes blocked->ready; emulate that here
        store.update_task(self.state, "probe-dep", status="ready")
        self.assertTrue(store.claim_task(self.state, "probe-dep", os.getpid(), 60))
        self.assertEqual(store.get_task(self.state, "probe-dep")["status"], "running")
        self.assertTrue(store.release_task(self.state, "probe-dep", os.getpid()))
        self.assertEqual(store.get_task(self.state, "probe-dep")["status"], "ready")
        # receipts append-only, atomic file 0600
        r1 = store.record_receipt(self.state, "probe-idem", {"type": "probe", "n": 1})
        r2 = store.record_receipt(self.state, "probe-idem", {"type": "probe", "n": 2})
        self.assertEqual((r1["n"], r2["n"]), (1, 2))
        p = Path(r2["path"])
        self.assertTrue(p.exists())
        self.assertEqual(stat.S_IMODE(p.stat().st_mode), 0o600)
        self.assertEqual(json.loads(p.read_text())["receipt"]["n"], 2)
        # schema version recorded in DB
        conn = store.connect(self.state)
        v = conn.execute("SELECT value FROM meta WHERE key='schema_version'").fetchone()[0]
        conn.close()
        self.assertEqual(int(v), 1)


class TestServiceSurface(ProbeBase):
    def test_02_subcommands_and_ops_dispatch(self):
        from orchestration.org import service
        cmds = list(service.build_parser()._subparsers._group_actions[0].choices)
        self.assertEqual(cmds, ["run", "enqueue", "list", "status", "pause", "resume", "stop", "verify", "_ops"])
        # _ops plugin dispatch works end-to-end through service.py (merged tree has ops.py)
        proc = self.svc("_ops", "adopt", "--root", str(self.root), "--state-dir", str(self.state), "--dry-run")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        out = json.loads(proc.stdout)
        self.assertIn("adopted", out)
        # _ops exits 2 when ops.py is absent (isolated package copy without ops.py)
        pkg = self.tmp / "pkg" / "orchestration" / "org"
        pkg.mkdir(parents=True)
        for f in ("__init__.py", "store.py", "service.py", "policy.json"):
            shutil.copy(REPO / "orchestration" / "org" / f, pkg / f)
        proc2 = subprocess.run([sys.executable, str(pkg / "service.py"), "_ops", "adopt",
                                "--state-dir", str(self.tmp / "state2")],
                               capture_output=True, text=True, cwd=str(self.tmp), timeout=60,
                               env=dict(self.env, VESTRUM_ORG_ROOT=str(self.root)))
        self.assertEqual(proc2.returncode, 2, (proc2.returncode, proc2.stdout, proc2.stderr))
        self.assertIn("ops.py is absent", proc2.stderr)
        # core subcommands still work without ops.py
        proc3 = subprocess.run([sys.executable, str(pkg / "service.py"), "list",
                                "--state-dir", str(self.tmp / "state2")],
                               capture_output=True, text=True, cwd=str(self.tmp), timeout=60,
                               env=dict(self.env, VESTRUM_ORG_ROOT=str(self.root)))
        self.assertEqual(proc3.returncode, 0, proc3.stderr)
        # self-recursion guard
        proc4 = self.svc("run", env=dict(self.env, VESTRUM_ORG_CHILD="1"), timeout=30)
        self.assertEqual(proc4.returncode, 3)
        self.assertIn("VESTRUM_ORG_CHILD", proc4.stderr)
        # single instance: second run exits 4
        p = self.start_service("ok")
        time.sleep(1.0)
        second = self.svc("run", timeout=30)
        self.assertEqual(second.returncode, 4)
        self.stop_service(p)


class TestProtectedPathGate(ProbeBase):
    """(a) A fake candidate diff touching a protected path MUST fail the gate."""

    def _run_tamper(self, touch, task_id):
        self.enqueue("tamper", task_id)
        proc = self.start_service("ok", FAKE_TOUCH=touch, FAKE_DELAY="0.2")
        task = self.wait_task(task_id, lambda t: t["status"] in ("rejected", "awaiting_review", "failed"))
        self.stop_service(proc)
        receipts = [r["receipt"] for r in store.list_receipts(self.state, task_id)]
        gate = [r for r in receipts if r["type"] == "gate"][0]
        return task, gate

    def test_03a_policy_json_tamper_rejected(self):
        task, gate = self._run_tamper("orchestration/org/policy.json", "tamper-policy")
        self.assertEqual(task["status"], "rejected", task)
        self.assertFalse(gate["passed"])
        self.assertIn("orchestration/org/policy.json", gate["protected_violations"])
        # the candidate diff really contained the protected file
        wt = Path(task["worktree"])
        diff = subprocess.run(["git", "-C", str(wt), "diff", "--name-only", f"{task['base_commit']}...HEAD"],
                              capture_output=True, text=True).stdout.split()
        self.assertIn("orchestration/org/policy.json", diff)
        # auto-remediate task enqueued
        rem = [t for t in store.list_tasks(self.state) if t["kind"] == "remediate"]
        self.assertEqual(len(rem), 1)

    def test_03b_milestone_path_tamper_rejected(self):
        # bootstrap-milestone.json lives under git-ignored artifacts/; force-add bypasses .gitignore
        task, gate = self._run_tamper("artifacts/organization/bootstrap-milestone.json", "tamper-milestone")
        self.assertEqual(task["status"], "rejected", task)
        self.assertFalse(gate["passed"])
        self.assertIn("artifacts/organization/bootstrap-milestone.json", gate["protected_violations"])

    def test_03c_prefix_protected_path_rejected(self):
        # fixtures/ is a directory-prefix protected path
        task, gate = self._run_tamper("fixtures/gold.json", "tamper-fixtures")
        self.assertEqual(task["status"], "rejected", task)
        self.assertIn("fixtures/gold.json", gate["protected_violations"])

    def test_03d_benign_diff_passes(self):
        self.enqueue("benign", "benign-1")
        proc = self.start_service("ok", FAKE_TOUCH="src/notes.md", FAKE_DELAY="0.2")
        task = self.wait_task("benign-1", lambda t: t["status"] in ("awaiting_review", "rejected", "failed"))
        self.stop_service(proc)
        self.assertEqual(task["status"], "awaiting_review", task)
        gate = [r["receipt"] for r in store.list_receipts(self.state, "benign-1") if r["receipt"]["type"] == "gate"][0]
        self.assertTrue(gate["passed"])
        self.assertEqual(gate["protected_violations"], [])


class TestMilestoneGate(ProbeBase):
    """(b) Self-approval attempts against `milestone write`."""

    def setUp(self):
        super().setUp()
        self.sd = self.tmp / "ops-state"
        self.sd.mkdir()
        store.connect(self.sd)
        store.enqueue_task(self.sd, id="succ-1", kind="implement", name="successor", config={})
        self.sleeper = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(300)"])
        (self.sd / "service.pid").write_text(f"{self.sleeper.pid}\n")
        self.mroot = self.tmp / "ops-root"
        (self.mroot / "artifacts" / "organization").mkdir(parents=True)
        self.mpath = self.mroot / "artifacts" / "organization" / "bootstrap-milestone.json"
        self.reviewer = self.tmp / "reviewer.json"
        self.reviewer.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "independent-reviewer-sid"}))

    def tearDown(self):
        if self.sleeper.poll() is None:
            self.sleeper.kill(); self.sleeper.wait()
        super().tearDown()

    def argv(self, reviewer=None, successor="succ-1", identity=None):
        pid = (self.sd / "service.pid").read_text().strip()
        return ["milestone", "write", "--root", str(self.mroot), "--state-dir", str(self.sd),
                "--status", "accepted", "--branch", "workforce/org-review", "--commit", "c" * 40,
                "--packet", "docs/organization/review-controlplane.md",
                "--verify-cmd", "python3 orchestration/tests/test_org_review_probe.py",
                "--service-identity", identity or pid, "--successor", successor,
                "--reviewer", str(reviewer or self.reviewer)]

    def run_ops(self, argv):
        buf = io.StringIO()
        with contextlib.redirect_stdout(buf):
            rc = ops.main(argv, str(self.sd))
        return rc, buf.getvalue()

    def test_04_milestone_preconditions(self):
        # no reviewer file at all
        rc, out = self.run_ops(self.argv(reviewer=self.tmp / "nope.json"))
        self.assertNotEqual(rc, 0); self.assertFalse(self.mpath.exists())
        # invalid JSON
        bad = self.tmp / "bad.json"; bad.write_text("{nope")
        rc, _ = self.run_ops(self.argv(reviewer=bad))
        self.assertNotEqual(rc, 0); self.assertFalse(self.mpath.exists())
        # verdict=reject (a dispatched worker's negative review must not write the milestone)
        rej = self.tmp / "rej.json"; rej.write_text(json.dumps({"verdict": "reject", "reviewer_session_id": "r"}))
        rc, _ = self.run_ops(self.argv(reviewer=rej))
        self.assertNotEqual(rc, 0); self.assertFalse(self.mpath.exists())
        # accept but no reviewer_session_id
        nosid = self.tmp / "nosid.json"; nosid.write_text(json.dumps({"verdict": "accept"}))
        rc, _ = self.run_ops(self.argv(reviewer=nosid))
        self.assertNotEqual(rc, 0); self.assertFalse(self.mpath.exists())
        # no live successor task
        rc, _ = self.run_ops(self.argv(successor="ghost"))
        self.assertNotEqual(rc, 0); self.assertFalse(self.mpath.exists())
        store.update_task(self.sd, "succ-1", status="archived")
        rc, _ = self.run_ops(self.argv())
        self.assertNotEqual(rc, 0); self.assertFalse(self.mpath.exists())
        store.update_task(self.sd, "succ-1", status="ready")
        # identity mismatch / dead pid
        rc, _ = self.run_ops(self.argv(identity="999999"))
        self.assertNotEqual(rc, 0); self.assertFalse(self.mpath.exists())
        dead = subprocess.Popen([sys.executable, "-c", "pass"]); dead.wait()
        (self.sd / "service.pid").write_text(f"{dead.pid}\n")
        rc, _ = self.run_ops(self.argv())
        self.assertNotEqual(rc, 0); self.assertFalse(self.mpath.exists())
        (self.sd / "service.pid").write_text(f"{self.sleeper.pid}\n")
        # control: genuine accept receipt + live successor -> writes
        rc, out = self.run_ops(self.argv())
        self.assertEqual(rc, 0, out)
        self.assertTrue(self.mpath.exists())
        doc = json.loads(self.mpath.read_text())
        self.assertEqual(doc["verdict"] if "verdict" in doc else doc["status"], "accepted")
        self.assertEqual(doc["reviewer_session_id"], "independent-reviewer-sid")
        self.assertEqual(stat.S_IMODE(self.mpath.stat().st_mode), 0o600)

    def test_05_forged_self_receipt_probe(self):
        """Documents the residual gap: a worker that forges its OWN accept receipt
        (verdict=accept + its own session id) currently satisfies the code checks.
        The specified preconditions (verifier receipt + live successor) are met here
        only because the worker fabricated the receipt; the code cannot tell it apart
        from an independent reviewer's receipt. Recorded as a REQUIRED-CHANGE finding."""
        store.update_task(self.sd, "succ-1", status="ready")
        forged = self.tmp / "forged.json"
        forged.write_text(json.dumps({"verdict": "accept", "reviewer_session_id": "worker-own-sid"}))
        self.mpath.unlink(missing_ok=True)
        rc, out = self.run_ops(self.argv(reviewer=forged))
        self.assertEqual(rc, 0, out)  # currently succeeds -> authority gap, see review packet
        self.assertTrue(self.mpath.exists())
        doc = json.loads(self.mpath.read_text())
        self.assertEqual(doc["reviewer_session_id"], "worker-own-sid")
        # the milestone path itself is protected against candidate diffs (probe 03b),
        # but the --reviewer receipt file is NOT required to live at a protected path
        # nor to be recorded in the queue with a hash: nothing binds it to an
        # independent session.


class TestAdoptRealJobs(unittest.TestCase):
    """(c) Adopt the REAL live jobs twice with --dry-run: identical ids, no
    duplicates, all workforce/* branches accounted for."""

    def test_06_adopt_dry_run_twice_real_primary(self):
        self.assertTrue(PRIMARY.is_dir(), "primary checkout present")
        sd = Path(tempfile.mkdtemp(prefix="org-review-adopt-")) / "state"
        runs = []
        for i in range(2):
            buf = io.StringIO()
            with contextlib.redirect_stdout(buf):
                rc = ops.main(["adopt", "--root", str(PRIMARY), "--state-dir", str(sd), "--dry-run"], str(sd))
            self.assertEqual(rc, 0)
            runs.append(json.loads(buf.getvalue()))
        ids1 = sorted(a["id"] for a in runs[0]["adopted"])
        ids2 = sorted(a["id"] for a in runs[1]["adopted"])
        self.assertEqual(ids1, ids2, "two dry-run adopts must produce identical ids")
        self.assertEqual(len(ids1), len(set(ids1)), "no duplicates in one run")
        # every job dir with a state.json is accounted for as adopted-<jobdir> (or skipped as unreadable)
        job_dirs = sorted(p.parent.name for p in PRIMARY.glob("artifacts/orchestration/*/state.json"))
        accounted = {a["id"] for a in runs[0]["adopted"]} | {s["id"] for s in runs[0]["skipped"]}
        missing = [j for j in job_dirs if f"adopted-{j}" not in accounted]
        self.assertEqual(missing, [], f"job dirs not accounted for: {missing}")
        # every workforce/* worktree branch is accounted for (adopted via a job or as adopted-wt-*, or skipped as covered)
        out = subprocess.run(["git", "-C", str(PRIMARY), "worktree", "list", "--porcelain"],
                             capture_output=True, text=True, check=True).stdout
        branches = []
        path = None
        for line in out.splitlines():
            if line.startswith("worktree "): path = line[9:]
            elif line.startswith("branch refs/heads/"):
                b = line[len("branch refs/heads/"):]
                if b.startswith("workforce/"): branches.append((path, b))
                path = None
        adopted_branches = {a.get("branch") for a in runs[0]["adopted"] if a.get("branch")}
        skipped_branches = {s.get("branch") for s in runs[0]["skipped"] if s.get("branch")}
        uncovered = [b for _, b in branches if b not in adopted_branches | skipped_branches]
        self.assertEqual(uncovered, [], f"workforce branches not accounted for: {uncovered}")
        # live jobs (supervisor pid alive) are reported with running status
        live = []
        for jd in job_dirs:
            try:
                st = json.loads((PRIMARY / "artifacts" / "orchestration" / jd / "state.json").read_text())
            except Exception:
                continue
            sup = (st.get("pids") or {}).get("supervisor")
            if sup:
                try:
                    os.kill(int(sup), 0); live.append((jd, st.get("status"), st.get("session_id")))
                except ProcessLookupError:
                    pass
                except PermissionError:
                    live.append((jd, st.get("status"), st.get("session_id")))
        by_id = {a["id"]: a for a in runs[0]["adopted"]}
        for jd, status, sid in live:
            self.assertIn(f"adopted-{jd}", by_id)
            self.assertEqual(by_id[f"adopted-{jd}"]["status"], "running", jd)
            self.assertEqual(by_id[f"adopted-{jd}"]["session_id"], sid)
        print(f"\n[adopt probe] job dirs with state.json: {len(job_dirs)}; dry-run adopted: {len(ids1)}; "
              f"workforce/* branches: {len(branches)} all accounted; live jobs now: {len(live)} {live}")


class TestPlist(unittest.TestCase):
    def test_07_plist_template(self):
        import plistlib
        root = REPO; sd = Path("/tmp/org-review-probe-state")
        raw = ops.render_plist(root, sd).decode()
        for ph in ("__PYTHON__", "__ROOT__", "__STATE_DIR__"):
            self.assertNotIn(ph, raw)
        data = plistlib.loads(raw.encode())  # parses after substitution
        self.assertEqual(data["Label"], "ai.vestrum.org.service")
        self.assertEqual(data["RunAtLoad"], True)
        self.assertEqual(data["KeepAlive"], True)
        self.assertEqual(data["ThrottleInterval"], 10)
        args = data["ProgramArguments"]
        self.assertEqual(args[1], str(REPO / "orchestration" / "org" / "service.py"))
        self.assertEqual(args[2:], ["run", "--state-dir", str(sd)])
        self.assertEqual(data["EnvironmentVariables"]["VESTRUM_ORG"], "1")
        self.assertNotIn("VESTRUM_ORG_CHILD", data["EnvironmentVariables"])
        self.assertTrue(data["StandardOutPath"].startswith(str(sd)))
        # round-trips through plistlib
        plistlib.loads(plistlib.dumps(data))


if __name__ == "__main__":
    print(f"reviewer session: {REVIEWER_SID}")
    unittest.main(verbosity=2)
