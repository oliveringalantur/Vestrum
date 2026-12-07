# EVIDENCE — org core service sandbox exercise

All commands below were run on branch `workforce/org-core` in the worktree
`/Users/oliver/.codex/worktrees/vestrum-org-core/VestrumApp` on 2026-12-06,
inside a throwaway sandbox (`mktemp -d`, path recorded below). Everything is
synthetic: a sandbox git repo containing a copy of
`orchestration/org/policy.json`, a synthetic brief, and a fake runner
(`FAKE_RUNNER` from `orchestration/tests/test_org_service.py`, sha256
`9401785c8e1d537df4e9e899715020918c508d305e99dd1cd6c2e96fcc166914`) that
emulates the live `orchestration/run.py` CLI contract (`start`/`status`/`resume`,
detached worker, `FAKE_CALLS` jsonl, `FAKE_SCENARIO` outcomes). The service was
pointed at it via `VESTRUM_ORG_RUNNER`; `VIBE_HOME` was redirected into the
sandbox. No real Vibe CLI, no real queue, no network, no private data.

## 1. Test suite

```sh
cd /Users/oliver/.codex/worktrees/vestrum-org-core/VestrumApp
python3 orchestration/tests/test_org_service.py        # rc=0, "Ran 10 tests ... OK"
```

10/10 tests ok (a happy path, b kill -9 restart same-session resume,
c lease staleness re-attach, d error backoff/cap, e empty-queue idle backoff +
clean stop, f VESTRUM_ORG_CHILD guard, g idempotent enqueue, h protected-path
gate rejection, i dependency promotion, j single-instance lock).
Output sha256 (includes per-run timing, so it varies slightly per run):
`adf2b6e0ef5ec0e54d6777382e94c50230875e8e8b18fdc9346a4010eba4f3d3`
(full transcript kept locally in the session scratchpad; the suite itself is
reproducible with the command above).

## 2. End-to-end exercise (enqueue → dispatch → kill -9 → restart → same-session resume → gate → awaiting_review → verify → stop)

Sandbox: `/var/folders/fn/chb2vdxs02n1nwzfdrgp43c40000gn/T/vestrum-org-evidence-ssx9h65h`
(sandbox repo root `$SBX/repo`, state dir `$SBX/state`, worktree root
`$SBX/worktrees`, brief `$SBX/brief.md` sha256
`86fbc47741d384f8377c0b0a041d4667474e40ea1c6f1838e2869c7e58418dcf`).
Env for every service invocation: `VESTRUM_ORG_ROOT=$SBX/repo
VESTRUM_ORG_STATE_DIR=$SBX/state VESTRUM_ORG_WORKTREE_ROOT=$SBX/worktrees
VESTRUM_ORG_RUNNER="python3 $SBX/fake_runner.py" VESTRUM_ORG_VIBE=fake-vibe
FAKE_CALLS=$SBX/calls.jsonl FAKE_SESSION_ID=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee
VIBE_HOME=$SBX/vibe-home`.

```sh
# 1. enqueue (idempotent on --id)
python3 orchestration/org/service.py enqueue evidence-demo --kind implement \
  --brief $SBX/brief.md --id evidence-1 --state-dir $SBX/state \
  --config-json '{"gate": [["<python3>", "'$SBX'/gate_ok.py"]]}'      # rc=0, status=ready

# 2. run the service with a long-running fake job
python3 orchestration/org/service.py run --state-dir $SBX/state --poll 0.2 --max-idle 0.8 &
#    FAKE_SCENARIO=sleep FAKE_SLEEP=30 ; pid=93299
#    -> dispatched: status=running job_dir=$SBX/state/jobs/evidence-demo-1c46392d02e3
#       supervisor_pid=93304 session_id=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee
python3 orchestration/org/service.py status evidence-1 --state-dir $SBX/state --json   # rc=0

# 3. host-crash simulation: hard-kill service AND job supervisor
kill -9 93299 ; kill -9 93304

# 4. restart on the same state dir (FAKE_SCENARIO=ok this time)
python3 orchestration/org/service.py run --state-dir $SBX/state --poll 0.2 --max-idle 0.8 &
#    pid=93307
#    -> status=awaiting_review attempts=2 session_id=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee
python3 orchestration/org/service.py status evidence-1 --state-dir $SBX/state --json   # rc=0

# 5. evidence from the fake calls log ($SBX/calls.jsonl)
#    runner start
#    vibe ['vibe', '--model', 'mistral-large-4-0', '--thinking', 'high']
#    runner resume ... --session aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee   <- SAME session id
#    vibe ['vibe', '--resume', 'aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee']
#    job dirs: ['evidence-demo-1c46392d02e3']                            <- no duplicate job dir
#    receipt files: evidence-1-{1..5}.json = worktree, start, recovered, resume, gate

# 6. restart verification
python3 orchestration/org/service.py verify --state-dir $SBX/state    # rc=0, ok=true

# 7. clean stop
python3 orchestration/org/service.py stop --state-dir $SBX/state       # rc=0
#    restarted service exited rc=0 after stop
```

