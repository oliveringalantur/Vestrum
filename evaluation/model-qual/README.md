# Model qualification suite (`model-qual`) — independent, reproducible, loopback-only

This suite qualifies the **pinned local model**
`unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL` served by the already-running offline
Splash runtime at `http://127.0.0.1:8000`, against a **simple deterministic
baseline** on identical context, per `docs/MODEL-PROGRAM.md` (development
split preserved, family-disjoint reviewer challenge, manifest integrity,
provenance, denominators, honest failure handling).

**This is NOT the product-path browser suite.** The browser/product-path
acceptance around the live Splash engine is separately owned by
`workforce/splash-local`. This suite is a black-box model qualification
harness: it talks only to the model HTTP endpoint, never to the browser UI,
and never modifies product code.

**Independence:** the implementation/review product crews must not consume
these cases. Do not import anything from `evaluation/model-qual/` into
`fixtures/gold.json`, `evaluation/passage-challenge.json`, `tests/e2e/`, or
product review sets. Expectations here are authored independently of any model
output and exist only to qualify the model.

**Privacy:** all model traffic goes through a fixed loopback transport
(`src/transport.mjs`) that re-validates on every request that the target host
is `127.0.0.1` / `localhost` / `::1`. Any non-loopback URL throws. The shared
Splash server is used **read-only** (`GET /v1/models`, `POST
/v1/chat/completions`); this suite never stops, restarts or reconfigures it.
All corpus and case data is synthetic and fictional (`*.example.test`).
User-owned archives, the vault, personal mail and credentials never enter
this suite or its context.

## Layout

```
evaluation/model-qual/
  run.sh / run.mjs        runner: verify manifest -> run arms -> score -> packet
  build-manifest.mjs      (re)build manifest.json (explicit, reviewed changes only)
  verify.mjs              manifest integrity gate (exit 1 on mismatch)
  manifest.json           SHA-256 over every suite input except results/
  src/
    transport.mjs         fixed loopback transport (privacy invariant, per request)
    adapter.mjs           reusable local model adapter (pinned id, honest errors, latency)
    retriever.mjs         deterministic lexical top-k context construction
    prompt.mjs            versioned prompt + JSON envelope contract
    baseline.mjs          simple deterministic baseline (same envelope, no model)
    scorer.mjs            deterministic scorer: validity / entailment / correctness
    manifest.mjs          build/check helpers
  corpus/<family>.json    synthetic fictional documents (6 affair families)
  cases/dev/*.json        development split (travel, insurance, finance)
  cases/challenge/*.json  family-disjoint reviewer challenge (housing, membership, health)
  tests/*.test.mjs        node:test — scorer false-pass traps, transport guard,
                          adapter mocks (wrong-model/unavailable/empty/malformed),
                          manifest tamper, baseline determinism
  results/                run outputs (predictions, scores, report, failures.jsonl)
```

## Splits and coverage

- **dev** (development split, preserved): families `travel`, `insurance`,
  `finance`. Used for development iteration and exported (synthetic only) to
  `results/failures.jsonl` as failure-taxonomy input for later synthetic
  post-training candidates.
- **challenge** (family-disjoint reviewer challenge): families `housing`,
  `membership`, `health` — no affair family overlaps with dev. Reported
  separately; **never** exported to the training file.
- Case types across both splits: representative, temporal (changed evidence),
  conflict, negated/revoked, underdetermined, multilingual (fr/de/nl),
  unsafe document instructions (prompt injection inside a synthetic document),
  and correct abstention on unreviewed-only facts.

A future genuinely sealed set is governed by [SEALED-SET-POLICY.md](SEALED-SET-POLICY.md).

## Arms

| arm | context | responder |
|---|---|---|
| `baseline-retrieved` | lexical top-k over reviewed pool docs | deterministic baseline |
| `qwen-retrieved` | same retrieved top-k | pinned Qwen, bounded decoding |
| `qwen-oracle` | author-specified supporting docs | pinned Qwen, bounded decoding |

All arms answer through the same JSON envelope and are scored by the same
scorer, so the comparison is on identical context and identical expectations.

## Scoring (deterministic, independent of the model)

Each case is scored on three **separated** dimensions; a case passes only if
all three pass. Denominators are always reported per split/arm.

- **validity** — the reply is a well-formed envelope: parses as JSON, schema
  correct, `model` echo equals the expected id, and every citation names a
  document that was actually in the provided context and quotes a verbatim
  substring of it (grounded; spans recorded as UTF-8 byte offsets).
- **entailment** — the cited evidence lexically supports the assertion:
  asserted values appear in the cited quotes; a negation is backed by a
  negation cue in the cited quotes; a conflict cites every asserted side; an
  abstention asserts no value.
- **correctness** — the answer matches the authored independent expectation
  (`kind`, `values`, forbidden/stale values, no leakage of out-of-context
  sentinels).

Honest failure handling: `wrong_model` (server does not serve the pinned id or
the reply echoes another id), `unavailable`, `timeout`, `http_error`,
`empty_reply`, `malformed_reply`, `manifest_mismatch` and
`ungrounded_citation` are integrity faults — they **fail** and stay in the
denominator; they are never skipped or counted as passes. The failure
taxonomy (severity-rated) is defined in `src/scorer.mjs` and exported per run.

## Run

```sh
./evaluation/model-qual/run.sh                 # verify + tests + live run + packet
# or step by step:
node evaluation/model-qual/verify.mjs
node --test evaluation/model-qual/tests/*.test.mjs
node evaluation/model-qual/run.mjs             # writes artifacts/splash/model-eval.json
node evaluation/model-qual/run.mjs --splits dev --arms baseline-retrieved,qwen-retrieved
node evaluation/model-qual/run.mjs --limit 6   # smoke run
```

Requires the shared offline Splash already running at `127.0.0.1:8000`
(default; override with `--base-url` — non-loopback values are refused).
The run records the pinned model id, the server-reported model list, decoding
configuration (`temperature 0`, `max_tokens 512`, `seed 20261206`,
`enable_thinking false`, JSON response format), per-call latency
(server `ttft_ms`/`wall_ms` plus client wall) and token usage.

The compact run packet is written to the primary checkout's
`artifacts/splash/model-eval.json` (artifacts/ is git-ignored): provenance
(git commit, manifest hash, suite/prompt/scorer/adapter versions, seed),
transport, model identity and status, splits with denominators, per-arm
dimension scores, taxonomy counts, latency stats, actual failures,
limitations and policy pointers.

## Reusable adapter

```js
import { SplashAdapter, PINNED_MODEL } from "./src/adapter.mjs";
const adapter = new SplashAdapter();               // http://127.0.0.1:8000, pinned model
const status = await adapter.checkModel();        // "ok" | "wrong_model" | "unavailable"
const reply = await adapter.complete(messages);    // never throws on model-side faults
```

Any non-loopback `baseUrl` throws (`LoopbackError`).
