# Ops layer evidence — branch `workforce/org-ops`

Session: `7735d72b-7458-280f-4713-cd41b33de644` (org-ops job, Large 4, high reasoning).
Host: macOS 27.2.1, Darwin 27.2.0 arm64, user `oliver` (uid 501), Python 3.13.3.
All commands run from the worktree root
`/Users/oliver/.codex/worktrees/vestrum-org-ops/VestrumApp` unless noted.
Nothing was installed into `~/Library/LaunchAgents`; the real service was
never started. Store (`orchestration/org/store.py`, branch `workforce/org-core`)
was NOT importable at evidence time, so store-dependent tests ran against the
in-test `ContractStubStore` implementing the documented contract (the test
output says so); everything else ran live.

## Files and sha256 (at evidence time)

```
e2a06d716a23084f9bf0561c72f65a301f0805151b3a88536c2416ed6ef73402  orchestration/org/ops.py
a7ec213f8e00a90fb7c4e0ff623e7e8ad96f74859c197636c5631cda885c1229  orchestration/org/detach.py
3ae8118ad809c7512162645d59cbec0ce3936b05299c2943995e38059c2a5aa4  orchestration/org/ai.vestrum.org.service.plist
ec2749a0dc109191bcc5939340fe2dbdf82f38ae0badb0de6bd4bf67d22401ed  orchestration/tests/test_org_ops.py
30e8fb3fb7ba8e2babfa1482037544d2c62967dd6a2ecada6215181cdf05b8bb  docs/organization/README.md
d4bca2869a829f29437abe560577178b2bf357daa7f5f4f3f5d3f38852a13960  docs/organization/TRUST.md
```

## 1. Test suite (live, tmp dirs only)

```
$ python3 orchestration/tests/test_org_ops.py
python 3.13.3  repo=/Users/oliver/.codex/worktrees/vestrum-org-ops/VestrumApp
store.py importable: False
STORE MODE: stub (store.py NOT importable; store-dependent tests ran against the in-test ContractStubStore implementing the documented contract)
PASS test_store_mode_notice
PASS test_plist_template_renders_and_parses
PASS test_install_dry_run
PASS test_uninstall_dry_run_and_remove
PASS test_adopt_idempotent
PASS test_milestone_preconditions
PASS test_verify_restart_with_fakes
PASS test_detach_start_stop

8/8 tests passed; store mode: stub (store.py absent: store cases exercised via contract stub, not skipped)
EXIT=0
```

Coverage: plist render+plistlib parse with all placeholders substituted and
no `VESTRUM_ORG_CHILD`; install `--dry-run` (writes only into `--plist-dir`
override, never into `~/Library/LaunchAgents` — asserted); uninstall
dry-run + real removal from a tmp plist dir; adopt idempotency (two runs →
identical ids, 4 tasks, no duplicates, dry-run writes nothing, status mapping
running/completed/error, worktree-branch adoption + already-present skip);
milestone preconditions (missing/invalid/rejected/no-session-id reviewer
receipt, unknown successor, disallowed successor status, identity mismatch,
dead pid — all non-zero, no file, no tmp leftovers; happy path → 0600 atomic
file with all fields + receipt on successor); verify-restart with injected
fake restart/verify (ok receipt, new pid ≠ old pid, heartbeat refreshed) and
the negative no-restart case, plus the path through `ops.main`;
detach start/stop with a trivial sleeper command.

## 2. Plist render (live)

```
$ python3 -c "import sys, plistlib; sys.path.insert(0,'orchestration/org'); import ops; \
  from pathlib import Path; d = ops.render_plist_dict(Path('.').resolve(), Path('/tmp/state')); print(...)"
plist parse ok: ai.vestrum.org.service ['.../orchestration/org/service.py', 'run', '--state-dir', '/tmp/state'] KeepAlive True Throttle 10 env 1 False
```
(`env 1` = `VESTRUM_ORG=1`; `False` = `VESTRUM_ORG_CHILD` absent.)

## 3. Install dry-run smoke (live, no launchctl, no ~/Library write)

```
$ python3 -c "import sys; sys.path.insert(0,'orchestration/org'); import ops; \
  print(ops.main(['install','--dry-run','--state-dir','/tmp/ops-smoke-state','--plist-dir','/tmp/ops-smoke-plists'], '/tmp/ops-smoke-state'))"
{ "label": "ai.vestrum.org.service", "mode": "launchd", "dry_run": true, "bootstrapped": false,
  "bootstrap_command": "launchctl bootstrap gui/501 /tmp/ops-smoke-plists/ai.vestrum.org.service.plist", ... }
rc= 0
$ python3 orchestration/org/ops.py --state-dir /tmp/ops-smoke-state verify-restart   # no pid file yet
ops error: cannot read service pid from /tmp/ops-smoke-state/service.pid: ...   (exit 2)
$ ls ~/Library/LaunchAgents | grep -c vestrum  ->  0   (nothing installed)
```

## 4. Adopt dry-run against the REAL live jobs (read-only; primary checkout root)