## 3. sha256 of key outputs (sandbox `$SBX/out/`)

| file | contents | sha256 |
|---|---|---|
| `01-enqueue.json` | enqueue result (status ready, brief sha256) | `4c207ee2cae27ce38dcc5be783cea67c66a5cd5dcad3b1217cf82a8033fb7eff` |
| `02-task-running.json` | task while dispatched (job dir, supervisor pid, session id) | `fae78e8ecd8e071d0d2954b8e0b72bc637d68303bb8c9a8f015a8a968f668cab` |
| `03-status-running.json` | `status evidence-1 --json` while running | `17c91eb28ad78c7812f8098913221037c6e67253d8d94527c8f1d889ffe69329` |
| `04-task-after-restart.json` | task after kill -9 + restart (awaiting_review, attempts=2, same session id) | `8d0ad31f254a5c4ece3a5ab5c2db873366cc509e8a2dac400736a04a4d34869c` |
| `05-status-after-restart.json` | `status evidence-1 --json` after restart (incl. receipts) | `590382198926cc28e8be1dbba33d1641a88a073aca52ffc5121f741d549a2145` |
| `06-calls.jsonl` | fake runner/vibe call log (start, then resume --session <same sid>) | `3afae0522b9f93b29225f5e00c8ce23a0b208979468d0260f58fe93297ab55ab` |
| `07-jobs.txt` | exactly one job dir `evidence-demo-1c46392d02e3` | `3b2512ffb8eb37158f1cdfaa1777298b6b031f850089d953953066d785c680cd` |
| `08-receipts.txt` | receipt files `evidence-1-1..5.json` | `204957967f86f612a76bc6ece1e1a156217bb49ffaceb7eed72a8cc8eef85422` |
| `09-heartbeat.json` | heartbeat sidecar (loop, interval, counts) | `a594a20205c1fa85fd2c6d5f1938cde007537b96ba3c953d71a0ce1495bff445` |
| `10-verify.json` | `verify` report, ok=true, rc=0 | `1b8f0ff2b35c92ef49a567e42bdcc370a3e49964ed481fbecb7af13bc778906e` |
| `11-stop-rc.txt` | stop result, service exit rc=0 | `93ff7811a209e2a8479230bbb9b6bc19f7f311d3af383ec350c1db2a7e7d5494` |
| (transcript) | full exercise transcript | `e729d49112b6ae853da66eb8be0b354401a37143227335c9963080bec313d6bd` |

## 4. What is live vs simulated

- Live (real code paths): `store.py` SQLite queue, receipts, claims/leases,
  service lock/heartbeat/pause/stop files, `recover()` + re-attach logic,
  worktree creation via `git worktree add`, gate execution and the
  protected-path diff check, `verify`, all CLI subcommands, and the full test
  suite above.
- Simulated (synthetic stand-ins, by design): the runner (`orchestration/run.py`
  contract emulated by `fake_runner.py` with `FAKE_SCENARIO` outcomes) and the
  Vibe CLI (fake session id `aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee`). On this
  branch `orchestration/run.py` is still the earlier single-shot draft; the
  live start/status/resume runner is the supervisor branch's reviewed work, so
  the service targets its documented contract and tests inject the fake via
  `VESTRUM_ORG_RUNNER`. No real model session, no real queue, no remote access
  was involved. Section 5 below additionally exercises the service against
  the REAL supervisor-branch `run.py` (no shim) with only the Vibe CLI faked.

## 5. Remediation of review findings F1 / F2 / F3 (writer side)

