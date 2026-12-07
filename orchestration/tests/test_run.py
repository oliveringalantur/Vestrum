#!/usr/bin/env python3
"""Tests for orchestration/run.py using the fake Vibe CLI (orchestration/tests/fake_vibe.py).

Run from the repository root:
    python3 orchestration/tests/test_run.py

All state goes to temporary directories (including VIBE_HOME, so the real
~/.vibe unified session index is never read or written) and every Vibe call
is the synthetic fake CLI — no real or recursive Vibe invocation happens.
Because fake_vibe.py is a static script, the test harness itself performs the
registration a real Vibe CLI does when a fresh session starts: JobCase
seeds/merges one entry per fresh session into the fake unified session index
(controlled by FAKE_REGISTER, pinned per FAKE_MODEL/FAKE_EFFORT, cwd = the
resolved job workdir), so resume validation and recovery see realistic index
data. Covered (18 tests): budget exhaustion with same-session resume,
resume validation fail-closed on absent/ambiguous/incorrect-model/live
sessions, same-directory session-ID recovery collisions, cancellation,
double launch, relative paths, early failure, and the pinned model/thinking
plus 160-turn/45-minute defaults with no price/token cap.
"""
import json
import os
import shutil
import stat
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
RUN = REPO / "orchestration" / "run.py"
FAKE = Path(__file__).resolve().parent / "fake_vibe.py"
FAKE_SID = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
HISTORICAL_SID = "123e4567-e89b-42d3-a456-426614174000"
OTHER_SID = "99999999-8888-4777-8666-555555555555"
PINNED_MODEL = "mistral-large-4-0"
PINNED_THINKING = "high"


def run_py(args, env, timeout=90, expect=None):
    proc = subprocess.run(
        [sys.executable, str(RUN), *args],
        capture_output=True, text=True, env=env, cwd=REPO, timeout=timeout,
    )
    if expect is not None:
        assert proc.returncode == expect, (proc.returncode, proc.stdout, proc.stderr)
    return proc


