# Running and accepting delegated work

Run from the repository root in an environment containing only code and synthetic test data accessible to the coding agent. The launcher grants per-run tool approval, including shell commands. Its budgets constrain cost, turns and time; they do not sandbox the filesystem. Use a disposable checkout or separate OS profile for untrusted agents. Keep private mail outside the development environment.

```sh
python3 orchestration/run.py start passage orchestration/passage-task
python3 orchestration/run.py status artifacts/orchestration/JOB --json
python3 orchestration/run.py resume artifacts/orchestration/JOB --session SESSION_ID
python3 orchestration/run.py cancel artifacts/orchestration/JOB
```

The launcher prints its job directory under ignored `artifacts/orchestration/` (raw logs stay out of git). Each job directory holds `state.json` (atomic, 0600), `brief.txt`, per-attempt `events-attempt-N.jsonl` (streaming NDJSON), `stderr-attempt-N.log`, `export-attempt-N/export.json` and `supervisor.log`. `start` spawns a detached supervisor (`start_new_session`) and returns promptly, so a shell execution timeout that kills the caller's process group cannot kill the job. Inspect state.json, the source diff and the logs. A successful process exit does not establish that the objective passed. An interrupted run can have usable edits. Re-run the reviewer checks, then pass an explicit `--resume SESSION_ID` with a new brief, or start a fresh job from a verified checkpoint. Session exports are local, ignored and can contain sensitive environment context. Do not publish them.

## Workforce pin and resume identity enforcement

Every attempt is pinned to `mistral-large-4-0` with high reasoning effort (`REQUIRED_MODEL` / `REQUIRED_THINKING` in `run.py`). Vibe rejects `--model`/`--thinking` together with `--resume` ("only applies to a new session"), so the pin is enforced two ways: fresh sessions are launched with `--model mistral-large-4-0 --thinking high`, and EVERY resume — manual `resume` / `start --resume` or the automatic budget-exhaustion continuation — first validates the persisted session in Vibe's unified session index (`$VIBE_HOME/logs/session/unified/.session-index.json`). The validation fails closed: the session must be present, its `metadata.active_model` must be exactly `mistral-large-4-0` and its `metadata.reasoning_effort` exactly `high`, unambiguous across duplicate index entries, a well-formed UUID, and not live elsewhere (index status `running`, or an active lock in `logs/session/active/` naming a live foreign pid). A live session — including an interactive session in the same worktree — is never taken over. Absent, unreadable or ambiguous data refuses the resume (`resume_refused`, exit 2 before anything is spawned or any job directory is created) instead of guessing. The `--model` CLI flag is still accepted for compatibility but any value other than `mistral-large-4-0` is rejected.

## Budgets and continuation

Per attempt the defaults are 160 turns and 45 minutes (`--turns`, `--seconds`); no `--max-price` or `--max-tokens` cap is ever passed. On budget exhaustion (Vibe exit 3, outcome `turn_limit`/`deadline`) the supervisor automatically resumes the SAME session ID with a fresh full budget, with no cap on the number of continuations; that automatic continuation passes through the same fail-closed validation above. Completion, user cancellation (`cancel`) or any non-budget error stop the job. An exclusive `flock` on the job directory guarantees a single writer: concurrent `resume` launches produce exactly one running supervisor. If the session ID is unknown after a silent budget exit, the job stops in `budget_exhausted_session_unknown` and is never restarted from scratch; workspace edits are preserved.

Session-ID recovery after a silent exit requires positive evidence: exactly one index entry whose `cwd` equals the job workdir, created within the job's time window, pinned to the required model/effort, a well-formed UUID and not live. Zero or several candidates (for example another session that merely shares the directory) stop safely; a same-directory session is never guessed.

## Service re-attach inherits the enforcement

`orchestration/org/service.py` dispatches bounded jobs through this runner (`start`, `resume --session <sid>`, `status --json`) and re-attaches to the SAME recorded session after a supervisor death or service restart — never from scratch. Because every re-attach goes through `run.py resume`, the service's automatic re-attach inherits the exact session-identity and model/effort validation above; when validation refuses, the runner exits 2 with an actionable message and the service records a failure receipt instead of restarting anything.

## Tests

```sh
python3 orchestration/tests/test_run.py     # 18 tests
python3 orchestration/tests/test_org_service.py   # 15 tests, service control plane
```

The runner suite drives `run.py` only through the synthetic fake CLI `orchestration/tests/fake_vibe.py` (scenarios: finish, exhaustion-then-resume, silent exhaustion, error, sleep/cancel, plus wrong-model, live-session, same-directory-collision and double-launch cases). Each test sets `VIBE_HOME` to a temporary directory and seeds the fake unified session index itself (the registration a real Vibe performs when a fresh session starts), so the real `~/.vibe` index is never read or written and no real or recursive Vibe call is made — the fake's call log proves which CLI ran. Coverage: budget exhaustion with same-session resume, fail-closed resume validation on absent/ambiguous/incorrect-model/incorrect-effort/live sessions (manual and automatic), same-directory recovery collisions, cancellation, double launch, relative paths, early failure before any artifact is created, and the 160-turn/45-minute defaults with the pinned model and no price/token cap. The service suite injects a fake runner via `VESTRUM_ORG_RUNNER` and is unaffected by runner internals.

Use a separate commit as the review reference. Once that commit contains the gate, run the reviewed copy against the candidate checkout:

```sh
base=$(git rev-parse HEAD)
# Capture base BEFORE delegation; keep the value outside the candidate checkout.
review_dir=$(mktemp -d)
gate="$review_dir/gate.mjs"
git show "$base:scripts/review-gate.mjs" > "$gate"
node "$gate" "$base"
```

A flagged evaluation change requires independent human/principal review before adoption. Rerun checks directly; do not take a candidate's own test logs as the verdict. Reserve new counterexamples outside the implementation checkout until the candidate is ready. Promote them to regression data after review. Keep protected corpora synthetic. A Git diff guard detects changes relative to a trusted revision. It cannot provide secrecy, authenticate a developer, or isolate code execution.

The task briefs here reproduce the scope of the first batch. Use the persistent decision record in docs/ORCHESTRATION.md to choose the next objective.