Independent review `workforce/org-review` @ `162540e`
(`docs/organization/review-controlplane.md` +
`orchestration/organization/review-controlplane.receipt.json`, reviewer session
`c05f5130-27d3-d517-1458-363ad09dd54f`) rejected org-core @ `1389ee7` with
required changes F1 (blocking), F2 (blocking, writer side), F3 (required).
F4/F5 belong to the ops branch and are handled by the parallel ops remediation
session; no ops/docs files were touched here. Fixes in `service.py`:

- **F1** — all three runner-stdout parses (`runner_status`, `dispatch_one`,
  `reattach`; formerly `json.loads(proc.stdout.strip().splitlines()[-1])`)
  now parse the FULL stdout: `json.loads(proc.stdout)`. The live
  `run.py status <job> --json` prints an INDENTED multi-line document whose
  last line is `}`.
- **F2** — `service.pid` is now plain `<pid>\n` (written atomically by
  `write_pid_file`); `started_at` moved into the heartbeat JSON sidecar.
  `read_pid_file` (used by `verify`, `status`, `release_lock`) parses the
  plain int — the format `ops.py`/`detach.py` already expect — and tolerates
  the legacy JSON object from older builds.
- **F3** — `ensure_worktree` no longer runs `worktree add -b` when the branch
  already exists: it checks the existing branch out into the new worktree path
  without `-b`, reuses another non-primary worktree already on that branch, or
  reuses the default path when it already exists on the wanted branch; a path
  on a DIFFERENT branch gets a fresh suffixed path (`<name>-<id8>-2`, ...).
  Every reuse records a `worktree` receipt with `reused`/`reused_branch` and a
  `reason`.

Regression tests added to `orchestration/tests/test_org_service.py` (the fake
runner now emits `status --json` INDENTED like the real run.py, so the whole
suite exercises F1): `test_k_runner_status_parses_indented_multiline_json`
(pipes a real indented multi-line JSON document through `runner_status` and
asserts the parsed dict has `status`; also asserts the pre-F1 last-line parse
raises on the same input), `test_l_pid_file_plain_int_format_and_started_at_in_heartbeat`,
`test_m_preexisting_branch_is_reused_on_dispatch` (pre-creates
`workforce/live-x`, enqueues a task wanting it, asserts dispatch succeeds to
`awaiting_review` and the receipt records `reused_branch: true`),
`test_n_ensure_worktree_reuse_variants` (branch-exists, path-on-same-branch,
path-on-different-branch → suffixed path, branch-checked-out-in-another-worktree).

### 5.1 Test suites (remediation run, 2026-12-06)

| # | Command (cwd) | Result | Output sha256 |
|---|---|---|---|
| 1 | `python3 orchestration/tests/test_org_service.py` (worktree `vestrum-org-remediate-core`, branch `workforce/org-core`) | PASS 14/14 rc=0 (10 original + 4 new regression tests) | `c2639515bc8245b58dd26def211454f04eb193a24e14bfaf7b1d96fbcf8ca650` |
| 2 | `python3 orchestration/tests/test_run.py` (worktree `vestrum-supervisor`, branch `workforce/supervisor` `f7e51a9`) | PASS 18/18 rc=0 | `29f8b5041b6a9ff5587a05da2c64f170581e06696a7adc3215b708818f0bfed5` |
| 3 | `python3 orchestration/tests/test_org_review_probe.py` (merged tmp sandbox `/tmp/org-probe-merged-VgdO`: remediated org package + ops layer @ `915215d` + supervisor run.py/tests, git-initialized) | PASS 10/10 rc=0 | `497f287a629e38f0709675abb3be9d5e37f4304794d162322889f146095bb258` |
| 4 | `python3 orchestration/tests/test_org_service.py` (same merged sandbox) | PASS 14/14 rc=0 | `f513983029adeebb6e2eb294cc2b071bdd63021efdd405be24c1b4c46733d676` |

The probe file itself is NOT added on this branch (owned by the reviewer); it
was run from the review branch in the merged sandbox only.

### 5.2 RAW (no shim) live exercise against the REAL `orchestration/run.py`