class JobCase(unittest.TestCase):
    def setUp(self):
        self.tmp = Path(tempfile.mkdtemp(prefix="orch-test-"))
        self.jobs = self.tmp / "jobs"
        self.ws = self.tmp / "ws"
        self.ws.mkdir()
        (self.ws / "note.txt").write_text("synthetic workspace\n")
        self.brief = self.tmp / "brief.txt"
        self.brief.write_text("Do the synthetic task. Reply DONE when finished.\n")
        self.calls = self.tmp / "calls.jsonl"
        # VIBE_HOME is isolated per test: the real ~/.vibe is never touched.
        self.env = dict(
            os.environ,
            FAKE_CALLS=str(self.calls),
            FAKE_SESSION_ID=FAKE_SID,
            VIBE_HOME=str(self.tmp / "vibe-home"),
            PATH=os.environ["PATH"],
        )

    def tearDown(self):
        shutil.rmtree(self.tmp, ignore_errors=True)

    def env_with(self, scenario, **extra):
        e = dict(self.env, FAKE_SCENARIO=scenario)
        e.update(extra)
        return e

    # ---- fake unified session index helpers -------------------------------

    def index_path(self):
        return Path(self.env["VIBE_HOME"]) / "logs" / "session" / "unified" / ".session-index.json"

    def make_entry(self, sid, cwd=None, model=PINNED_MODEL, effort=PINNED_THINKING,
                   status="idle", created_ms=None):
        return {
            "identity": {"depth": 0, "kind": "root", "parent_session_id": None,
                         "root_session_id": sid, "session_id": sid},
            "import_provenance": None,
            "key": {"journal_path": None, "journal_size": 0},
            "metadata": {"active_model": model, "reasoning_effort": effort,
                         "cwd": str(cwd) if cwd else str(self.ws.resolve()), "origin_cwd": None},
            "session": {"createdAt": created_ms if created_ms is not None else int(time.time() * 1000),
                        "id": sid, "status": {"type": status}},
            "session_id": sid,
        }

    def seed_index(self, entries):
        p = self.index_path()
        p.parent.mkdir(parents=True, exist_ok=True)
        p.write_text(json.dumps({"catalog_version": 1, "entries": entries}))

    def seed_lock(self, sid, pid=None):
        d = Path(self.env["VIBE_HOME"]) / "logs" / "session" / "active"
        d.mkdir(parents=True, exist_ok=True)
        (d / f"{sid}.lock.json").write_text(json.dumps({
            "acquired_at": "2026-12-06T00:00:00.000Z", "lease_version": 1,
            "process_id": pid if pid is not None else os.getpid(),
            "session_id": sid,
        }))

    def register_fake_session(self, env, sid=FAKE_SID):
        """Seed the fake unified session index entry for a fresh session.

        fake_vibe.py is a static script, so the harness performs the
        registration the real Vibe CLI does when a new (non---resume) session
        starts: one index entry with cwd = the resolved job workdir, pinned
        per FAKE_MODEL / FAKE_EFFORT (defaults: the required model and high
        effort). FAKE_REGISTER controls it (default "1", except the silent
        scenario where nothing durable is recorded: default "0"). Entries
        for other sessions already in the index are preserved.
        """
        scenario = env.get("FAKE_SCENARIO", "ok")
        register = env.get("FAKE_REGISTER", "0" if scenario == "limit_once_silent" else "1")
        if register != "1":
            return
        entry = self.make_entry(
            sid,
            cwd=self.ws.resolve(),  # run.py compares against the resolved workdir
            model=env.get("FAKE_MODEL", PINNED_MODEL),
            effort=env.get("FAKE_EFFORT", PINNED_THINKING),
        )
        p = self.index_path()
        p.parent.mkdir(parents=True, exist_ok=True)
        entries = []
        if p.exists():
            try:
                entries = json.loads(p.read_text()).get("entries", [])
            except ValueError:
                entries = []
        entries = [e for e in entries if e.get("session_id") != sid]
        entries.append(entry)
        p.write_text(json.dumps({"catalog_version": 1, "entries": entries}))

    # ---- job helpers -------------------------------------------------------

    def start(self, env, name="t", extra=()):
        self.register_fake_session(env)  # fresh session registers in the fake index
        return run_py(
            ["start", name, str(self.brief), "--jobs-root", str(self.jobs),
             "--workdir", str(self.ws), "--vibe", f"{sys.executable} {FAKE}",
             "--turns", "5", "--seconds", "60", *extra],
            env,
        )

    def calls_log(self):
        if not self.calls.exists():
            return []
        return [json.loads(l) for l in self.calls.read_text().splitlines() if l.strip()]

    def wait_state(self, job, pred, timeout=30):
        deadline = time.monotonic() + timeout
        last = None
        while time.monotonic() < deadline:
            last = json.loads((job / "state.json").read_text())
            if pred(last):
                return last
            time.sleep(0.2)
        self.fail(f"state never matched; last={json.dumps(last, indent=1)}")

    def start_and_get_job(self, env, name="t", extra=()):
        proc = self.start(env, name, extra)
        self.assertEqual(proc.returncode, 0, proc.stderr)
        info = json.loads(proc.stdout)
        self.assert_no_real_vibe(Path(info["job"]))
        return Path(info["job"]), info

    def assert_no_real_vibe(self, job=None):
        """Every recorded Vibe call went to the synthetic fake CLI.

        Only the fake writes FAKE_CALLS, so a non-empty call log plus a job
        state whose `vibe` is the fake command proves no real/recursive Vibe
        invocation happened. The log is written asynchronously right after
        spawn, so poll briefly.
        """
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            if self.calls.exists() and self.calls_log():
                break
            time.sleep(0.1)
        self.assertTrue(self.calls.exists() and self.calls_log(), "fake CLI never ran")
        if job is not None:
            state = json.loads((job / "state.json").read_text())
            self.assertIn("fake_vibe.py", state["vibe"])
        for c in self.calls_log():
            self.assertNotEqual(c["argv"][0], "vibe", c["argv"])


