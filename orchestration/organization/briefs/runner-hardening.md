# Task: Reconcile the hardened supervisor runner into main (18 tests, fail-closed resume identity)

You are a fresh Large 4 implementer session (launcher pins `mistral-large-4-0`, `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically — continue seamlessly). Synthetic data only. No remote pushes. Work only in your worktree; commit on `workforce/runner-hardened`.

## Read first (in your worktree)
- `AGENTS.md`, `orchestration/README.md`, `orchestration/run.py`, `orchestration/tests/test_run.py`, `orchestration/tests/fake_vibe.py`
- The hardened mirror (READ-ONLY source): `/Users/oliver/.codex/worktrees/vestrum-supervisor/VestrumApp/orchestration/run.py` and `.../orchestration/tests/test_run.py` (uncommitted working-tree changes there; sha256 of run.py = `2fae340cc8ec6391dbd96b6e6f4c287f9d22aa58d1dd231830ad7fa2e221df02`). It has 18 tests vs main's 8 and fail-closed resume validation. `diff` it against your checked-out main versions to see everything.
- `docs/WORKFORCE.md` "Independent findings" (the review found the old fallback could select a session by directory+timestamp alone; the hardening fixes exactly that)

## Problem to resolve
The bootstrap packet said main ran only 8 runner tests while the hardened supervisor branch has 18. The principal requires: persisted `mistral-large-4-0` + `high` and EXACT session identity enforced on manual AND automatic resumes. Resolve by making main's runner the hardened one.

## Requirements
1. Merge the supervisor mirror's `run.py` and `test_run.py` into your branch so that `python3 orchestration/tests/test_run.py` on your branch runs **18 tests, all passing**. Preserve main's features that the mirror lacks (check the diff carefully both ways: main has e.g. unique tmp names? — reconcile, do not blindly copy one side; the result must contain the hardened validation AND main's fixes).
2. The enforced invariants (must be visibly in the code and covered by tests):
   - `REQUIRED_MODEL = "mistral-large-4-0"`, `REQUIRED_THINKING = "high"`: fresh sessions pass `--model`/`--thinking`; EVERY resume (manual `run.py resume --session …` AND automatic budget-exhaustion continuation) validates the persisted session in Vibe's unified session index (`$VIBE_HOME/logs/session/unified/.session-index.json`): present, `metadata.active_model` exactly `mistral-large-4-0`, `metadata.reasoning_effort` exactly `high`, unambiguous across duplicate entries, well-formed UUID, and NOT live elsewhere (index status running / live foreign lock pid) — fail closed (stop safely, actionable status) rather than guessing.
   - Session-ID recovery after a silent budget exit requires positive evidence: exactly one index entry matching the job workdir within the job's time window, pinned to the required model/effort, not live. Zero or several → `budget_exhausted_session_unknown`; never restart from scratch; never take over a live session (including an interactive session in the same worktree).
   - No `--max-price`/`--max-tokens`; budgets default 160 turns / 2700 s.
3. Keep the CLI contract identical (start/status/resume/cancel/_supervise, same flags, same state.json schema fields the service relies on: status, pids, session_id, attempts, outcome) — `orchestration/org/service.py` dispatches through this runner; do NOT edit service.py, but verify by reading it that your runner remains compatible (same stdout JSON shape for `status --json`, same exit codes 0/3, same export.json fields).
4. Update `orchestration/README.md`: document the 18-test suite and the resume identity/model enforcement (manual and automatic), and that the service's automatic re-attach inherits it.
5. Run the FULL suite on your branch: `python3 orchestration/tests/test_run.py` (18/18) and also `python3 orchestration/tests/test_org_service.py` (must stay green against your runner — it injects fake runners, so it should be unaffected; confirm).

## Boundaries
- Edit ONLY: `orchestration/run.py`, `orchestration/tests/test_run.py`, `orchestration/README.md`. Do NOT touch orchestration/org/*, product code, fixtures, evaluation. Commit on `workforce/runner-hardened`; do not merge to main. Acceptance by a separate independent reviewer. Final message: test counts + results, commit sha, session id, any behavior you deliberately kept from either side and why.