Sandbox `/tmp/org-remediate-evidence-CqwJdZ` (kept locally): git-initialized
repo containing the remediated `orchestration/org/` package plus the REAL
supervisor-branch `orchestration/run.py` (`workforce/supervisor` `f7e51a9`) and
`orchestration/tests/fake_vibe.py`; `VESTRUM_ORG_RUNNER` was **unset**, so the
service used `<root>/orchestration/run.py` raw. Only the Vibe CLI was faked
(`VESTRUM_ORG_VIBE="python3 .../fake_vibe.py"`, `FAKE_SCENARIO=ok`,
`FAKE_SESSION_ID=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee`, `VIBE_HOME` redirected).
Env: `VESTRUM_ORG_ROOT=$SBX/repo VESTRUM_ORG_STATE_DIR=$SBX/state
VESTRUM_ORG_WORKTREE_ROOT=$SBX/worktrees`. `git branch workforce/live-f3` was
pre-created for the F3 proof. Commands (full transcript + artifacts in
`$SBX/out/`, sha256 in `$SBX/out/20-sha256.txt`):

```sh
python3 $SBX/repo/orchestration/org/service.py enqueue live-f1 --kind implement \
  --brief $SBX/brief.md --id live-f1-1 --state-dir $SBX/state \
  --config-json '{"gate": [["python3", "'$SBX'/gate_ok.py"]]}'          # rc=0
python3 $SBX/repo/orchestration/org/service.py enqueue live-f3 --kind implement \
  --brief $SBX/brief.md --id live-f3-1 --state-dir $SBX/state \
  --config-json '{"gate": [["python3", "'$SBX'/gate_ok.py"]]}'          # rc=0
python3 $SBX/repo/orchestration/org/service.py run --state-dir $SBX/state --poll 0.2 --max-idle 0.8 &
# pid 37669 -> both tasks reach awaiting_review:
#   live-f1-1: status=awaiting_review attempts=1 session_id=aaaaaaaa-...-eeeeeeeeeeeee
#              job_dir=$SBX/state/jobs/live-f1-e044b47f2ee8 branch=workforce/live-f1
#   live-f3-1: status=awaiting_review attempts=1 branch=workforce/live-f3
python3 $SBX/repo/orchestration/run.py status $SBX/state/jobs/live-f1-e044b47f2ee8 --json \
  > $SBX/out/06-raw-runner-status.json                                  # rc=0, 75 lines, last line '}'
python3 $SBX/repo/orchestration/org/service.py verify --state-dir $SBX/state   # rc=0, ok=true
python3 $SBX/repo/orchestration/org/service.py stop --state-dir $SBX/state     # service exits rc=0
```

Observed outputs proving each fix:

- **F1 fixed (raw, no shim)**: `run.py status <job> --json` output is a 75-line
  INDENTED document ending in `}` (sha256
  `5932c0323f60009d1640c881aabdeabdea4b18ec678f21a52377266a359ba767`). The pre-F1
  last-line parse raises `json.decoder.JSONDecodeError: Expecting value: line 1
  column 1 (char 0)` on this exact output (`07-pref1-lastline-parse.out`, sha256
  `9d48186001895f8a6b54d0194aa4e0e93af554d60c46eaab98209278e82d1474`), while the
  fixed full-stdout parse returns `status = completed`,
  `session_id = aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee`
  (`08-postf1-fullparse.txt`, sha256
  `c751a3762a516c5af458b09fe3d77427a9480128861dc9ee5c8637f2584cf7d2`). Against the
  RAW runner the dispatched task **left `running`** and reached
  `awaiting_review` with a gate receipt `passed=true`
  (`output_sha256=b3e6157de5431fc37b169ab681eff1cfb752fb649c89f2a6939e43848bc0cabd`,
  `protected_violations=[]`) — exactly the phase that was stuck before.
  Fake-vibe argv pins confirmed in `15-calls.jsonl`: `--max-turns 160
  --time-limit 2700 --model mistral-large-4-0 --thinking high`, no
  price/token caps.
- **F2 fixed**: `cat $SBX/state/service.pid` → `37669` (plain `<pid>\n`, sha256
  `f0b40db77c56e41258743883337fa77a1eefd17c112dcf8cdf0ff9e8cf2eb144`);
  `int(open(...).read().strip())` → `37669` (the ops.py/detach.py read path,
  `10-pid-int-parse.txt` sha256
  `3b9e6864132b8e5b22d82aedf0efd178e28f906c690794ebac893eca8068afb8`); heartbeat
  sidecar carries `started_at` (`11-heartbeat.json` sha256
  `12c58c18e605bf1f8c5c1428d4608ee87c5a122348bc4db3eab428d10e8a711d`);
  `verify` rc=0 ok=true (`14-verify.json` sha256
  `ba76c7f6274f63fb6c744bd91feeaf5797462cc34c38d6aa723777f9e6e49fb5`);
  `status --json` reports `service_pid=37669 alive=true`; after `stop` the
  service exited rc=0 and `service.pid` was removed.