class LimitResumeSuccess(JobCase):
    def test_limit_then_same_session_resume_success(self):
        job, _ = self.start_and_get_job(self.env_with("limit_then_ok"))
        state = self.wait_state(job, lambda s: s["status"] in {"completed", "error", "resume_refused"})
        self.assertEqual(state["status"], "completed", state.get("outcome"))
        self.assertEqual(state["session_id"], FAKE_SID)
        self.assertEqual(len(state["attempts"]), 2)
        self.assertEqual(state["outcome"]["outcome"], "finished")
        self.assertEqual(state["outcome"]["session_id"], FAKE_SID)
        calls = self.calls_log()
        self.assertEqual(len(calls), 2)
        self.assertNotIn("--resume", calls[0]["argv"])
        ri = calls[1]["argv"].index("--resume")
        self.assertEqual(calls[1]["argv"][ri + 1], FAKE_SID)
        # pinning: fresh session carries the model/thinking flags; the resumed
        # attempt must NOT (vibe rejects --model with --resume) and is pinned
        # by fail-closed validation of the persisted session instead
        self.assertIn("--model", calls[0]["argv"])
        self.assertEqual(calls[0]["argv"][calls[0]["argv"].index("--model") + 1], PINNED_MODEL)
        self.assertEqual(calls[0]["argv"][calls[0]["argv"].index("--thinking") + 1], PINNED_THINKING)
        self.assertNotIn("--model", calls[1]["argv"])
        self.assertNotIn("--thinking", calls[1]["argv"])
        for att in state["attempts"]:
            self.assertEqual(att["model"], PINNED_MODEL)
            self.assertEqual(att["thinking"], PINNED_THINKING)
        self.assertEqual(state["attempts"][1]["session_validation"],
                         {"active_model": PINNED_MODEL, "reasoning_effort": PINNED_THINKING})
        # streaming NDJSON and separate stderr per attempt, export per attempt
        for n in (1, 2):
            events = (job / f"events-attempt-{n}.jsonl").read_text().splitlines()
            self.assertTrue(events)
            sid = json.loads(events[0])["sessionId"]
            self.assertEqual(sid, FAKE_SID)
            self.assertTrue((job / f"stderr-attempt-{n}.log").exists())
            exp = json.loads((job / f"export-attempt-{n}" / "export.json").read_text())
            self.assertIn(exp["outcome"], {"turn_limit", "finished"})
        # per-attempt budgets: fresh full budget, and no price/token caps passed
        for c in calls:
            self.assertIn("--max-turns", c["argv"])
            self.assertIn("--time-limit", c["argv"])
            self.assertNotIn("--max-price", c["argv"])
            self.assertNotIn("--max-tokens", c["argv"])
            oi = c["argv"].index("--output")
            self.assertEqual(c["argv"][oi + 1], "streaming")


