#!/usr/bin/env python3
"""Fake Vibe CLI for orchestration tests. Emits the observed 3.1.4 shapes:
NDJSON journal lines with sessionId on stdout, export.json in --output-dir,
exit 0 finished / exit 3 budget / exit 1 usage error. Scenario via FAKE_SCENARIO,
call log via FAKE_CALLS."""
import json
import os
import signal
import sys
import time
from pathlib import Path


def opt(argv, name, default=None):
    return argv[argv.index(name) + 1] if name in argv else default


def main():
    argv = sys.argv[1:]
    calls = os.environ.get("FAKE_CALLS")
    if calls:
        with open(calls, "a") as f:
            f.write(json.dumps({"argv": argv, "ts": time.time()}) + "\n")
    scenario = os.environ.get("FAKE_SCENARIO", "ok")
    sid = opt(argv, "--resume") or os.environ.get("FAKE_SESSION_ID") or "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee"
    outdir = Path(opt(argv, "--output-dir", "/tmp/fake-out"))
    outdir.mkdir(parents=True, exist_ok=True)
    export = {
        "schema_version": 1, "vibe_version": "3.1.4", "session_id": sid,
        "outcome": None, "stop_reason": None, "exit_code": 0, "error": None,
        "limits": {"max_turns": opt(argv, "--max-turns"), "max_price": None,
                   "max_tokens": None, "time_limit_s": opt(argv, "--time-limit")},
        "usage": {"input_tokens": 1, "output_tokens": 1, "cached_input_tokens": 0, "total_tokens": 2},
        "cost_usd": 0.0,
    }

    def emit():
        for i, role in enumerate(["user", "assistant"]):
            print(json.dumps({
                "id": f"{role}-x-{i}", "sessionId": sid, "turnId": "turn-x",
                "type": "message", "role": role,
                "content": [{"type": "text", "text": "x"}],
                "outcome": {"type": "committed"} if role == "assistant" else None,
            }), flush=True)

    def write_export(**kw):
        export.update(kw)
        (outdir / "export.json").write_text(json.dumps(export))

    if scenario == "sleep":
        emit()
        write_export(outcome="running")

        def on_term(signum, frame):
            write_export(outcome="deadline", stop_reason="interrupted", exit_code=3)
            sys.exit(3)

        signal.signal(signal.SIGTERM, on_term)
        time.sleep(float(os.environ.get("FAKE_SLEEP", "30")))
        write_export(outcome="finished", exit_code=0)
        sys.exit(0)
    if scenario == "ok":
        emit()
        write_export(outcome="finished", exit_code=0)
        sys.exit(0)
    if scenario == "limit_then_ok":
        if "--resume" in argv:
            emit()
            write_export(outcome="finished", exit_code=0)
            sys.exit(0)
        emit()
        write_export(outcome="turn_limit", stop_reason="limit", exit_code=3)
        sys.exit(3)
    if scenario == "limit_once_silent":
        # Interrupted before the first commit: no stream lines, null session id.
        if "--resume" in argv:
            emit()
            write_export(outcome="finished", exit_code=0)
            sys.exit(0)
        write_export(outcome="deadline", exit_code=3, session_id=None)
        sys.exit(3)
    if scenario == "error":
        write_export(outcome="usage_error", exit_code=1,
                     error={"message": "boom"}, session_id=None)
        sys.exit(1)
    sys.exit(2)


if __name__ == "__main__":
    main()
