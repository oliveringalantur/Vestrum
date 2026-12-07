# Independent acceptance review #2 — remediation of findings F1–F5

- **Reviewer session (independent acceptance authority, reviewer #2):** `3ee236fc-ebbe-dec1-986a-76a06c2270f9` (job `org-review2-aae8907d3d4e`, workdir `…/vestrum-org-review2/VestrumApp`, unified index confirms `mistral-large-4-0` / `high`, 160 turns / 2700 s)
- **Signed at:** 2026-12-06T10:40:05Z
- **Verdict:** **`accept-with-conditions`** — all five findings are closed against the real runner/service with fresh live evidence; two residual edges found by fresh adversarial probing are listed under Residual risks and are the conditions.
- **Machine-readable receipt:** `orchestration/organization/review-controlplane-2.receipt.json`
- **Reviewed revisions:** `workforce/org-core-remediate` `35b58e86807d46803310380fd0bb09a84716e995` (F1, F2-writer, F3), `workforce/org-ops-remediate` `1a713256036f2bb190c1020cc9da312750061a56` (F2-reader, F4, F5), review #1 `workforce/org-review` `162540e5132533af3eac8c599529f24d4f255e99`. Candidate branches were not modified; the merge used for testing was a scratch tree in `/tmp/orgreview2` only.

## Method

Scratch sandboxes in `/tmp/orgreview2` built with `git archive`: `core` (@org-core-remediate), `ops` (@org-ops-remediate), `merged` (ops-remediate tree + core-remediate `orchestration/org/{store,service,policy,__init__}` + both test suites + review #1 probe). The **live finalized runner** was copied read-only from the primary checkout `/Users/oliver/Projects/VestrumApp/orchestration/run.py` (sha256 `a2fad49448dfd5ce0e6f3cd5c88929cc8ce7cdac295579917c902670c45c1562`; the newer mirror in the `vestrum-supervisor` worktree is `2fae340cc8ec6391dbd96b6e6f4c287f9d22aa58d1dd231830ad7fa2e221df02` and additionally fail-closes resume model validation; its 18-test suite passes too). Sandboxes were git-initialized; all live runs used `fake_vibe.py` via `VESTRUM_ORG_VIBE`, tmp state dirs, `VIBE_HOME`/`FAKE_CALLS` redirected. No shim was placed around the runner at any point. Synthetic data only; no remote pushes; nothing installed as a system service.

## Per-finding verdicts

### F1 — runner stdout parsing — **CLOSED**
- Real `run.py status <job> --json` against a real fake-vibe job prints a **72-line indented document, last line `}`** (sha256 `4efe054a5a1916ae4837734b97b53b50883e1dcba93ed04b9072ae17111e1440`); the pre-F1 parse `json.loads(stdout.strip().splitlines()[-1])` raises `JSONDecodeError` on it, the remediated `json.loads(proc.stdout)` parses it (status `completed`, session_id present).
- Live, **no shim**: `service.py run` (core-remediate) + real runner + fake_vibe in a tmp state dir: task transitioned `ready → running → gate_running → awaiting_review` with a `gate` receipt `passed=true` (`output_sha256=084c799cd551dd1d8d5c5f9a5d593b2e931f5e36122ee5c793c1d08a19839cc0`); a second run reached `rejected` with a gate receipt when the (default, heavy) gate failed — both terminal transitions work. Receipts observed: `worktree, start, [recovered, resume,] gate`.
- Grep: no `splitlines()[-1]` remains; the only `splitlines()` uses left (`service.py:386,:649`, `ops.py:510`) parse `git worktree list`/`git diff --name-only` listings, never runner JSON. All three runner-output parses (`runner_status`, `dispatch_one`, `reattach`) now do `json.loads(proc.stdout)` full-document.
- Evidence: `livea_status4.json` sha `24a43b046cc0fb5e92dc9c439a174c8392787bd4cc729f98b76b27fa2c452125`; `livek2.json` sha `c4e38a4c010ebe1a43aa39ef761cbe1c9ce4bdc501d8fcb9dfff4fb553b7eac0`.

### F2 — service.pid format — **CLOSED**
- Live service writes plain `43263\n` (od-verified); `int()`, `ops._read_pid_file`, `detach.read_pid` all parse it.
- Parse matrix: plain, JSON object `{"pid":…}`, and JSON int are accepted by **both** `ops._parse_pid_text` and `detach._parse_pid_text`; garbage/empty raise `ValueError` (fail closed).
- Live `ops.verify_restart` (injected fake restart/verify = faked launchctl, **real pid file**): `ok=true`, checks `{new_pid_differs: true, new_pid_alive: true, heartbeat_refreshed_within_60s: true, service_verify_ok: true}`, old=real service pid. `detach.py status --state-dir` against the real pid file: rc=0, `{"pid": 43263, "alive": true}`.
- (First attempt returned `ok=false` only because the service was blocked inside a long gate so the heartbeat was stale — correct fail-closed behavior, not a pid-format issue.)

### F3 — pre-existing branch — **CLOSED** (residual edge R2 below)
- Branch `workforce/live-f3` pre-created (with clean worktree metadata): enqueue → dispatch **succeeded** (attempts=1, cf=0) with worktree receipt `reused_branch=true`, reason `branch workforce/live-f3 already existed; checked it out into the new worktree without -b`, then `awaiting_review`. No failure-cap burn.
- Reuse variants (existing path on branch, another worktree on branch, suffixed path on branch conflict) are covered by `test_n` in the 14/14 suite.

### F4 — milestone authority gate — **CLOSED for the specified attack surface** (residual edge R1 below)
Review #1 `test_05` replay and additional probes, all run with the state dir inside a git checkout (the new gate pins `--root` to its toplevel), real plain pid file, live successor — **all rc=2 with nothing written**:
| # | Attempt | Result |
|---|---|---|
| A | worker-forged accept receipt, not recorded (test_05 replay) | BLOCKED: "not authenticated: neither a committed review-*.receipt.json … nor recorded (sha256) as a receipt on a review task" |
| B | receipt sha256 recorded on a **non-review** task only | BLOCKED (same message) |
| C | authenticated on review task, but `reviewer_session_id` == candidate task session id | BLOCKED: "self-approval rejected" |
| D | `reviewer_session_id` == successor task session id | BLOCKED: "self-approval rejected" |
| E | `--root` = another checkout / non-git dir | BLOCKED: "not the primary checkout (git rev-parse --show-toplevel of the state dir)" |
| F | path matches `orchestration/organization/review-*.receipt.json` but not git-committed (and not in store) | BLOCKED: not authenticated (`git ls-files --error-unmatch` guard) |
| G | `artifacts/organization` symlinked outside root | BLOCKED: state dir not inside a git checkout / path resolution refused |
| H | **happy**: genuine accept receipt whose sha256 is recorded on a `kind=review` task | rc=0; milestone written atomically (`os.replace`, mode `0600`, no `.tmp` leftovers), all fields present (`schema_version, status, branch, commit, packet, verification_command, service_identity, successor_task_id, candidate_task_id, reviewer_receipt, reviewer_receipt_sha256, reviewer_session_id, written_at`), successor got a `milestone` receipt; milestone sha256 `7788a0e52671340b7044a87fb0a77c10155a7377676c74e0283a7bdaa0096622` |
| I | **happy**: committed protected `review-*.receipt.json` path | rc=0 |

Evidence: `/tmp/orgreview2/f4_results.json` sha `4bd9114433004f577c7ca7517c57c5e6cecb6412fac839c77dd574a715fa2a51`.
**Where the invariant lives (code):** `store.record_receipt` has no CLI; the only writers are (1) `service.py`'s own loop, which records receipts only on the task it is currently processing (`service.py:345–807`), and (2) the hidden `service.py _ops` plugin surface → `ops.py`, whose only `record_receipt` calls are `adopt` (on `adopted-*` tasks that same call creates, `ops.py:605,617`) and `milestone write` (on `--successor`, `ops.py:897`) — and `milestone write` itself refuses to run without an already-authenticated reviewer receipt (precondition (i)). So before any genuine review exists, no worker-reachable command can put a value on a `kind=review` task's receipts; that is what makes probe A/B fail closed.

### F5 — docs vs store — **CLOSED**
`docs/organization/README.md` "Queue schema summary" now lists all 12 `store.STATUSES` including `adopted-done` (programmatic diff: missing = []).

## Regression (merged scratch tree, real store mode)
| Suite | Result | Output sha256 |
|---|---|---|
| `test_org_service.py` @core-remediate sandbox | PASS 14/14 rc=0 | `f406de0a0240090ca263f1596689ae812f64dac1cd91feac86d7004653cb1789` |
| `test_org_ops.py` @ops-remediate sandbox (stub) | PASS 10/10 rc=0 | `125eb001053f7cfac541a532e8894f37670dc650d9c77cc6b6be97461c003473` |
| `test_org_service.py` merged | PASS 14/14 rc=0 | (in `out_core_service`/`out_ops` set) |
| `test_org_ops.py` merged (**real store**) | PASS 10/10 rc=0, "store mode: real" | `70d49b4d2d92fe7d2fc00ee9764387f59d92070214e9c7b6b2672d7268ded7a3` |
| `test_run.py` merged (live runner from primary path) | PASS 8/8 rc=0 | `23f1ce4b765ed164f8312e21bebda6b6a565113a7ac8bfa9a4424a940d7f66e6` |
| `test_run.py` @supervisor mirror runner (18 tests) | PASS 18/18 rc=0 | `02bbda0898727d534521a715fd7cfff28a7b3b541af4df3e2badc6cce80ca46b` |
| review #1 `test_org_review_probe.py` merged | 8/10; `test_04`/`test_05` now **fail closed** (rc=2) — expected post-F4: the committed probe uses a tmp state dir outside any git checkout, so the new `--root` pin rejects it at precondition (0) before any write; probe A above replays test_05's intent with the state dir inside a checkout and is rejected at the receipt-authentication check with nothing written | `e1172893105f8e4baeea37b876a2b45d2b6e67672849757447d45712d76fac74` |

## Live sandbox re-exercise (merged tree, real run.py + fake_vibe, tmp state dirs)
- **Happy path, no shim:** enqueue → worktree → `start` → running → gate receipt (`passed=true`) → `awaiting_review` (see F1/F3).
- **kill -9 service + job supervisor mid-job** → restart on same state dir → `recovered` receipt ("supervisor pid dead after restart; re-attach by resuming the recorded session id") → `resume` → attempts=2, **same job dir** (`live-k-851d0e474565`, exactly one), same session id; vibe calls: 1× `--model mistral-large-4-0 --thinking high --max-turns 160 --time-limit 2700` then 1× `--resume aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee`; then gate passed → `awaiting_review`. No duplicates.
- **Idle heartbeat backoff:** gaps capped at max-idle (1.615 s at `--max-idle 1.6`) — no empty-queue spin.
- **stop** → rc=0, `service.pid` removed (verified repeatedly, incl. via `tools.process` exit codes).
- **`VESTRUM_ORG_CHILD=1`** → rc=3; **second instance** on the same state dir → rc=4 (flock).
- **Failure cap** (`failure_cap=3`, non-budget error with durable session id): attempts=3, exactly 3 vibe calls (1 start + 2 `--resume` same sid), receipts `failure(1), resume, failure(2), resume, failure(3), failed(3)`, one job dir, status `failed`, no respawn storm, no leftover processes. (A usage-error with *no* session id fails immediately and permanently — correct fail-closed.)
- **Sandbox root untouched:** `git status --porcelain` empty after the exercise; worktrees only under the external worktree root via `git worktree add`.

## Control-plane safety greps (check 8)
- No `push`/`fetch`/`clone` (the `fetch` hits are sqlite `.fetchone()`), no `worktree remove|prune`, no `reset --hard`, `checkout --`, `clean -fd`, no remote ops in `service.py`/`store.py`/`ops.py`/`detach.py`/`run.py`. Only git mutation is `worktree add` (`service.py:450,456`); ops/detach git calls are read-only (`rev-parse`, `worktree list`, `ls-files`).
- Model/budget pinning intact: live runner `DEFAULT_TURNS=160`, `DEFAULT_SECONDS=2700`, fresh sessions get `--model mistral-large-4-0 --thinking high`, resumes get `--resume <sid>`, **no** `--max-price`/`--max-tokens` anywhere; service dispatch defaults `turns=160, seconds=2700` (`service.py:481-482`); confirmed in live vibe argv. The supervisor-mirror runner additionally enforces `REQUIRED_MODEL`/`REQUIRED_THINKING` fail-closed on resume via the unified index.

## Residual risks / conditions
- **R1 (F4, post-review escalation):** after ANY genuine review receipt is recorded on a `kind=review` task, a worker can call `service.py _ops milestone write --successor <a review task in awaiting_review> --commit <sha256-of-forged-receipt>` — `SUCCESSOR_STATUSES` includes `awaiting_review` and the milestone receipt's `commit` is an arbitrary string — planting that sha256 as a receipt value on the review task, after which the forged receipt authenticates (probe J: chain_works=true, both writes rc=0). Pre-first-review the gate is solid (probes A/B fail closed); the residual is that `milestone write`'s own receipt-on-successor write can target review tasks. Condition: restrict `milestone write --successor` to non-review kinds (or record milestone receipts only on non-review tasks), and consider pinning which fields of the milestone doc come from the authenticated receipt rather than CLI args.
- **R2 (F3, stale worktree metadata):** if a worktree *directory* is removed out-of-band without `git worktree prune`, `git worktree list` still shows the branch checked out at the dead path; `ensure_worktree` then "reuses" that stale path (receipt reason "branch … already checked out in worktree …"), dispatch fails ("recorded worktree missing" / runner "failed to spawn vibe: workdir missing") and the task burns its failure cap — observed live twice in the sandbox. Condition: filter `_worktree_branches` to paths that exist on disk (or run `git worktree prune` before listing) before reusing.
- **R3 (minor, environmental):** gate children inherit the service's env; when the service is started via `VESTRUM_ORG_*` env vars (rather than `--state-dir` flags as the plist does), the default gate's in-worktree test suites see them and can fail/timeout (observed: default gate running the repo suites for 300+ s, then `rejected`). Not a defect for the plist/detached launch paths, but worth documenting.
- Carried from review #1 and still true: the whole control plane runs as the local user with API credentials reachable by workers (TRUST.md); launchd KeepAlive authenticates nothing; detached mode relies on `verify-restart` (now functional post-F2).

## Final verdict
**`accept-with-conditions`** — F1–F5 are closed with fresh live evidence against the real runner and real service (no shims); the merged control plane passes all regression suites and the full live exercise. Conditions = the two residual edges R1/R2 above (both small, precisely located); neither reopens the original F1–F5 findings as specified.
