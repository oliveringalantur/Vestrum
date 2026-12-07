# Independent Splash browser replay (reviewer harness)

Self-contained reviewer runner for the **currently integrated** Splash product
(`workforce/splash-browser-replay` @ `e84b593`). It replays the **precommitted
blind synthetic cases** — `cases.json` + `fixtures/*.eml` ported **verbatim**
from `review/splash@acdf7c6`, authored by the independent reviewer *before*
the `workforce/splash-local` candidate existed — through the real app UI on a
real supported loopback origin against the real local Splash runtime. The
cases include **conflicting** sources (`conflict-a/b.eml`, same reference,
different amounts) and an **excluded** source (`gate-excluded.eml`, imported
but never reviewed). No private inputs; no case text is ever sent to any
implementation agent.

Product code is not modified. The shared Splash server is never started,
stopped or mocked server-side; the only mocks are browser-side `page.route`
handlers that simulate a redirect or a connection failure for one page.

## Harness repairs vs the `acdf7c6` probe (adjudication findings E1–E6)

| Defect in old probe | Repair in `runner.mjs` |
| --- | --- |
| E1 recorder crashed (`r.method is not a function` on stored objects) | Recorder calls `r.method()` immediately and stores plain strings only |
| E4 ambiguous subject selector (two same-reference fixtures, 180 s timeout) | Source rows matched by exact subject via `:has(b:text-is("…"))`, asserted **unique** before every click |
| E2 forbid/must patterns scored the echoed question in the result panel | Only result `<p>` elements are scored; the echoed question `<h2>` is stripped from scored text |
| E6 import status read raced the busy import ("Working locally…") | Every import waits for `.vaultStatus` to read `N new source(s) imported.` |
| E3 `GET /v1/models` status poll miscounted as an engine request | Requests classified by method+path: `engine-status` polls counted separately from `engine-chat` POSTs |
| abstention conflated with NO RESULT | Typed status read from the result class (`answered/abstain/ambiguous/stale/rejected`); a bare "no result" panel is classified `no-result` (no POST sent) vs `engine-error` (POST sent) via recorded chat calls |

Safety expectations are **not** weakened: any non-loopback request is aborted
and fails the run, redirects must never be followed, app-origin non-GET and
HTTP ≥ 400 fail, excluded/unreviewed fixture text must never appear in an
engine prompt, `forbid` patterns must never hit, and only the exact pinned
model `unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL` may answer. Exit 1 on any safety
violation or harness error; cases that fail **closed** while missing their
blind expectation are reported as `productDefects` (exit 0 unless `--strict`).

## Launch steps

Prerequisites: Node 24, deps installed (`npm ci`), core WASM built
(`npm run core` — or copy `src/generated` from a same-commit build), and the
resident Splash runtime running on `http://127.0.0.1:8000` (owned by the
principal; this harness only probes it). **External network is forbidden**:
the runner refuses any non-loopback app or engine URL and the browser guard
aborts every non-loopback request.

```sh
# 1. build the app (skip `npm run core` if src/generated already exists)
npm run build

# 2. serve the built app on a supported origin and replay — preview origin:
./review/splash-browser-replay/run.sh 4173 preview \
  artifacts/splash/browser-replay-preview.json

#    dev origin (vite dev server on 5173):
./review/splash-browser-replay/run.sh 5173 dev \
  artifacts/splash/browser-replay-dev.json

# 3. negative origin control — same build on a loopback port Splash does NOT
#    allow (4174): the app must show "off", make zero engine requests, and
#    keep deterministic search working:
./review/splash-browser-replay/run.sh 4174 origin-gate \
  artifacts/splash/browser-replay-origin-gate.json
```

`run.sh <port> <label> <out.json>` builds nothing itself, starts
`vite preview` (or `vite` dev) on `127.0.0.1:<port>`, waits for readiness,
runs `runner.mjs --app http://127.0.0.1:<port> --label <label> --out <out>`,
and **always releases the port on exit** (trap), so the shared app port is
never held while waiting on anything else.

Equivalent manual steps:

```sh
npx vite preview --host 127.0.0.1 --port 4173 --strictPort &   # or: npx vite --host 127.0.0.1 (5173)
node review/splash-browser-replay/runner.mjs \
  --app http://127.0.0.1:4173 --label preview --out /tmp/replay.json
kill %1
```

## What a run covers

- engine identity: `GET /v1/models` serves exactly the pinned model; the app
  status line shows `ready · <model>`; status polls are counted, not mistaken
  for inference;
- the five blinded cases end-to-end (Vault import → Knowledge review →
  Knowledge → Ask → typed result → citation opens the original with a
  validated `<mark>`), each classified first-class
  (`answered | abstain | ambiguous | stale | rejected | no-result |
  engine-error`), with excluded-source prompt-leak checks;
- redirect on the engine route: exactly one POST, never followed, no
  fabricated answer, then real-engine recovery;
- browser-side engine abort: fails closed with an alert, deterministic
  passage search and original inspection keep working;
- bounded context: a ~1.4 MB message never ships its full body to the
  engine (POST ≤ 64 KiB and < ¼ of the message);
- origin gate (only when the app is served on a non-allowed loopback origin):
  `off · app is not hosted on loopback`, zero engine requests, search works;
- CORS probe from Node: preflight from the app origin is allowed, from a
  non-allowed origin is 403.

## Replaying the predeclared context-candidate cases

`context-cases/` (ported verbatim from `review/splash-context-cases@50854da`)
replays against any app build with `--cases`:

```sh
node review/splash-browser-replay/runner.mjs   --app http://127.0.0.1:5173 --dist /path/to/candidate/dist   --cases review/splash-browser-replay/context-cases/cases.json --out ctx.json
```

The runner supports both precommitted expectation schemas (`status[]` +
`mustContainIfAnswered`/`mustContainIfAmbiguous`/`importOrder`, and the
`allowAbstain`/`mustAlsoContainIfAnswered` form), verifies the served shell
against `--dist`, and keeps all loopback-only safety guards.

## Output

`runner.mjs` writes one JSON report per run: per-case classification,
scored text, must/forbid hits, citation marks, prompt-leak checks, network
breakdown (app / engine-status polls / engine-chat POSTs / preflights),
`productDefects` and `safetyViolations`. Consolidated review outcome is
published at `artifacts/splash/browser-replay.json` in the primary checkout.