- **F3 fixed (live)**: `workforce/live-f3` pre-existed; the `live-f3-1`
  worktree receipt records `"reused_branch": true`, reason "branch
  workforce/live-f3 already existed; checked it out into the new worktree
  without -b", and the task dispatched once (`start` receipt, one job dir
  `live-f3-5f4f17389b6b`) and reached `awaiting_review` with a passing gate
  receipt (`12-receipts.txt` sha256
  `eaecb5879181e276437c397d67ff33d9e5b218dadf3a7690e51f370c18216604`).

Artifact sha256 (all in `$SBX/out/`, full list in `20-sha256.txt`):

| file | contents | sha256 |
|---|---|---|
| `01-enqueue-f1.json` / `02-enqueue-f3.json` | enqueue results rc=0 | `05073e5eadb3eb63aad3ebb72f61be98e5b85cb58c78ecc3d4ea1b98473fc701` / `e1a3e86c70db70aa2a2cc268edead2d7360c960139c24399c07d9a6c00ed124a` |
| `04-status-live-f1.json` / `05-status-live-f3.json` | task+receipts: awaiting_review, session id, job dir, worktree/branch | `8111f38ed0d3f64935973edca0cdeefc2612983322c11f09562e204b39a83c4f` / `b02b795691cbdc6214df5c149fef21cd86d133795414919fcbe11a5d970c2523` |
| `06-raw-runner-status.json` | RAW real `run.py status --json` (75 lines, last `}`) | `5932c0323f60009d1640c881aabdeabdea4b18ec678f21a52377266a359ba767` |
| `07-pref1-lastline-parse.out` | pre-F1 last-line parse on that output: JSONDecodeError | `9d48186001895f8a6b54d0194aa4e0e93af554d60c46eaab98209278e82d1474` |
| `08-postf1-fullparse.txt` | post-F1 full-stdout parse: status=completed | `c751a3762a516c5af458b09fe3d77427a9480128861dc9ee5c8637f2584cf7d2` |
| `09-service.pid.txt` / `10-pid-int-parse.txt` | plain `37669\n`; int() = 37669 | `f0b40db77c56e41258743883337fa77a1eefd17c112dcf8cdf0ff9e8cf2eb144` / `3b9e6864132b8e5b22d82aedf0efd178e28f906c690794ebac893eca8068afb8` |
| `11-heartbeat.json` | heartbeat with `started_at` | `12c58c18e605bf1f8c5c1428d4608ee87c5a122348bc4db3eab428d10e8a711d` |
| `12-receipts.txt` | worktree/start/gate receipts incl. `reused_branch: true` for live-f3 | `eaecb5879181e276437c397d67ff33d9e5b218dadf3a7690e51f370c18216604` |
| `14-verify.json` | verify report ok=true rc=0 | `ba76c7f6274f63fb6c744bd91feeaf5797462cc34c38d6aa723777f9e6e49fb5` |
| `15-calls.jsonl` | fake vibe argv (model/thinking/turns/time-limit pins) | `91b27392eedb7c67443afab2feedd186983057ae84bfc91167893fc11b2f124e` |
| `16-jobs.txt` / `18-service-exit-rc.txt` / `19-pid-removed.txt` | two job dirs; service exit rc=0; pid file removed | `f811bcce0123575220403269d8df2ea12dd881bf40ffdff42b380859df1712e8` / `da6be2f809a559c1709ff2b84ac5d0ee552050f6652646cb880305b43e6d1729` / `ba397a8778448a950ca4caecb0c31919e2de4c064473f4bfa7afae33b4dc760c` |

### 5.3 Residual scope

F4 (ops.py milestone receipt authentication) and F5 (docs schema drift) are
owned by the parallel ops remediation session on `workforce/org-ops-remediate`
and are intentionally untouched here; `orchestration/org/policy.json`,
`ops.py`, `detach.py`, the plist, `docs/organization/` and `run.py` were not
modified on this branch.
