# Trust boundary — Vestrum organization control plane (this host)

This document states the actual host/OS trust boundary for the local service
on this machine, what each mandate claim is enforced by (code vs policy), and
the residual risks. It covers only the ops layer on branch
`workforce/org-ops`; the queue/service semantics are owned by
`workforce/org-core`.

## Host facts (measured on this machine)

- macOS 27.2.1 (Darwin Kernel Version 27.2.0, `RELEASE_ARM64_T6000`), arm64.
- User: `oliver`, uid 501. `launchctl` present at `/bin/launchctl`; no
  util-linux `setsid` binary (the detached fallback uses the `setsid(2)`
  syscall via `Popen(start_new_session=True)`).
- Python 3.13.3.
- Repositories: the primary checkout at `/Users/oliver/Projects/VestrumApp`
  (branch `main`) plus git worktrees under
  `/Users/oliver/.codex/worktrees/<name>/VestrumApp` on `workforce/*`
  branches.

## The boundary

1. **The launchd user agent runs as user `oliver` with full user privileges
   and no sandbox.** `ai.vestrum.org.service` is bootstrapped into
   `gui/501`; it is an ordinary user process. It can read and write every
   file the user can, including `~/.vibe/` config. There is no macOS
   sandboxing, no privilege separation and no code signing requirement for
   it. Its trust level is exactly "any local process running as oliver".
2. **Vibe API credentials live in the user's Vibe config** (`~/.vibe/`) and
   are therefore available to the service and to every worker process it
   spawns. Any worker (or anything it executes) can read the API key.
3. **Worktrees are same-user and are NOT isolated from each other or from
   the primary checkout at the OS level.** File permissions do not separate
   `/Users/oliver/.codex/worktrees/*/VestrumApp` from
   `/Users/oliver/Projects/VestrumApp`. Isolation between candidate
   worktrees is by convention (one branch per worktree, disjoint file
   ownership), by the deterministic protected-path gate, and by reviewer
   separation — not by the OS.
4. **Synthetic data only.** The development loop must contain only code and
   synthetic/generated challenge data. Private mail, credentials, personal
   archives, the knowledge vault (`~/Library/CloudStorage/.../VestrumAI/`)
   and raw agent journals/exports must never enter a worker's context.

## Residual risks and mitigations

- **A malicious or compromised worker could read user files or exfiltrate the
  API key.** Mitigations: never put private data in the development loop
  (policy, enforced by briefs and review); the protected-path deterministic
  gate rejects writes outside allowed paths (code, in the service/core);
  independent reviewer acceptance is required before integration (policy +
  milestone precondition in code); no remote pushes or releases from workers
  (policy); milestone and reviewer receipts are append-only (code: atomic
  append receipts, milestone written once with preconditions).
- **The service process itself is inside the trust boundary** — it runs the
  queue, spawns workers, and holds the same credentials. Supervised restart
  (launchd KeepAlive / detached supervisor) is an availability mechanism,
  not a security control.
- **launchd `KeepAlive` + `ThrottleInterval=10` only bounds respawn storms;
  it does not authenticate anything.**

## Mandate claims: enforced by code vs by policy

| Mandate claim | Enforcement |
|---|---|
| Supervised, actually-running local service with verified restart command | **Code**: plist `RunAtLoad`/`KeepAlive`/`ThrottleInterval`, `ops install`, `ops verify-restart` (asserts new pid, liveness, heartbeat refresh ≤60 s, `service.py verify` ok, prints JSON receipt), detached fallback `detach.py` |
| Adopt existing jobs/branches into the durable queue without duplicating | **Code**: `ops adopt` (explicit ids `adopted-<jobdir>` / `adopted-wt-<name>`, idempotent enqueue, `config.adopted: true` poll-only, status mapping + receipts); tested for idempotency |
| Milestone receipt published only after independent verifier sign-off and successor dispatch | **Code**: `ops milestone write` preconditions — reviewer receipt must exist, parse, `verdict == "accept"`, carry `reviewer_session_id`; successor must exist with status in {ready, running, gate_running, awaiting_review}; service identity must match the live `service.pid`; atomic 0600 write; receipt recorded on successor. **Policy**: the reviewer session must be independent — the code cannot prove reviewer independence, only that a receipt with a session id exists |
| No self-approval; candidates cannot mutate reviewer receipts/approvals | **Policy** (separation of sessions) + **code** (milestone writer refuses anything but an accept receipt; receipts append-only). The code cannot verify the reviewer is a different session than the writer |
| No remote pushes / releases / private account access | **Policy** only — no code path in this repo performs them; nothing here can technically prevent a worker from trying, which is why the no-private-data rule matters |
| Synthetic data only; private mail/credentials/vault/journals out of the loop | **Policy** (briefs + review). Not enforceable by this code: the OS gives the service full user access |
| Respawn-storm prevention | **Code**: plist `ThrottleInterval=10` + `KeepAlive`, service-level backoff (core branch), `VESTRUM_ORG`/`VESTRUM_ORG_CHILD` recursion guard (service sets the child guard; the plist deliberately sets only `VESTRUM_ORG=1`) |
| Duplicate side effects / self-recursion / empty-queue spin | **Code** in the core branch (`store.py`/`service.py`): idempotent enqueue by id, claim/release, queue statuses, loop backoff — outside this branch's write surface |
| Worktree isolation | **Convention + protected-path gate + reviewer separation**; NOT an OS-level isolation (see above) |
| Deterministic gate over candidate revisions | **Code** in the review gate (scripts/review-gate.mjs, trusted-copy procedure in `orchestration/README.md`); this branch does not modify it |

## What this layer does NOT do

- It does not sandbox, sign, or restrict the service or workers.
- It does not encrypt the state dir; the queue db and receipts are plain
  local files at 0600/0700 where applicable, readable by the user (and by
  anything running as the user).
- It does not authenticate the operator beyond "same user"; any process
  running as `oliver` can call `ops` commands.
- It never touches the network, remote git, or account systems.
