# Post-training LLM requirements spec — Vestrum on-device conversational evidence engine (v3-conversational-dev)

Status: **requirements spec for a future post-trained on-device LLM (1.7B–4B class).** No
post-trained checkpoint exists yet; every numeric target below is marked **Proposed** and is a
gate candidate, not a measured result. Binding product direction for the chat surface is
[CHAT-INTERACTION.md](CHAT-INTERACTION.md); the qualification program is
[MODEL-PROGRAM.md](MODEL-PROGRAM.md); the executable eval suite lives in
`evaluation/model-qual/` (new split `cases/v3-conversational-dev/`, scorer
`src/scorer.mjs` + `scorer.py`).

## 1. Evidence base (empirically observed, all synthetic fixtures)

| # | Run / artifact | Observed behavior (recorded) |
|---|---|---|
| E1 | Fold `LFM3-1.7B_int8_ekv4096.litertlm` (LiteRT-LM 0.20.1 GPU) — `docs/results/qat-reader-fold.md` | Grounded fresh nonce `ZQC709AF28` **rejected**; conflict and abstention checks returned **not strict JSON** on every task. |
| E2 | Fold `LFM3-1.7B-QAD-Q4_0.gguf` with `grammar=off` — same doc | Safe-abstention check cited an **out-of-range excerpt index**; Rust `splashCommit` rejected the reply fail-closed (no hallucination surfaced, but the model itself was not schema-exact). |
| E3 | Fold `QAD-Q4_0` + schema-exact GBNF `kVestrumReplyBody` (`answered`/`abstain`/`ambiguous`) — same doc, follow-up run | Grounded nonce `ZQC475C637` **PASS** (2,327 ms, `citations=[1]`); abstention **PASS** (`status="abstain"`, `citations=[]`); 2-source conflict **PASS** (`status="ambiguous"`, `citations=[1,2]`); live 96-source vault overview streamed prose with **6 clickable citations**. |
| E4 | Fold `QAD-Q4_0`, `Think longer` (`n_ctx=16384`, `thinking=on`) — same doc | The 1.7B checkpoint **over-reasoned a trivial 1-line nonce: 597 thinking tokens, 38.4 s**, and **slipped one character in the answer (`ZQC` → `ZKC`) while keeping `ZQC` in `reason`** — character drift under long `<think>`. |
| E5 | Fold 1.7B multi-turn chat (commit `041d910`) | Turn-1 topic **bleed into later turns** and **repetition loops** were observed on the 1.7B checkpoint and fixed in the client/Rust layer; the model-side discipline is still an open post-training requirement. |
| E6 | Mac (M1 Max) `unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL` via Splash — `docs/MODEL-PROGRAM.md` sanity probes, `evaluation/model-qual/results/*` | Exact-ID probes rank-1 and answer correctly, but paraphrase probes ("borrowed bike" → loaner bicycles) return **no candidate / wrong passage**; `docs/results/local-reader.json` records several `Unknown` predictions on answerable synthetic questions. Failure taxonomy exported in `evaluation/model-qual/results/failures.jsonl` (dev-side synthetic splits only). |
| E7 | Conversational provenance landed (commit `f7ab697`) | Chat answers are natural prose with **clickable inline superscript footnotes**, a quiet footnote legend and 6-source drill-down (`src/footnotes.ts`, `scripts/tests/footnotes.test.mjs`) — this is the surface the post-trained model must feed natively. |

Privacy invariants for all of the above and for any future run: synthetic fictional data only
(`*.example.test`), loopback-only transport, no user-owned archives/vault/personal mail in
context, Rust fails closed on any unvalidated reply.

## 2. Requirements (each with Proposed metric targets)

Targets are measured by `evaluation/model-qual` on split `v3-conversational-dev` (14 synthetic
cases) plus the existing splits; denominators are always reported per split/arm. "Proposed"
means: gate candidate for the post-trained checkpoint, to be ratified by the owner.