class DefaultsAndPinning(JobCase):
    def test_default_budgets_and_pinned_model_no_caps(self):
        proc = run_py(
            ["start", "defaults", str(self.brief), "--jobs-root", str(self.jobs),
             "--workdir", str(self.ws), "--vibe", f"{sys.executable} {FAKE}"],
            self.env_with("ok"),
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        job = Path(json.loads(proc.stdout)["job"])
        state = self.wait_state(job, lambda s: s["status"] in {"completed", "error"})
        self.assertEqual(state["status"], "completed", state.get("outcome"))
        # 45 min / 160 turns defaults, kept
        self.assertEqual(state["budget"], {"turns": 160, "seconds": 2700})
        self.assertEqual(state["model"], PINNED_MODEL)
        self.assertEqual(state["thinking"], PINNED_THINKING)
        calls = self.calls_log()
        self.assertEqual(len(calls), 1)
        argv = calls[0]["argv"]
        self.assertEqual(argv[argv.index("--max-turns") + 1], "160")
        self.assertEqual(argv[argv.index("--time-limit") + 1], "2700")
        self.assertEqual(argv[argv.index("--model") + 1], PINNED_MODEL)
        self.assertEqual(argv[argv.index("--thinking") + 1], PINNED_THINKING)
        # no token/price cap is ever passed
        self.assertNotIn("--max-price", argv)
        self.assertNotIn("--max-tokens", argv)
        self.assert_no_real_vibe()


class ErrorNoResume(JobCase):
    def test_nonbudget_error_stops_without_resume(self):
        job, _ = self.start_and_get_job(self.env_with("error"))
        state = self.wait_state(job, lambda s: s["status"] in {"completed", "error"})
        self.assertEqual(state["status"], "error")
        self.assertEqual(len(state["attempts"]), 1)
        self.assertEqual(state["attempts"][0]["exit_code"], 1)
        self.assertEqual(len(self.calls_log()), 1)  # no automatic resume
        out = state["outcome"]
        self.assertIn("boom", out.get("error") or "")
        self.assertIn("no automatic resume", out["message"])


class DuplicateResumeAndCancel(JobCase):
    def test_duplicate_resume_rejected_and_cancel_stops(self):
        env = self.env_with("sleep", FAKE_SLEEP="30")
        job, info = self.start_and_get_job(env)
        self.wait_state(job, lambda s: s["status"] == "running" and s["pids"].get("child"))
        # duplicate resume while running must be refused, no second writer
        proc = run_py(["resume", str(job), "--workdir", str(self.ws),
                       "--vibe", f"{sys.executable} {FAKE}"], env, expect=1)
        self.assertIn("already running", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)
        state = json.loads((job / "state.json").read_text())
        self.assertEqual(state["pids"]["supervisor"], info["supervisor_pid"])
        # cancel stops the job without resume
        run_py(["cancel", str(job)], env, expect=0)
        state = self.wait_state(job, lambda s: s["status"] == "cancelled")
        self.assertEqual(len(state["attempts"]), 1)
        self.assertEqual(len(self.calls_log()), 1)
        child = state["pids"].get("child")
        deadline = time.monotonic() + 10
        while child and time.monotonic() < deadline:
            try:
                os.kill(child, 0)
                time.sleep(0.2)
            except ProcessLookupError:
                break
        else:
            self.fail("child still alive after cancel")


class InvalidArguments(JobCase):
    def test_invalid_arguments_rejected(self):
        base = ["start", "x", str(self.brief), "--jobs-root", str(self.jobs),
                "--workdir", str(self.ws), "--vibe", f"{sys.executable} {FAKE}"]
        env = self.env_with("ok")
        self.assertEqual(run_py(["start", "Bad Name", str(self.brief)], env).returncode, 2)
        self.assertEqual(run_py(base[:1] + ["x", str(self.brief), "--turns", "0",
                                            "--jobs-root", str(self.jobs)], env).returncode, 2)
        self.assertEqual(run_py(base + ["--seconds", "-5"], env).returncode, 2)
        self.assertEqual(run_py(base + ["--resume", "not-a-uuid"], env).returncode, 2)
        self.assertEqual(run_py(["start", "x", str(self.tmp / "missing.txt"),
                                 "--jobs-root", str(self.jobs)], env).returncode, 2)
        self.assertEqual(run_py(["resume", str(self.tmp / "nope")], env).returncode, 2)
        self.assertEqual(run_py(["status", str(self.tmp / "nope")], env).returncode, 2)
        self.assertFalse(self.jobs.exists())  # nothing created on invalid input
        self.assertFalse(self.calls.exists())  # early failure: nothing spawned

    def test_early_failure_before_any_artifact_on_refused_resume(self):
        # start --resume of a session absent from the index fails closed
        # BEFORE the job directory is created
        env = self.env_with("ok")
        proc = run_py(["start", "x", str(self.brief), "--jobs-root", str(self.jobs),
                        "--workdir", str(self.ws), "--vibe", f"{sys.executable} {FAKE}",
                        "--resume", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("fail closed", proc.stderr)
        self.assertFalse(self.jobs.exists())
        self.assertFalse(self.calls.exists())
        # start --resume of a LIVE session is refused, never taken over
        self.seed_index([self.make_entry(HISTORICAL_SID, status="running")])
        self.seed_lock(HISTORICAL_SID, pid=os.getpid())
        proc = run_py(["start", "x", str(self.brief), "--jobs-root", str(self.jobs),
                        "--workdir", str(self.ws), "--vibe", f"{sys.executable} {FAKE}",
                        "--resume", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("live", proc.stderr)
        self.assertFalse(self.jobs.exists())
        self.assertFalse(self.calls.exists())


class ProcessPersistence(JobCase):
    def test_start_returns_promptly_and_job_survives_caller_group(self):
        env = self.env_with("sleep", FAKE_SLEEP="25")
        t0 = time.monotonic()
        proc = subprocess.run(
            [sys.executable, str(RUN), "start", "persist", str(self.brief),
             "--jobs-root", str(self.jobs), "--workdir", str(self.ws),
             "--vibe", f"{sys.executable} {FAKE}", "--turns", "5", "--seconds", "60"],
            capture_output=True, text=True, env=env, cwd=REPO, timeout=20,
        )
        elapsed = time.monotonic() - t0
        self.assertEqual(proc.returncode, 0, proc.stderr)
        self.assertLess(elapsed, 15, "start must return promptly")
        info = json.loads(proc.stdout)
        job = Path(info["job"])
        state = json.loads((job / "state.json").read_text())
        sup = state["pids"]["supervisor"]
        self.wait_state(job, lambda s: s["status"] == "running" and s["pids"].get("child"))
        state = json.loads((job / "state.json").read_text())
        child = state["pids"]["child"]
        os.kill(sup, 0)
        os.kill(child, 0)
        # detached: the job is not in this test process's group/session, so a
        # shell execution-tool timeout killing the caller cannot kill the job
        self.assertNotEqual(os.getpgid(child), os.getpgid(0))
        self.assertEqual(os.getsid(sup), sup)
        self.assertNotEqual(os.getsid(sup), os.getsid(0))
        # private permissions
        self.assertEqual(stat.S_IMODE(job.stat().st_mode), 0o700)
        self.assertEqual(stat.S_IMODE((job / "state.json").stat().st_mode), 0o600)
        self.assertEqual(stat.S_IMODE((job / "brief.txt").stat().st_mode), 0o600)
        run_py(["cancel", str(job)], env, expect=0)
        self.wait_state(job, lambda s: s["status"] == "cancelled")


class UnknownSessionId(JobCase):
    def test_budget_exit_without_session_id_never_restarts(self):
        job, _ = self.start_and_get_job(self.env_with("limit_once_silent"))
        state = self.wait_state(job, lambda s: s["status"] not in {"starting", "running"})
        self.assertEqual(state["status"], "budget_exhausted_session_unknown")
        self.assertIsNone(state["session_id"])
        self.assertEqual(len(state["attempts"]), 1)
        self.assertEqual(len(self.calls_log()), 1)  # no from-scratch restart
        self.assertIn("NOT restarting from scratch", state["outcome"]["message"])
        # resume without a session id is refused with actionable status
        env = self.env_with("limit_once_silent")
        proc = run_py(["resume", str(job), "--workdir", str(self.ws),
                       "--vibe", f"{sys.executable} {FAKE}"], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("never", proc.stderr.lower())
        self.assertIn("--session", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)
        # explicit --session UUID attaches the historical session, but only
        # after fail-closed validation: seed the persisted session first
        self.seed_index([self.make_entry(HISTORICAL_SID)])
        proc = run_py(["resume", str(job), "--session", HISTORICAL_SID,
                       "--workdir", str(self.ws), "--vibe", f"{sys.executable} {FAKE}"],
                      self.env_with("limit_once_silent"), expect=0)
        self.wait_state(job, lambda s: s["status"] in {"completed", "error", "resume_refused"})
        state = json.loads((job / "state.json").read_text())
        self.assertEqual(state["status"], "completed")
        self.assertEqual(state["session_id"], HISTORICAL_SID)
        self.assertEqual(len(state["attempts"]), 2)
        calls = self.calls_log()
        ri = calls[1]["argv"].index("--resume")
        self.assertEqual(calls[1]["argv"][ri + 1], HISTORICAL_SID)

    def test_start_with_explicit_resume_uuid_for_historical_session(self):
        self.seed_index([self.make_entry(HISTORICAL_SID)])
        job, _ = self.start_and_get_job(self.env_with("limit_then_ok"),
                                        extra=["--resume", HISTORICAL_SID])
        state = self.wait_state(job, lambda s: s["status"] in {"completed", "error", "resume_refused"})
        self.assertEqual(state["status"], "completed")
        self.assertEqual(state["session_id"], HISTORICAL_SID)
        self.assertEqual(len(state["attempts"]), 1)  # resumed session finished at once
        calls = self.calls_log()
        ri = calls[0]["argv"].index("--resume")
        self.assertEqual(calls[0]["argv"][ri + 1], HISTORICAL_SID)
        self.assertNotIn("--model", calls[0]["argv"])  # vibe rejects --model with --resume


class ResumeValidationFailClosed(JobCase):
    """Incorrect model / absent / ambiguous / live sessions are never resumed."""

    def test_incorrect_model_stops_automatic_resume(self):
        env = self.env_with("limit_then_ok", FAKE_MODEL="some-other-model")
        job, _ = self.start_and_get_job(env)
        state = self.wait_state(job, lambda s: s["status"] in {"completed", "error", "resume_refused"})
        self.assertEqual(state["status"], "resume_refused", state.get("outcome"))
        self.assertEqual(state["session_id"], FAKE_SID)
        self.assertEqual(len(state["attempts"]), 1)
        calls = self.calls_log()
        self.assertEqual(len(calls), 1)  # no resumed attempt was launched
        self.assertNotIn("--resume", calls[0]["argv"])
        self.assertIn("active_model", state["outcome"]["reason"])
        self.assertIn("some-other-model", state["outcome"]["reason"])
        # fresh attempt itself was still pinned
        self.assertEqual(calls[0]["argv"][calls[0]["argv"].index("--model") + 1], PINNED_MODEL)

    def test_incorrect_reasoning_effort_stops_automatic_resume(self):
        env = self.env_with("limit_then_ok", FAKE_EFFORT="low")
        job, _ = self.start_and_get_job(env)
        state = self.wait_state(job, lambda s: s["status"] in {"completed", "error", "resume_refused"})
        self.assertEqual(state["status"], "resume_refused", state.get("outcome"))
        self.assertIn("reasoning_effort", state["outcome"]["reason"])
        self.assertEqual(len(self.calls_log()), 1)

    def test_manual_resume_refused_cases(self):
        # a completed job to resume onto
        job, _ = self.start_and_get_job(self.env_with("ok"))
        self.wait_state(job, lambda s: s["status"] == "completed")
        base = ["resume", str(job), "--workdir", str(self.ws),
                "--vibe", f"{sys.executable} {FAKE}"]
        env = self.env_with("ok")

        # absent from the index -> fail closed, nothing spawned
        proc = run_py(base + ["--session", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("fail closed", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)

        # incorrect model -> refused
        self.seed_index([self.make_entry(HISTORICAL_SID, model="wrong-model")])
        proc = run_py(base + ["--session", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("active_model", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)

        # incorrect effort -> refused
        self.seed_index([self.make_entry(HISTORICAL_SID, effort="medium")])
        proc = run_py(base + ["--session", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("reasoning_effort", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)

        # missing effort field -> refused (absent data fails closed)
        entry = self.make_entry(HISTORICAL_SID)
        del entry["metadata"]["reasoning_effort"]
        self.seed_index([entry])
        proc = run_py(base + ["--session", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("fail closed", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)

        # ambiguous duplicate index entries -> refused
        self.seed_index([self.make_entry(HISTORICAL_SID, model="model-a"),
                         self.make_entry(HISTORICAL_SID, model="model-b")])
        proc = run_py(base + ["--session", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("ambiguous", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)

        # unreadable index -> refused
        self.index_path().write_text("{not json")
        proc = run_py(base + ["--session", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("fail closed", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)

        # live session (index running + active lock with live pid) -> never taken over
        self.seed_index([self.make_entry(HISTORICAL_SID, status="running")])
        self.seed_lock(HISTORICAL_SID, pid=os.getpid())
        proc = run_py(base + ["--session", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("live", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)

        # and the correctly pinned idle session IS accepted (drop the stale lock)
        (Path(self.env["VIBE_HOME"]) / "logs" / "session" / "active" / f"{HISTORICAL_SID}.lock.json").unlink()
        self.seed_index([self.make_entry(HISTORICAL_SID)])
        proc = run_py(base + ["--session", HISTORICAL_SID], env, expect=0)
        self.wait_state(job, lambda s: s["status"] in {"completed", "error", "resume_refused"})
        state = json.loads((job / "state.json").read_text())
        self.assertEqual(state["status"], "completed")
        self.assertEqual(state["session_id"], HISTORICAL_SID)
        calls = self.calls_log()
        self.assertEqual(len(calls), 2)
        ri = calls[1]["argv"].index("--resume")
        self.assertEqual(calls[1]["argv"][ri + 1], HISTORICAL_SID)

    def test_resume_via_session_directory_when_index_lags(self):
        # Live-observed: a real session directory can exist while the unified
        # index has no entry for it (the standing manager's session). The
        # directory must positively pin BOTH model and effort; otherwise the
        # resume still fails closed.
        job, _ = self.start_and_get_job(self.env_with("ok"))
        self.wait_state(job, lambda s: s["status"] == "completed")
        base = ["resume", str(job), "--workdir", str(self.ws),
                "--vibe", f"{sys.executable} {FAKE}"]
        env = self.env_with("ok")
        self.seed_index([])  # index present, but no entry for HISTORICAL_SID

        def seed_dir(model, effort):
            d = Path(self.env["VIBE_HOME"]) / "logs" / "session" / "unified" / HISTORICAL_SID
            d.mkdir(parents=True, exist_ok=True)
            (d / "meta.json").write_text(json.dumps({
                "session_id": HISTORICAL_SID,
                "config": {"active_model": model, "model_name": model},
            }))
            (d / "listing-summary.json").write_text(
                json.dumps({"reasoning_effort": effort}))

        # no directory either -> refused, nothing spawned
        proc = run_py(base + ["--session", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("fail closed", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)

        # wrong model pinned in the directory -> refused
        seed_dir("wrong-model", PINNED_THINKING)
        proc = run_py(base + ["--session", HISTORICAL_SID], env)
        self.assertEqual(proc.returncode, 2)
        self.assertIn("active_model", proc.stderr)
        self.assertEqual(len(self.calls_log()), 1)

        # correctly pinned directory -> resume accepted
        seed_dir(PINNED_MODEL, PINNED_THINKING)
        proc = run_py(base + ["--session", HISTORICAL_SID], env, expect=0)
        self.wait_state(job, lambda s: s["status"] in {"completed", "error"})
        calls = self.calls_log()
        self.assertEqual(len(calls), 2)
        ri = calls[1]["argv"].index("--resume")
        self.assertEqual(calls[1]["argv"][ri + 1], HISTORICAL_SID)


class RecoverSessionIdCollision(JobCase):
    """Same-directory session-ID recovery requires positive evidence."""

    def test_single_unambiguous_candidate_is_recovered(self):
        env = self.env_with("limit_once_silent", FAKE_REGISTER="1")
        job, _ = self.start_and_get_job(env)
        state = self.wait_state(job, lambda s: s["status"] in {"completed", "error", "resume_refused",
                                                              "budget_exhausted_session_unknown"})
        self.assertEqual(state["status"], "completed", state.get("outcome"))
        self.assertEqual(state["session_id"], FAKE_SID)
        self.assertTrue(state.get("session_recovered"))
        self.assertEqual(len(state["attempts"]), 2)
        calls = self.calls_log()
        self.assertEqual(len(calls), 2)
        ri = calls[1]["argv"].index("--resume")
        self.assertEqual(calls[1]["argv"][ri + 1], FAKE_SID)

    def test_same_directory_collision_stops_safely(self):
        # two pinned non-live sessions in the same workdir within the window:
        # ambiguous -> never guess, stop safely
        env = self.env_with("limit_once_silent", FAKE_REGISTER="1")
        self.seed_index([self.make_entry(OTHER_SID)])  # collides with the fake's own entry
        job, _ = self.start_and_get_job(env)
        state = self.wait_state(job, lambda s: s["status"] not in {"starting", "running"})
        self.assertEqual(state["status"], "budget_exhausted_session_unknown")
        self.assertIsNone(state["session_id"])
        self.assertEqual(len(state["attempts"]), 1)
        calls = self.calls_log()
        self.assertEqual(len(calls), 1)
        self.assertNotIn("--resume", calls[0]["argv"])  # nothing was resumed

    def test_live_same_directory_session_is_never_recovered(self):
        # only a LIVE session shares the workdir: excluded, stop safely
        env = self.env_with("limit_once_silent")  # FAKE_REGISTER defaults to 0 here
        self.seed_index([self.make_entry(OTHER_SID, status="running")])
        self.seed_lock(OTHER_SID, pid=os.getpid())
        job, _ = self.start_and_get_job(env)
        state = self.wait_state(job, lambda s: s["status"] not in {"starting", "running"})
        self.assertEqual(state["status"], "budget_exhausted_session_unknown")
        calls = self.calls_log()
        self.assertEqual(len(calls), 1)
        for c in calls:
            self.assertNotIn("--resume", c["argv"])
            self.assertNotIn(OTHER_SID, json.dumps(c["argv"]))


class RelativePaths(JobCase):
    def test_relative_paths_resolve(self):
        env = self.env_with("ok")
        rel_brief = os.path.relpath(self.brief, REPO)
        rel_ws = os.path.relpath(self.ws, REPO)
        rel_jobs = os.path.relpath(self.jobs, REPO)
        proc = run_py(
            ["start", "rel", rel_brief, "--jobs-root", rel_jobs,
             "--workdir", rel_ws, "--vibe", f"{sys.executable} {FAKE}",
             "--turns", "5", "--seconds", "60"],
            env,
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        info = json.loads(proc.stdout)
        job = Path(info["job"])
        self.assertTrue(job.is_relative_to(self.jobs.resolve()))
        state = self.wait_state(job, lambda s: s["status"] in {"completed", "error"})
        self.assertEqual(state["status"], "completed", state.get("outcome"))
        self.assertEqual(state["workdir"], str(self.ws.resolve()))
        # status and resume with a relative job path
        rel_job = os.path.relpath(job, REPO)
        proc = run_py(["status", rel_job], env, expect=0)
        self.assertIn("completed", proc.stdout)
        proc = run_py(["status", rel_job, "--json"], env, expect=0)
        self.assertEqual(json.loads(proc.stdout)["status"], "completed")
        self.seed_index([self.make_entry(HISTORICAL_SID)])
        proc = run_py(["resume", rel_job, "--session", HISTORICAL_SID,
                       "--workdir", rel_ws, "--vibe", f"{sys.executable} {FAKE}"],
                      env, expect=0)
        self.wait_state(job, lambda s: s["status"] == "completed" and len(s["attempts"]) == 2)
        state = json.loads((job / "state.json").read_text())
        self.assertEqual(state["session_id"], HISTORICAL_SID)
        self.assertEqual(len(self.calls_log()), 2)
        self.assert_no_real_vibe()


class DoubleLaunch(JobCase):
    def test_concurrent_resume_yields_exactly_one_writer(self):
        env = self.env_with("sleep", FAKE_SLEEP="30")
        job, info = self.start_and_get_job(env)
        self.wait_state(job, lambda s: s["status"] == "running" and s["pids"].get("child"))
        run_py(["cancel", str(job)], env, expect=0)
        self.wait_state(job, lambda s: s["status"] == "cancelled")
        self.assertEqual(len(self.calls_log()), 1)
        # two concurrent resume launches on the same job
        resume_env = self.env_with("sleep", FAKE_SLEEP="3")
        cmd = [sys.executable, str(RUN), "resume", str(job),
               "--workdir", str(self.ws), "--vibe", f"{sys.executable} {FAKE}",
               "--turns", "5", "--seconds", "60"]
        procs = [subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  text=True, env=resume_env, cwd=REPO) for _ in range(2)]
        outs = [p.communicate(timeout=90) for p in procs]
        rcs = sorted(p.returncode for p in procs)
        self.assertEqual(rcs, [0, 1], [(p.returncode, o) for p, o in zip(procs, outs)])
        # exactly one new attempt was launched; the loser spawned no child
        # (poll: the winning fake child writes the call log just after spawn)
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline and len(self.calls_log()) < 2:
            time.sleep(0.1)
        calls = self.calls_log()
        self.assertEqual(len(calls), 2)
        resume_calls = [c for c in calls if "--resume" in c["argv"]]
        self.assertEqual(len(resume_calls), 1)
        state = self.wait_state(job, lambda s: s["status"] in {"completed", "error", "resume_refused"})
        self.assertEqual(state["status"], "completed", state.get("outcome"))
        self.assertEqual(len(state["attempts"]), 2)
        # the recorded supervisor is the winner of the lock race
        winner = [json.loads(o[0]) for p, o in zip(procs, outs) if p.returncode == 0][0]
        self.assertEqual(state["pids"]["supervisor"], winner["supervisor_pid"])
        self.assert_no_real_vibe()


class StatusOutput(JobCase):
    def test_status_json_and_text(self):
        job, _ = self.start_and_get_job(self.env_with("ok"))
        state = self.wait_state(job, lambda s: s["status"] == "completed")
        env = self.env_with("ok")
        proc = run_py(["status", str(job), "--json"], env, expect=0)
        data = json.loads(proc.stdout)
        self.assertEqual(data["status"], "completed")
        self.assertEqual(data["session_id"], FAKE_SID)
        self.assertIn("live", data)
        proc = run_py(["status", str(job)], env, expect=0)
        self.assertIn("session_id: " + FAKE_SID, proc.stdout)
        self.assertIn("done.", proc.stdout)


if __name__ == "__main__":
    unittest.main(verbosity=2)