```
$ python3 orchestration/org/ops.py adopt --root /Users/oliver/Projects/VestrumApp --dry-run
live adopt dry-run: adopted would be 19 skipped 11
```
19 job dirs under `artifacts/orchestration/*/state.json` would become
`adopted-<jobdir>` tasks (statuses mapped from live state.json: running →
running, completed → awaiting_review, error/interrupted → failed, …); the 11
`workforce/*` worktree branches were reported as already covered by those
jobs (skipped). No store writes (dry-run).

## 5. Detached supervisor start/stop (live, trivial command in /tmp)

```
$ python3 orchestration/org/detach.py start --state-dir /tmp/ops-ev/state -- python3 -c "import time,os; open('/tmp/ops-ev/state/heartbeat','w').write('hb\n'); time.sleep(300)"
{ "pid": 43656, "log": "/tmp/ops-ev/state/logs/service.out.log", "mode": "detached", ... }
$ python3 orchestration/org/detach.py status --state-dir /tmp/ops-ev/state
{ "pid": 43656, "alive": true, ... }
  (state dir contains service.pid, heartbeat, logs/service.out.log)
$ python3 orchestration/org/detach.py stop --state-dir /tmp/ops-ev/state
{ "stopped": true, "pid": 43656, "killed": true }
$ python3 orchestration/org/detach.py status --state-dir /tmp/ops-ev/state
{ "pid": null, "alive": false, ... }
```
Note: this host has no `setsid` binary, so the fallback used
`Popen(start_new_session=True)` (the `setsid(2)` syscall) — exercised live.

## 6. What was exercised live vs with fakes

| Part | How exercised |
|---|---|
| plist template render/parse | live (`render_plist_dict` + `plistlib`) |
| install/uninstall dry-run | live (tmp plist dir; asserted no `~/Library/LaunchAgents` write) |
| launchctl bootstrap / bootout / kickstart | NOT exercised (would install the real service; manager performs after review) |
| adopt | live dry-run against real job dirs (read-only) + full logic incl. idempotency in tests against the contract stub (real store.py absent) |
| milestone write | tests: all precondition failures + happy path live in tmp dirs (atomic 0600 write verified); store receipt verified against the stub |
| verify-restart | tests with injected fake restart (sleeper pids) + fake `service.py verify`; the real `launchctl kickstart -k` path NOT exercised |
| detach start/stop | live with a trivial sleeper command (section 5) + in tests |
| real `service.py run/verify` | NOT exercised — service.py lands on `workforce/org-core`; ops calls it per the documented contract |

---

# Remediation evidence — review findings F2 (reader side), F4, F5

- **Remediation session:** `205a27f3-bc33-49fe-a978-6f9e11314bea` (Large 4, high
  reasoning; fresh session per the workforce policy).
- **Review packet remediated:** `workforce/org-review`
  `orchestration/organization/review-controlplane.receipt.json` (verdict reject,
  reviewer `c05f5130-27d3-d517-1458-363ad09dd54f`). F1/F3 belong to the core
  branch and were NOT touched here (`service.py`/`store.py` unchanged).
- **Code commit:** `aeb639719b117335e9f683db64bd48d5888e3886` on
  `workforce/org-ops` (base `915215d`); this evidence file is a follow-up commit
  on the same branch. Only the four allowed files were modified
  (`git diff 915215d..aeb6397 --name-only`: `orchestration/org/ops.py`,
  `orchestration/org/detach.py`, `orchestration/tests/test_org_ops.py`,
  `docs/organization/README.md`).
- Host: macOS, Darwin arm64, Python 3.13.3. Synthetic data only; no remote
  pushes; nothing installed into `~/Library/LaunchAgents`; the real service was
  never started.

## Files and sha256 (at commit aeb6397)

```
d838992fcb51d8a9ac688f44039ae496499adba62ac30b56fcd74472b7e8280a  orchestration/org/ops.py
13c7a159b19bd2d64f7b36d8ecc589001c9aa04de9e100ee7a0db4b85ef1dce2  orchestration/org/detach.py
e73e235e7dc19cdcdfabb2a59e110aac2ed0a0a531b15633305e63ec50a86d3b  orchestration/tests/test_org_ops.py
be67968c439e29d5441c7cdf318c740d800d1f4d5c7d35a61c7583dfd6a837d6  docs/organization/README.md
```

## 1. Test suite, stub mode (worktree, store.py absent on this branch)

```
$ python3 orchestration/tests/test_org_ops.py        # worktree @ aeb6397
STORE MODE: stub (store.py NOT importable; ...)
PASS test_store_mode_notice
PASS test_pid_file_both_formats          <- new, F2
PASS test_plist_template_renders_and_parses
PASS test_install_dry_run
PASS test_uninstall_dry_run_and_remove
PASS test_adopt_idempotent
PASS test_milestone_preconditions
PASS test_milestone_authority_gate       <- new, F4 probes
PASS test_verify_restart_with_fakes      <- now starts from a JSON pid file
PASS test_detach_start_stop
10/10 tests passed; store mode: stub
EXIT=0
output_sha256 c1390f75bf13c69ed59e22b383835c007136f4cfc2bbcfc3373624bf4b793ac0
```