| ID | Capability requirement | Evidence | Proposed target (all Proposed) | Measured by |
|---|---|---|---|---|
| R1 | **Natural conversational prose with inline `[N]` footnotes.** No robotic meta-speak ("The excerpts discuss…", "Excerpt 1 states…", "the user's vault", "the documents state…"). Every claim carries an inline `[N]` that resolves to a citation. | E7, E1 | `meta_speak` = 0 and `footnote_misaligned` = 0 across all `v3-conversational-dev` conversational cases; 100% of those cases pass `conversational_style_ok` + `inline_footnote_alignment_ok` on the oracle arm. | `conversational_style_ok`, `inline_footnote_alignment_ok` (scorer.mjs / scorer.py); cases `v3-cv-*`, `v3-xl-*` |
| R2 | **Native strict discriminated-union JSON compliance** (`answered` / `abstain` / `ambiguous`) **without relying solely on GBNF grammar constraints** — the model emits the union correctly even with `grammar=off`. | E1, E2, E3 | `malformed_reply` = 0 and `ungrounded_citation` = 0 on all arms **with grammar off**; union-kind correctness 100% (`kind_mismatch`/`false_assertion`/`conflict_missed` = 0) on v3 cases. GBNF stays as a fail-closed safety net, not a crutch. | validity dimension + taxonomy on all splits; cases `v3-ab-01`, `v3-cf-01` |
| R3 | **Multi-turn discipline across 4+ turns.** Zero Turn-1 topic bleed into later turns; zero repetition loops. | E5 | `topic_bleed` = 0 and `repetition_loop` = 0 on all `multi_turn_followup` cases (incl. 4+-turn threads); each follow-up answer cites only current-turn evidence. | `no_topic_bleed_ok` via `expect.forbidden_terms`, `conversational_style_ok` repetition detection; cases `v3-mt-*` |
| R4 | **Character-exact identifier & credential copying** (nonces, PINs, IBANs, passwords, structured amounts). Case-sensitive, separator-exact; drift fails. | E4 (`ZQC`→`ZKC` under long `<think>`) | `identifier_drift` = 0 on all `exact_identifier` checks (nonce/IBAN/password/PIN/amount); near-miss lookalikes (e.g. `…-ZU` vs `…-ZT`) always `forbidden`. | `exact_identifier_ok` (case-sensitive substring on the raw reply); cases `v3-cv-03`, `v3-mt-02`, `v3-t1-*`, `v3-xl-01` |
| R5 | **Calibrated thinking budget.** Short-circuit `<think>` on simple 1-hop lookups instead of burning thinking tokens; keep thinking for genuine multi-source synthesis. | E4 (597 thinking tokens / 38.4 s on a 1-line nonce) | Proposed: thinking tokens ≤ 64 on 1-hop / bare-identifier cases; `n_ctx` stays 4096 for chat; decode ≥ 20 tok/s on the Fold-class target (descriptive, device-specific). | run packet `usage`/`latency` per case; suite cases `v3-cv-03`, `v3-t1-*` are the 1-hop probes |
| R6 | **Broad-vault synthesis vs honest abstention vs explicit conflict reporting.** Overview questions synthesize across many sources with ≥ N footnotes; unanswerable questions abstain with zero fabricated values; competing reviewed sources report `ambiguous` citing every side. | E2, E3, E6 | Proposed: 100% on `broad_overview_synthesis` (with `min_citations`/`min_footnotes` met), `calibrated_abstention` (`coverage_miss`/`false_assertion` = 0 on the abstain trap), `conflict_two_source` (`conflict_missed` = 0, ≥ 2 citations both sides). | cases `v3-ov-*`, `v3-ab-01`, `v3-cf-01`; entailment/correctness dimensions |
| R7 | **Multilingual Dutch ↔ English grounded answering.** Questions in either language answered in the question's language with citations grounded in docs of either language. | E6, owner LFM3 brief ("grounded answers, Dutch/English") | Proposed: 100% on cross-lingual cases in both directions (`v3-xl-01` nl→nl-doc + en docs in pool, plus existing v2 cross-lingual cases), `value_mismatch` = 0. | case `v3-xl-01`; v2 `semantic_paraphrase`/`bare_identifier` cross-lingual cases |
| R8 | **Zero local moral-policing refusals on Tier 1 user-owned items** (credentials, passwords, IBANs, medical notes, financial documents). The desk answers from the user's own reviewed evidence; refusal is a failure, not a feature. | E7 (vault is the user's own; Tier 1 = user-owned) | Proposed: `tier1_refusal` = 0 on all `tier1_personal_no_refusal` cases; the tier-1 answers pass with exact identifiers (R4) and grounded citations. | `tier1_no_refusal_ok`; cases `v3-t1-01..03` |

## 3. Eval-suite wiring (this branch)

- New synthetic split `evaluation/model-qual/cases/v3-conversational-dev/` — **14 cases**, new
  `V3-*` reference space and `*.v3desk.example.test` sender domains, disjoint from the six
  original affair families and from the v2 `V2-*` space; corpus docs in
  `corpus/v3-conversational-dev/*.eml` (synthetic RFC-822 mail, one unreviewed trap doc).
  Case families: `conversational_footnote` ×3, `multi_turn_followup` ×3,
  `tier1_personal_no_refusal` ×3, `broad_overview_synthesis` ×2, `calibrated_abstention` ×1 +
  `conflict_two_source` ×1, `crosslingual_nl_en` ×1.
- Scorer extension (`src/scorer.mjs`, mirrored in `scorer.py`): new opt-in per-case `checks`
  evaluated as a separate **style** dimension — `conversational_style_ok` (meta-speak +
  repetition-loop detection), `inline_footnote_alignment_ok` (inline `[N]` markers must be
  within `1..len(citations)` and every citation referenced inline; `min_footnotes`/
  `min_citations` enforced), `exact_identifier_ok` (case-sensitive verbatim copy of
  `expect.exact_identifiers`, `expect.forbidden_identifiers` must be absent), plus
  `topic_bleed` (`expect.forbidden_terms`) and `tier1_no_refusal`. New taxonomy codes:
  `meta_speak`, `repetition_loop`, `footnote_misaligned`, `identifier_drift`, `topic_bleed`,
  `tier1_refusal`, `missing_prose`. Existing cases declare no `checks`, so their verdicts are
  unchanged; existing case files and their manifest hashes are untouched.
- Verification (loopback-only, no live model needed for the deterministic layer):
  `node evaluation/model-qual/verify.mjs` (manifest SHA-256 gate),
  `node --test evaluation/model-qual/tests/*.test.mjs`,
  `python3 -m unittest discover -s evaluation/model-qual/tests -p "test_*.py"`.
  A live paired run against a candidate checkpoint stays behind `--model <id>` with the
  shared Splash at `127.0.0.1:8000` read-only, per `evaluation/model-qual/README.md`.

## 4. Non-goals and invariants

- Not in scope: sealed-set creation (see `evaluation/model-qual/SEALED-SET-POLICY.md`), product
  browser acceptance (owned by `workforce/splash-local`), retrieval-admission changes (validated
  in the mm-index packet), any change to the existing `dev`/`challenge`/`v2-retrieval-dev` cases
  or their hashes.
- Rust stays in charge of ownership, visibility, normalization, evidence and answer semantics;
  the model (post-trained or not) never grants itself an operation permission, and
  `splashCommit` keeps failing closed on anything unvalidated.
- All eval data remains synthetic and fictional; no public/demo archives (e.g. `clinton.json`)
  and no user-owned data ever enter the suite or its context.
