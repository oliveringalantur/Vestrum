# Task: Independent acceptance review of the standing-manager loop + hardened runner

You are a fresh Large 4 reviewer session with INDEPENDENT ACCEPTANCE AUTHORITY. Launcher pins `mistral-large-4-0` `--thinking high`; 45 min / 160 turns per attempt; on budget exhaustion the SAME session resumes automatically — continue seamlessly. Synthetic data only. No remote pushes. No service installation. Sandbox/tmp only.

## Read first (in your worktree)
- `AGENTS.md`, `orchestration/organization/mandate.md`, the principal's standing-manager directive (in `orchestration/organization/briefs/` context and `docs/organization/BOOTSTRAP-PACKET.md`)
- Candidate branches (local, shared): `workforce/org-standing` (standing manager loop: manager.py, store/service/ops changes, manager-standing brief, policy.json, test_org_manager.py, docs) and `workforce/runner-hardened` (run.py + test_run.py reconciled to 18 tests with fail-closed resume identity/model/effort enforcement). Inspect with `git log main..<branch>` and `git diff main...<branch>`.
- Current control plane on main: `orchestration/org/*`, `orchestration/run.py`, `orchestration/tests/*`, `docs/organization/*`.
- IMPORTANT runner note: the committed run.py on main is the 8-test version; the hardened supervisor mirror lives read-only at `/Users/oliver/.codex/worktrees/vestrum-supervisor/VestrumApp/orchestration/run.py`. The `workforce/runner-hardened` branch should reconcile them. For raw-runner tests copy files into tmp sandboxes; never modify the primary checkout.

## Your job
Verdict `accept` | `accept-with-conditions` | `reject` on BOTH branches, with fresh evidence. Pay special attention to the principal's requirements:

1. **Wake-up determinism**: manager dispatch is triggered ONLY by actionable queue events, never timers; prove with fake vibe + tmp state dir: awaiting_review event → exactly one manager start; second event while running → no second dispatch (dedup via claim/lease); manager finished → next event resumes `--resume <same sid>`; idle queue → no dispatch + heartbeat gaps grow (no spin); manager spawn failures → backoff + cap, attempts ≤ cap+1.
2. **Resume identity**: the hardened runner must enforce `mistral-large-4-0`/`high` and exact session UUID on manual `run.py resume` AND automatic budget-exhaustion resume, fail closed on absent/ambiguous/live sessions, never restart from scratch, never take over a live session. Write adversarial probes with a fake unified index (e.g. `$VIBE_HOME` pointed at a tmp dir): resume of a session whose persisted model is wrong → refused; duplicate ambiguous index entries → refused; session live elsewhere → refused; well-formed idle pinned session → allowed. Runner suite must be 18/18 on the branch.
3. **Integration gate**: service must integrate only on reviewer accept receipt whose reviewed commit == exact branch tip + passed gate receipt + no protected-path changes in the merge; probe: wrong-sha accept → refused + remediate; protected-path merge → blocked. Manager memory file written atomically with session_id/last_event_id/decisions/escalations.
4. **Escalation**: security/sensitive-ownership decisions recorded as escalations, tasks stay gated; probe that a manager cannot self-approve integration.
5. **Milestone --out**: preconditions (verifier receipt, non-review successor, pinned root, service identity) enforced for `standing-manager-milestone.json` too; probe escapes fail closed.
6. **No regressions**: `test_org_service.py` (15/15), `test_org_ops.py` (10/10 real store), `test_run.py` (18/18 on runner-hardened), `test_org_manager.py` all pass; CLI contracts of run.py and service.py unchanged where the other component depends on them.
7. **Runner reconciliation quality**: diff main vs supervisor-mirror vs runner-hardened run.py; confirm nothing from main was lost (e.g. unique tmp names) and the 18 tests cover the new invariants.

## Deliverables (commit on `workforce/standing-review`)
- `docs/organization/review-standing-manager.md` — compact signed packet: per-requirement verdicts with evidence hashes, adversarial probe results, residual risks, verdict.
- `orchestration/organization/review-standing-manager.receipt.json` — {schema_version:1, verdict, reviewer_session_id (YOUR OWN top-level Vibe session UUID — verify it exists in `$VIBE_HOME/logs/session/unified/.session-index.json` with cwd = your workdir, model mistral-large-4-0, effort high; do NOT cite a child-agent or chat id), reviewed:{org-standing: sha, runner-hardened: sha}, tests:[...], probes:[...], required_changes:[...], signed_at}.
- Do not modify candidate branches; do not merge to main. Final message: verdict, SHAs, receipt path, session id, test summary.