## 2. Test suite, REAL store mode (tmp merged tree, no merge committed)

Tree `/tmp/org-remediate-final-YJgcii` = `git archive aeb6397` plus
`store.py`, `service.py`, `policy.json`, `__init__.py` copied from
`workforce/org-core` (`1389ee71e74a184cc1c89274097ba709057841b2`) into
`orchestration/org/` — file copies only, nothing merged or committed.

```
$ cd /tmp/org-remediate-final-YJgcii && python3 orchestration/tests/test_org_ops.py
python 3.13.3  repo=/private/tmp/org-remediate-final-YJgcii
store.py importable: True
STORE MODE: real (real orchestration/org/store.py)
PASS test_store_mode_notice
PASS test_pid_file_both_formats
PASS test_plist_template_renders_and_parses
PASS test_install_dry_run
PASS test_uninstall_dry_run_and_remove
PASS test_adopt_idempotent
PASS test_milestone_preconditions
PASS test_milestone_authority_gate
PASS test_verify_restart_with_fakes
PASS test_detach_start_stop
10/10 tests passed; store mode: real (real store.py)
EXIT=0
output_sha256 c9102d6817fcea336e3831d91b3107da33a6c7da10efcd3696a39cf8eeb5ebe2
```

The F4 probes ran against the real queue.db: the forged receipt, the
self-approval session id, the non-review-task receipt, the `--root` escape and
the symlinked-`artifacts` escape all exited non-zero with nothing written; the
happy paths (committed `review-*.receipt.json` under
`<root>/orchestration/organization/`, and a receipt whose sha256 is recorded
via `store.record_receipt` on a `kind=review` task) wrote the 0600 milestone
and recorded the `milestone` receipt on the successor.

## 3. F2 live interop probe (merged tree, real detach.py CLI)

```
$ python3 orchestration/org/detach.py start --state-dir $SD -- python3 -c "import time; time.sleep(120)"
plain pid file: 35650
$ python3 orchestration/org/detach.py status --state-dir $SD   # plain format
{ "pid": 35650, "alive": true, ... }
$ printf '{"pid": 35650, "started_at": "..."}\n' > $SD/service.pid   # old service.py format
$ python3 orchestration/org/detach.py status --state-dir $SD   # JSON format
{ "pid": 35650, "alive": true, ... }        # was {"pid": null, "alive": false} before the fix
$ python3 -c "import ops; print(ops._read_pid_file('$SD'))"     # 35650
$ printf '{"pid": <dead-pid>}\n' > $SD/service.pid
$ python3 orchestration/org/ops.py verify-restart --state-dir $SD ...
ops error: service pid <dead-pid> from $SD/service.pid is not alive
# reaches the liveness check => the JSON pid parsed; before the fix this failed
# earlier with "cannot read service pid ... Expecting value" (reviewer F2 evidence
# sha256 eb246092ad9bd260d6b1cb65c757b2dc582f6b4151af1e6bf81d415eed2023ce)
```

## 4. What changed, per finding

| Finding | Fix | Verified by |
|---|---|---|
| F2 (blocking, reader side) | `ops._parse_pid_text`/`_read_pid_file` and `detach._parse_pid_text`/`read_pid` accept plain `<pid>` AND JSON `{"pid": ...}`; `verify_restart` polls via the same parser | `test_pid_file_both_formats` (both modes), `test_verify_restart_with_fakes` starting from a JSON pid file, live probe in section 3 |
| F4 (required, authority gate) | `cmd_milestone_write`: receipt must be a committed `review-*.receipt.json` under `<root>/orchestration/organization/` OR its sha256 recorded as a receipt on a `kind=review` task (store lookup; worker-forgery invariant documented in `_review_task_receipt_values`); `reviewer_session_id` must differ from candidate (`--candidate`/`--candidate-session`) and successor session ids; `--root` pinned to `git rev-parse --show-toplevel` of the state dir with the milestone path confined to `<root>/artifacts/organization/bootstrap-milestone.json` | `test_milestone_authority_gate` (forged receipt, self-approval, non-review receipt, `--root` escape, symlink escape — all rc!=0/nothing written; two happy paths) in both store modes |
| F5 (minor) | `docs/organization/README.md` status list now includes `adopted-done` (matches `store.STATUSES` on workforce/org-core); milestone section documents the new preconditions and the dual pid-file format | doc diff vs `git show workforce/org-core:orchestration/org/store.py` STATUSES |

## 5. Live vs fake (remediation delta)

| Part | How exercised |
|---|---|
| pid-file dual format | live CLI probe (section 3) + unit tests in both store modes |
| milestone authority gate | unit/probe tests in tmp git repos, against the REAL store (queue.db + receipts) in the merged tree and against the contract stub in the worktree; the real `service.py` was never started |
| adopt / install / plist / detach start-stop | unchanged code paths, re-run green in both store modes; detach start/stop also exercised live in section 3 |
| real `service.py run` / launchd | NOT exercised (owned by the core branch / manager install step) |
