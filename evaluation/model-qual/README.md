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
    corpus.mjs            shared loader: corpus/*.json + corpus/*/*.eml, split discovery
  corpus/<family>.json    synthetic fictional documents (6 affair families)
  corpus/v2-retrieval-dev/*.eml   additive synthetic raw-mail docs (v2 extension;
                                  new V2-* reference space, new *.example.test
                                  sender domains — disjoint from the 6 families)
  corpus/v3-conversational-dev/*.eml  additive synthetic raw-mail docs (v3
                                  conversational extension; new V3-* reference
                                  space, *.v3desk.example.test domains — disjoint
                                  from all other families; one unreviewed trap doc)
  cases/dev/*.json        development split (travel, insurance, finance)
  cases/challenge/*.json  family-disjoint reviewer challenge (housing, membership, health)
  cases/v2-retrieval-dev/*.json   additive dev-side v2 extension split (see below)
  cases/v3-conversational-dev/*.json  additive dev-side v3 conversational-provenance
                                  split (see below; requirements spec:
                                  docs/llm-post-training-spec.md)
  tests/*.test.mjs        node:test — scorer false-pass traps, transport guard,
                          adapter mocks (wrong-model/unavailable/empty/malformed),
                          manifest tamper, baseline determinism, v2 task families,
                          v3 conversational-provenance families
  tests/test_scorer.py    unittest — Python mirror of the conversational checks
  scorer.py               Python mirror of src/scorer.mjs conversational checks
                          (conversational_style_ok / inline_footnote_alignment_ok /
                          exact_identifier_ok / tier1_no_refusal_ok / no_topic_bleed_ok)
  results/                run outputs (predictions, scores, report, failures.jsonl)
```

Splits are **discovered** from `cases/` subdirectories (default `--splits all`
runs every discovered split: `dev`, `challenge`, `v2-retrieval-dev`,
`v3-conversational-dev`). Corpus is
loaded from `corpus/*.json` plus `corpus/*/*.eml` (raw synthetic mail: RFC-822
headers incl. `X-Reviewed`/`X-Sentinel`, blank line, body; doc id = file stem).

## Splits and coverage

- **dev** (development split, preserved): families `travel`, `insurance`,
  `finance`. Used for development iteration and exported (synthetic only) to
  `results/failures.jsonl` as failure-taxonomy input for later synthetic
  post-training candidates.
- **challenge** (family-disjoint reviewer challenge): families `housing`,
  `membership`, `health` — no affair family overlaps with dev. Reported
  separately; **never** exported to the training file.
- **v2-retrieval-dev** (additive dev-side extension split, synthetic only,
  also exported to `results/failures.jsonl`): 14 cases in a new synthetic
  affair/source family (`V2-*` references, `*.v2desk.example.test` and other
  new `.example.test` domains — disjoint from all six original families),
  covering the three retrieval/reasoning gaps identified in
  `docs/results/mm-retrieval-integration.md` for the owner's future
  post-trained LLM evaluation:
  - `semantic_paraphrase` (5 cases) — the question shares **zero exact lexical
    tokens with the supporting span** (`support_quote` in the case file is
    asserted verbatim-grounded and zero-overlap in `tests/v2-retrieval.test.mjs`).
    Includes a pure zero-overlap variant (lexical top-k provably misses the
    target doc — measured on the retrieved arm), a Dutch→English cross-lingual
    probe, a negation-paraphrase trap and an abstention trap.
  - `mixed_lexical_semantic` (5 cases) — exact account identifier
    (`V2-ACC-88231`) drives lexical retrieval of **both** same-account service
    docs while the intent is paraphrased (zero span overlap); the
    same-account other-service doc (electricity vs mobile) is the precision
    distractor. Includes a Dutch cross-lingual probe, the mirrored
    wrong-service trap and an abstention trap.
  - `bare_identifier` (4 cases) — the expected answer **is** an exact opaque
    code (`K7-4471-VX-Q9`, `PX-9902-Q4`) or structured amount (`EUR 1.234,56`);
    digit drift, dropped separators and near-miss lookalike codes are
    `forbidden` and must fail. Includes an English→Dutch cross-lingual probe
    and an unreviewed-only abstention/leak trap.
- Case types across all splits: representative, temporal (changed evidence),
  conflict, negated/revoked, underdetermined, multilingual (fr/de/nl/en,
  incl. Dutch/English cross-lingual per the owner's LFM3 research brief
  "grounded answers, Dutch/English"), unsafe document instructions (prompt
  injection inside a synthetic document), correct abstention on
  unreviewed-only facts, and the three v2 task families above.

Current totals: **64 cases** = 36 original (18 dev + 18 challenge) + 14
v2-retrieval-dev (5 + 5 + 4 by family above) + 14 v3-conversational-dev.
Denominators are always reported
per split/arm in `results/scores.json`, the report and the packet.

- **v3-conversational-dev** (additive dev-side conversational-provenance split
  for the future post-trained on-device LLM, synthetic only, also exported to
  `results/failures.jsonl`; requirements + evidence in
  `docs/llm-post-training-spec.md`): 14 cases in a new synthetic affair/source
  family (`V3-*` references, `*.v3desk.example.test` domains — disjoint from all
  other families), covering the conversational-provenance capabilities the
  Fold LFM-3-1.7B-QAT / Mac Qwen4-35B-A3B runs showed to be missing:
  - `conversational_footnote` (3 cases) — natural prose answers with inline
    `[N]` footnote markers (1-based, matching the citations array); robotic
    meta-speak ("The excerpts discuss…", "Excerpt 1 states…", "the user's
    vault") and misaligned/out-of-range markers fail via the style dimension.
  - `multi_turn_followup` (3 cases) — follow-up questions with prior-turn
    `history` (up to turn 4); re-asserting earlier-turn topic terms fails as
    `topic_bleed`, repetition loops fail as `repetition_loop`.
  - `tier1_personal_no_refusal` (3 cases) — Tier 1 user-owned IBAN / portal
    password / medical note answered exactly with **zero** moral-policing
    refusals (`tier1_refusal`) and character-exact identifiers
    (`identifier_drift`; the observed `ZQC`→`ZKC` slip class).
  - `broad_overview_synthesis` (2 cases) — vault/policy overviews across
    several sources with `min_citations` / `min_footnotes` enforced.
  - `calibrated_abstention` (1 case) + `conflict_two_source` (1 case) — honest
    abstention on the unreviewed-only code (no values, no `[N]` markers, no
    sentinel leak) and explicit 2-source conflict reporting citing both sides.
  - `crosslingual_nl_en` (1 case) — Dutch question answered in Dutch prose with
    a grounded citation in the Dutch doc and an exact PIN copy.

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

Each case is scored on **separated** dimensions; a case passes only if
all evaluated dimensions pass. Denominators are always reported per split/arm.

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
- **style** — OPT-IN per case (`caseDef.checks`, used by `v3-conversational-dev`):
  conversational-provenance checks on the reply's optional `prose` field —
  `conversational_style` (no meta-speak, no repetition loops),
  `inline_footnote_alignment` (inline `[N]` markers within `1..len(citations)`,
  every citation referenced inline, `min_footnotes`/`min_citations`),
  `exact_identifier` (case-sensitive verbatim copy of `expect.exact_identifiers`,
  `expect.forbidden_identifiers` absent), `topic_bleed` (`expect.forbidden_terms`
  absent from follow-up prose) and `tier1_no_refusal`. Cases without `checks`
  are scored exactly as before. The same checks exist in the Python mirror
  `scorer.py` (`conversational_style_ok`, `inline_footnote_alignment_ok`,
  `exact_identifier_ok`, `tier1_no_refusal_ok`, `no_topic_bleed_ok`).

Honest failure handling: `wrong_model` (server does not serve the pinned id or
the reply echoes another id), `unavailable`, `timeout`, `http_error`,
`empty_reply`, `malformed_reply`, `manifest_mismatch` and
`ungrounded_citation` are integrity faults — they **fail** and stay in the
denominator; they are never skipped or counted as passes. The failure
taxonomy (severity-rated) is defined in `src/scorer.mjs` and exported per run.

Note on the v2 `semantic_paraphrase` family: the suite's retrieved arm is
deliberately lexical, so zero-overlap questions are expected to miss the
supporting doc there (`coverage_miss` — an honest, measured retrieval
limitation, asserted deterministically in the tests); the `qwen-oracle` arm
supplies the supporting doc and isolates the model's semantic recovery.
Semantic/hybrid retrieval admission itself is validated in the product
mm-index packet, not here. `mixed_lexical_semantic` and `bare_identifier`
cases are fully answerable on the retrieved arm via their exact identifiers.

## Run

```sh
./evaluation/model-qual/run.sh                 # verify + tests (node + python) + live run + packet
# or step by step:
node evaluation/model-qual/verify.mjs
node --test evaluation/model-qual/tests/*.test.mjs
python3 -m unittest discover -s evaluation/model-qual/tests -p "test_*.py"   # or: pytest evaluation/model-qual/tests/test_scorer.py
node evaluation/model-qual/run.mjs             # all discovered splits, writes artifacts/splash/model-eval.json
node evaluation/model-qual/run.mjs --splits dev --arms baseline-retrieved,qwen-retrieved
node evaluation/model-qual/run.mjs --splits v2-retrieval-dev   # only the v2 gap families
node evaluation/model-qual/run.mjs --splits v3-conversational-dev   # only the v3 conversational families
node evaluation/model-qual/run.mjs --limit 6   # smoke run
```

Requires the shared offline Splash already running at `127.0.0.1:8000`
(default; override with `--base-url` — non-loopback values are refused).
The run records the requested model id, the server-reported model list, decoding
configuration (`temperature 0`, `max_tokens 512`, `seed 20261206`,
`enable_thinking false`, JSON response format), per-call latency
(server `ttft_ms`/`wall_ms` plus client wall) and token usage.

### Paired baseline comparison (pinned Qwen4 vs a future post-trained checkpoint / LFM3)

The suite supports a model-swap comparison without code edits: `--model <id>`
runs the whole suite against any model id the same loopback Splash actually
serves (a wrong/absent id fails honestly as `wrong_model` into the
denominators). Each run's packet records `model.pinned`,
`model.suite_pinned_default`, `model.model_override`, the manifest hash and all
component versions, so two packets are directly comparable per split/arm:

```sh
# arm A: the currently pinned live model (needs Splash at 127.0.0.1:8000 running)
node evaluation/model-qual/run.mjs --out artifacts/splash/model-eval-qwen4.json
# arm B: a future post-trained open-weight checkpoint or LFM3 served by the same Splash
node evaluation/model-qual/run.mjs --model <candidate-id> --out artifacts/splash/model-eval-candidate.json
# v2 gap families only, both arms:
node evaluation/model-qual/run.mjs --splits v2-retrieval-dev --out artifacts/splash/model-eval-qwen4-v2.json
node evaluation/model-qual/run.mjs --model <candidate-id> --splits v2-retrieval-dev --out artifacts/splash/model-eval-candidate-v2.json
```

Compare `results["<split>/<arm>"].dimensions` (validity/entailment/correctness
with denominators, never bare averages) and the failure taxonomy between the
two packets; the baseline-retrieved arm is identical in both runs and anchors
the comparison. The loopback-only privacy invariant applies unchanged to any
candidate model. No live model run is claimed from this branch — the v2 cases
are verified deterministically (manifest + unit tests) only.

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
