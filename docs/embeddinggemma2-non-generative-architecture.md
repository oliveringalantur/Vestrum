# Vestrum — EmbeddingGemma 2 as the Non-Generative Intelligence Layer

> **Status:** Complete empirical investigation, live Android hybrid vault implementation (`5f56fce`), reproducible evaluation suites (`3a545a8`), and proposed `VADR-019` · **Date:** 2026-12-08
> **Related artifacts:**
> - Physical Fold runtime benchmarks: [docs/results/eg2-runtime-fold-comparison.md](results/eg2-runtime-fold-comparison.md)
> - Reproducible retrieval & decision suites: [evaluation/eg2-bench/retrieval_bench.py](../evaluation/eg2-bench/retrieval_bench.py), [evaluation/eg2-bench/decision_bench.py](../evaluation/eg2-bench/decision_bench.py), [evaluation/eg2-bench/tests/test_eval_suite.py](../evaluation/eg2-bench/tests/test_eval_suite.py)
> - Raw measured JSON results: [evaluation/eg2-bench/results/retrieval_results.json](../evaluation/eg2-bench/results/retrieval_results.json), [evaluation/eg2-bench/results/decision_results.json](../evaluation/eg2-bench/results/decision_results.json)
> - Proposed canonical ADR: `VestrumAI/10-decisions/architecture-decision-records/VADR-019-embeddinggemma2-non-generative-layer.md`

---

## 1. How Vault Retrieval Worked Before vs. Now (Clinton Hybrid Vault)

### Before (`< 5f56fce`)
- **Purely lexical / FTS5-backed search:** Queries passed through `core/src/store/search.rs` (`search_passages` / SQLite FTS5 BM25) or browser JS lexical scoring (`src/splash.ts`). Exact identifiers worked well, but paraphrases, synonyms, and cross-lingual queries failed whenever literal query words missed the source email text.
- **No on-device semantic index for the bundled Clinton archive:** The 96-source Clinton demo vault lived only in frontend JSON and had no encrypted persistent SQLCipher vector index on Android.

### Now (Live on Physical Fold `SM-F976B` in `org.vestrum.desk`)
- **Two isolated encrypted accounts inside SQLCipher `vault.db`:** `"local-owner"` (user-imported mail, exported/cleared by user controls) and `"bundled-clinton"` (the 96-source Clinton archive, seeded idempotently via `HostBridge.vaultSeedBundled` in 24-item batches and never exported as user imports).
- **On-device EmbeddingGemma 2 background indexer (`EmbeddingIndexer.kt` + `EmbeddingRunner.kt`):** Chunks every reviewed, non-deleted source in Rust (`chunk_occurrence_text`, UTF-8 safe), embeds with official task prompts (`task: search result | query: ` and `title: <subject> | text: <chunk>`) into **L2-normalized `256d` Matryoshka vectors**, and stores them encrypted inside `vault.db` keyed by `encoder_id` (`embeddinggemma-2-text-270m@256d`).
  - **Live Fold status:** `96` sources -> `317` encrypted `256d` chunks (`pendingCount: 0`, `lastError: null`), total `vault.db` = **`1.0 MB`** (`324.6 KB` vector payload).
- **`tobi/qmd`-inspired hybrid fusion in Rust (`core/src/store/search.rs` + `core/src/store/vectors.rs`):**
  - Relaxed lexical BM25 channel (`search_passages_bm25_relaxed`: strict `AND` compound phrases for digit-bearing hard tokens + stopword-filtered EN/NL `OR` BM25 for content words) fused with cosine vector search via **weighted RRF** (lexical weight `1.0`, vector weight `1.2`, `k = 60`) plus **`tobi/qmd` top-rank bonuses** (`+0.05` rank 1, `+0.02` ranks 2–3), with hard-token safety and synchronous fail-closed filtering of unreviewed/deleted/excluded occurrences on both channels.

---

## 2. Ecosystem Research & Implementation Verification (Primary Sources, 2026-12-08)

| Component | Verified Reality Today | Key Finding for Vestrum |
|---|---|---|
| **EmbeddingGemma 2 Text (`270M`)** | Matryoshka dims `128 / 256 / 512 / 768`; symmetric/asymmetric task prompts; official `.litertlm` (`164.6 MB`) and community GGUF (`UD-Q4_K_XL` `175.7 MB`, `Q8_0` `309.9 MB`). | `256d` matches `768d` on retrieval and fitted heads at `3x` smaller storage. |
| **LiteRT-LM (`0.20.1`)** | `litertlm-android:0.20.1` ships `EmbeddingEngine` (`Backend.GPU()`, `Backend.CPU()`, `Backend.NPU()`). Generic `.litertlm` runs cleanly on Fold Adreno GPU (`26 ms` query, `0.0 °C` drift over 400 embeds). Qualcomm SM8850 NPU bundle requires proprietary `libLiteRtDispatch_Qualcomm.so` (fails on NPU/GPU/CPU if absent). | Works in production on Android today; turns into a second native runtime if `LFM3` remains on `llama.cpp`. |
| **`llama.cpp` (`v0.8.0` / `b11960`)** | Native `LLM_ARCH_GEMMA_EMBEDDING2` support already compiled in Vestrum's vendored toolchain (`libvestrumllama.so`). Supports MRL truncation, pooling, normalization, and `mmproj-embeddinggemma-2-Q8_0.gguf` multimodal projection. | **Faster cold load (15x), faster query (2x), higher batch throughput, lower RAM (~207 MiB)** on Fold Oryon CPU, and shares the exact runtime running `LFM3` across Android, iOS (`Metal`), and desktop. |
| **MediaPipe `tasks-decision:1.3.0`** | Inspected AAR + POM directly on Google Maven. Live Apache-2.0 `DecisionMaker` (`BooleanQuestion`, `ChoiceQuestion`, `ScoreQuestion`, `prewarm`, `DecisionContext` accepting text/image/audio/`float[]` embedding). | **Cannot share weights** with `litertlm-android` `EmbeddingEngine` (`DecisionMakerOptions` accepts only `modelPath`/`FD`/`ByteBuffer`) and bundles a separate **`13.8 MB` `libmediapipe_tasks_decision_jni.so`**. **Rejected** as a separate mobile runtime. |
| **TypeSafe Jev & `J33-AI/j33-jev`** | Inspected HF `gemma_jev.py` directly. Fine-tunes EmbeddingGemma 2 end-to-end with `<mask>` markers + 2-layer transformer head + per-type temperature scaling (`ECE 0.019` vendor-reported). | **Mutates encoder weights (`1.09 GB` separate checkpoint)** -> cannot share weights with stock retrieval index. Adopt Jev's **typed decision interface** in Rust, not its fine-tuned weights. |
| **`tobi/qmd`** | Inspected `src/store.ts:6048`. Weighted RRF (`w / (k + rank + 1)`) + top-rank bonus (`+0.05` / `+0.02`) + 5-min idle context eviction keeping weights warm. | Weighted RRF + top-rank bonus implemented in Rust `core/src/store/vectors.rs`; idle context eviction adopted in mobile lifecycle policy. |

---

## 3. Runtime Selection Evaluation (`LiteRT-LM` vs `llama.cpp` vs `MediaPipe`)

Raw physical Fold (`SM-F976B`) measurements are archived in [docs/results/eg2-runtime-fold-comparison.md](results/eg2-runtime-fold-comparison.md). Summary:

| Dimension | `LiteRT-LM 0.20.1` (Adreno GPU) | `llama.cpp v0.8.0` (`UD-Q4_K_XL`, Oryon CPU `t=8`) | Verdict |
|---|---|---|---|
| Cold / warm load | `4,165 ms` / `1,798 ms` | **`272 ms` / `272 ms`** | `llama.cpp` wins (`15.3x` cold, `6.6x` warm) |
| Warm single query (`256d`) | `26 ms` p50 (`27 ms` p95) | **`13.2 ms`** (`15.5 ms` at `t=4`) | `llama.cpp` wins (`2x` faster) |
| Batch throughput | `36.4–37.3 docs/s` (batch 8) | **`44.1 docs/s`** (`2,059 tok/s`, batch 16 `-ub 512`) | `llama.cpp` wins (`+20%`) |
| Resident memory | `~333 MB` (`233 MB` GL mtrack) | **`~207 MiB`** (`80.2` repack + `54.5` compute + `~72` mmap) | `llama.cpp` wins (`~126 MB` leaner) |
| Thermal stability (400 embeds) | **`25.0 °C -> 25.0 °C` (`+0.0 °C`, `0%` drift)** | Not yet 400-embed thermally profiled | LiteRT-LM GPU verified cool |
| Cross-runtime cosine parity | `0.9816` mean vs `llama.cpp Q8_0` | **`0.9900`** mean vs `Q8_0` | Both faithful; never mix `encoder_id`s |
| Coexistence with `LFM3` | Adds 2nd native stack if `LFM3` stays on `llama.cpp` | **Zero 2nd stack** (shared `libvestrumllama.so` Android+iOS+desktop) | Single-stack convergence wins |
| Future multimodal NPU path | Turnkey `.litertlm` `440M`/`740M` GPU/NPU bundles | `mmproj-embeddinggemma-2-Q8_0.gguf` (CPU/Vulkan/Metal, no QNN NPU) | LiteRT-LM leads only when QNN NPU ships |

### Proposed Runtime Decision (`VADR-019`)
1. **Keep the `EmbeddingRunner` + `encoder_id` abstraction** so Rust storage and product surfaces stay runtime-agnostic.
2. **Do NOT maintain two permanent production inference stacks** without demonstrated material benefit (`VADR-014`, `VADR-017`). Converge `EmbeddingGemma 2` onto whichever single native stack carries `LFM3`:
   - If `LFM3` standardizes on **`llama.cpp`** across Android + iOS -> migrate text `EmbeddingGemma 2` (`UD-Q4_K_XL.gguf`) onto `libvestrumllama.so` (re-indexing cleanly under a new `encoder_id`).
   - If `LFM3` migrates to **`LiteRT-LM`** (or multimodal `440M`/`740M` NPU/GPU is prioritized on Android) -> keep `LiteRT-LM` as the single stack.
3. **Reject `MediaPipe tasks-decision:1.3.0`** as a runtime dependency; implement typed decisions + fitted `1–65 KB` heads directly in **Rust** over frozen `256d` embeddings.

---

## 4. Vault Retrieval Evaluation Results

Measured with `evaluation/eg2-bench/retrieval_bench.py` (`embeddinggemma-2-text-270m.litertlm`, sha256 `2d079ee2...ab286fb`, `31/31` unit tests green). Answerable-only ranking metrics are reported cleanly separate from unanswerable FPR and exclusion leaks:

| Dataset (Answerable / Unans) | Retriever | R@1 | R@3 | R@5 | MRR | nDCG@5 | Unans FPR@0.55 | Raw Excl Leak |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| `v2-retrieval-dev` (`11 / 3`) | `bm25` | `0.455` | `1.000` | `1.000` | `0.697` | `0.775` | n/a | n/a |
| | `eg2-256d` | `0.727` | `1.000` | `1.000` | `0.848` | `0.887` | **`1.00`** | n/a |
| | `hybrid-256d` | `0.727` | `0.909` | `1.000` | `0.841` | `0.881` | **`1.00`** | n/a |
| `v3-conversational-dev` (`13 / 1`) | `bm25` | `0.769` | `1.000` | `1.000` | `0.885` | `0.888` | n/a | n/a |
| | `eg2-256d` | `0.846` | `1.000` | `1.000` | `0.923` | `0.936` | **`1.00`** | n/a |
| | **`hybrid-256d`** | **`0.923`** | **`1.000`** | **`1.000`** | **`0.962`** | **`0.945`** | **`1.00`** | n/a |
| `eg2-retrieval-hard-v1` (`25 / 10`) | `bm25` | `0.880` | `0.960` | `1.000` | `0.923` | `0.937` | n/a | **`0.60`** |
| | `eg2-128d` | `0.800` | `1.000` | `1.000` | `0.893` | `0.929` | **`1.00`** | **`0.60`** |
| | `eg2-256d` | `0.880` | `1.000` | `1.000` | `0.927` | `0.945` | **`1.00`** | **`0.60`** |
| | `eg2-768d` | `0.840` | `1.000` | `1.000` | `0.913` | `0.936` | **`0.90`** | **`0.60`** |
| | **`hybrid-256d`** | **`0.920`** | **`0.960`** | **`1.000`** | **`0.943`** | **`0.956`** | **`1.00`** | **`0.60`** |
| | `hybrid-768d` | `0.920` | `0.960` | `1.000` | `0.943` | `0.956` | **`0.90`** | **`0.60`** |

### Key Retrieval Conclusions
1. **`256d` is the optimal persistent dimension:** Exact tie with `512d` and `768d` on `eg2-retrieval-hard-v1` (`0.920 R@1 / 0.943 MRR / 0.956 nDCG@5`) at `3x` lower encrypted storage (`1,024 B/chunk` vs `3,072 B/chunk`). `128d` degrades `eg2` R@1 (`0.880 -> 0.800`).
2. **Cosine thresholds CANNOT detect unanswerable queries:** Unanswerable FPR is **`90%–100%`** even at `0.55` cosine (and `70%–100%` at `0.65`). Answerability/refusal must remain with Rust exact-anchor checks + grounded LFM3 verification.
3. **Superseded facts require deterministic timestamps/edges:** Dense-only `eg2-256d` dropped to `0.25 R@1` on superseded updates (old and new docs are semantically almost identical); `hybrid-256d` recovered to `0.50`, and full resolution requires Rust `received_at` / KG `supersedes` edges.
4. **Rust synchronous pre-filtering is mandatory:** Raw unfiltered ranking leaked excluded/unreviewed sources at top-1 in **`60%`** (`3/5`) of exclusion pools.

---

## 5. Non-Generative Decision Workloads, Calibration & Fitted Heads (`13` Workloads)

Measured with `evaluation/eg2-bench/decision_bench.py` over `754` synthetic cases (`34` train / `24` held-out test per workload, zero train/test text leakage verified by `test_zero_train_test_text_leakage`), using frozen `256d` EmbeddingGemma 2 features (`OrdSens = 0.00` permutation invariance across all 13 workloads):

| # | Workload | Zero-Shot F1 (ECE) | Cal-ZS ECE | Linear `256d` F1 (ECE, Size) | MLP `256d` F1 (ECE, Brier, Size) | MLP SelAcc@0.75 (Cov) |
|---|---|---:|---:|---|---|---|
| 1 | `intent_classification` | `0.55` (`0.37`) | `0.25` | `0.92` (`0.24`, `5.0 KB`) | `0.92` (`0.11`, `0.10`, `65.5 KB`) | `1.00` (`0.71`) |
| 2 | `tool_routing` | `0.58` (`0.46`) | `0.23` | `0.96` (`0.29`, `5.0 KB`) | `0.91` (`0.06`, `0.05`, `65.5 KB`) | `1.00` (`0.96`) |
| 3 | `retrieval_routing` | `0.65` (`0.45`) | `0.18` | `1.00` (`0.23`, `4.0 KB`) | `1.00` (`0.04`, `0.01`, `65.3 KB`) | `1.00` (`1.00`) |
| 4 | `memory_relevance` | `0.79` (`0.28`) | `0.16` | `0.92` (`0.11`, `1.0 KB`) | `0.92` (`0.08`, `0.15`, `64.8 KB`) | `0.92` (`1.00`)* |
| 5 | `entity_classification` | `0.70` (`0.50`) | `0.28` | `1.00` (`0.32`, `5.0 KB`) | `1.00` (`0.08`, `0.03`, `65.5 KB`) | `1.00` (`0.96`) |
| 6 | `relationship_classification` | `0.25` (`0.08`) | `0.18` | `0.66` (`0.30`, `5.0 KB`) | `0.82` (`0.10`, `0.19`, `65.5 KB`) | `1.00` (`0.67`) |
| 7 | `document_classification` | `0.86` (`0.72`) | `0.36` | `1.00` (`0.15`, `7.0 KB`) | `1.00` (`0.04`, `0.00`, `66.0 KB`) | `1.00` (`1.00`) |
| 8 | `evidence_relevance` | `0.48` (`0.12`) | `0.13` | `0.87` (`0.17`, `3.0 KB`) | `0.87` (`0.10`, `0.10`, `65.0 KB`) | `1.00` (`0.83`) |
| 9 | `information_sufficiency` | `0.30` (`0.05`) | `0.13` | `0.87` (`0.20`, `3.0 KB`) | `0.87` (`0.13`, `0.19`, `65.0 KB`) | `0.95` (`0.88`) |
| 10 | `task_complexity` | `0.52` (`0.28`) | `0.17` | `0.91` (`0.36`, `4.0 KB`) | `0.91` (`0.07`, `0.12`, `65.3 KB`) | `1.00` (`0.92`) |
| 11 | `inference_tier_routing` | `0.40` (`0.16`) | `0.16` | `0.90` (`0.34`, `4.0 KB`) | `0.90` (`0.06`, `0.09`, `65.3 KB`) | `1.00` (`0.92`) |
| 12 | `agent_continuation` | `0.49` (`0.29`) | `0.21` | `0.89` (`0.14`, `4.0 KB`) | `0.83` (`0.09`, `0.12`, `65.3 KB`) | `1.00` (`0.88`) |
| 13 | `contradiction_detection` | `0.51` (`0.16`) | `0.09` | `0.86` (`0.28`, `3.0 KB`) | `0.86` (`0.09`, `0.16`, `65.0 KB`) | `1.00` (`0.88`) |

*\*OOD Caution (Critical Audit Finding):* On `memory_relevance`, the MLP head was **overconfidently wrong on `2/2` OOD cases** (`87.5%` coverage at `>= 0.90` confidence with `9.5%` residual risk), and across synthetic datasets `N=34` train / `24` test shares domain vocabulary. Therefore:
1. **Stock zero-shot cosine** is NOT viable for production routing/decision workloads (except coarse document tagging).
2. **Fitted `1–65 KB` heads over frozen `256d` embeddings** unlock dramatic accuracy and calibration gains at **zero extra model weight cost** (`< 0.1 ms` pure Rust forward pass, reusing the exact query/doc vector already computed for retrieval).
3. **Production gating:** Before shipping any fitted head in production, add an explicit **OOD distance gate** (cosine distance to nearest training class centroid / Mahalanobis threshold) and validate on a larger real-world non-template held-out dataset.

---

## 6. Capability Matrix (Three-Layer Separation)

| Workload | Recommended Layer | Mechanism | Escalation / Abstention Rule |
|---|---|---|---|
| Ownership, visibility, exclusion, redaction, `commit()` | **Layer 1: Deterministic Rust** | SQLCipher + synchronous pre-filter + immutable locators | Never delegated to ML |
| Exact IDs, IBANs, PINs, dates, monetary values | **Layer 1: Deterministic Rust** | Hard-token regex + compound FTS5 phrases | Exact match overrides semantic rank |
| Hybrid retrieval (paraphrase, multilingual, multi-doc) | **Layer 1 + Layer 2 (`EG2 256d`)** | Weighted RRF (`1.0` lex / `1.2` vec, `k=60`, `+0.05/+0.02`) | Always cite immutable source locators |
| Document classification & entity type tagging | **Layer 2 (`EG2 256d` + fitted head)** | Pure-Rust linear (`5–7 KB`) or MLP (`65 KB`) head | If max prob `< 0.75` or OOD -> tag `unclassified` / defer |
| Intent, retrieval & tool routing | **Layer 2 (`EG2 256d` + fitted head) + Rust rules** | Rust exact-ID rule first, then calibrated head (`65 KB`) | If confidence `< 0.80` or OOD -> default to safe `hybrid_semantic` |
| Inference tier & task complexity routing | **Layer 2 (advisory) + User explicit policy** | Calibrated head recommends On-phone Instant/Default/Think | **NEVER silently escalate to Home/Tier 4** (`VADR-011`) |
| Memory relevance triage | **Layer 2 (`EG2 256d` + fitted head + OOD gate)** | Proposes candidate memory items | Require OOD gate + user/evidence confirmation before durable promotion |
| Evidence relevance pre-scoring | **Layer 2 (`EG2 256d` + fitted head)** | Re-ranks / trims candidate passages before prompt packing | Never drops exact-ID hits; LFM3 still verifies |
| Relationship & entity dedup/alias discovery | **Layer 2 (candidate generation ONLY)** | Nearest-neighbor + `65 KB` MLP candidate scorer | **Never auto-merge or promote facts**; requires Rust evidence or confirmation |
| Contradiction detection & info sufficiency | **Layer 2 (triage flag) -> Layer 1 + Layer 3 (`LFM3`)** | Flags candidate conflicts/gaps for verification | **Layer 3 (`LFM3`) + Rust metadata** (`received_at`, `supersedes`) decide |
| Agent continuation | **Layer 1 (budget/stop rules) + Layer 3 (`LFM3`)** | Layer 2 advisory only; hard step/token caps in Rust | Abstain cleanly when evidence is missing |
| Grounded prose answers, multi-hop synthesis, drafting | **Layer 3 (`LFM3`)** | On-demand autoregressive generation with inline footnotes | Verified by Rust provenance & locator checks |

---

## 7. Personal Knowledge Graph (KG) Integration Boundaries

Per `VADR-002`, `VADR-007` (SQLite adjacency baseline), and `VADR-018`:

1. **Candidate-Only Semantic Operations:** EmbeddingGemma 2 `256d` embeddings may propose:
   - Entity alias/dedup candidates (e.g., `"Dr. J. van Dijk"` <-> `"Jan van Dijk"`, cosine `>= 0.82` + lexical overlap).
   - Typed relationship candidates (`works_at`, `billed_by`, `scheduled_with`) via a `65 KB` Rust MLP head.
   - Contradiction / supersession candidates across chunks sharing an entity anchor.
2. **Strict Source-Anchored Authority Invariants:**
   - Every promoted KG edge MUST carry `(source_occurrence_id, projection_digest, byte_range, timestamp, confidence, verification_state)`.
   - `verification_state` starts as `candidate_unverified` for any Layer 2 output; promotion to `verified` requires deterministic extraction (e.g., email headers/structured fields), grounded `LFM3` verification with source quotes, or explicit user confirmation.
   - **Cascade invalidation:** Deleting, excluding, or revising a source occurrence synchronously hides all dependent embeddings and KG edges in Rust before background cleanup (`VADR-018`).

---

## 8. Mobile Memory, Lifecycle & Multimodal Compatibility

### Memory & Lifecycle Policy (`VADR-016`)
- **Measured on 16 GB Fold:** Concurrent `LFM3-1.7B-QAD-Q4_0` + `EmbeddingGemma 2 GPU` + 96-source indexed Clinton vault = **`2.10–2.68 GB` TOTAL PSS**.
- **Target 6–8 GB flagship / 4-year-old Android & iOS envelope (`<= 1.6 GB` safe ceiling):**
  1. **Keep `EmbeddingGemma 2` (`~207–333 MB`) warm/resident** during foreground sessions so interactive hybrid search and Rust decision routing stay `< 30 ms`.
  2. **Load `LFM3` (`~1.0–1.5 GB`) strictly on demand**, evicting its KV cache/context after `5 min` idle (inspired by `tobi/qmd`) and unloading weights immediately on `onTrimMemory(TRIM_MEMORY_RUNNING_LOW)` or app backgrounding.
  3. **Interactive-first scheduling:** `EmbeddingIndexer` yields between small batches (`batch=4..8`), pauses immediately whenever an interactive Chat/Search query arrives, and backs off under Android thermal status `>= LIGHT` or battery-saver mode.
  4. **Safe `encoder_id` migrations:** Every vector row is keyed by `encoder_id` (`<family>:<quant>:<dim>`). Switching runtimes or dimensions creates a parallel space and swaps atomically after backfill — never mixing incompatible spaces.

### Future Multimodal Compatibility (`VADR-018`)
- `EmbeddingGemma 2` shares a unified semantic space across text (`270M`), text+vision (`440M`), text+audio (`570M`), and full multimodal (`740M`), matching Vestrum's `occurrence_id + projection_digest + modality_anchor` schema:
  - Text anchor: `(occurrence_id, projection_digest, byte_start, byte_end)`
  - Image/PDF page anchor: `(occurrence_id, projection_digest, page_or_frame, bbox_px)`
  - Audio/video anchor: `(occurrence_id, projection_digest, track_id, start_ms, end_ms)`
- Adding vision/audio encoders later enqueues only missing modality projections without invalidating existing text vectors, and coexists cleanly with future `LFM3 Omni` under the same resident-encoder / on-demand-generator lifecycle.

---

## 9. Prioritized Limitations & Engineering Backlog

1. **P0 — Founder ratification of `VADR-019` runtime convergence (`llama.cpp` vs `LiteRT-LM`)** linked to `LFM3` runtime strategy + iOS physical benchmark (`EXP-06` on iPhone Metal/CoreML).
2. **P0 — OOD detection & larger real-world decision dataset** (non-template multi-domain corpus + centroid/Mahalanobis OOD gate) before shipping any fitted Rust decision head in production routing.
3. **P1 — Pure-Rust Jev-inspired `DecisionHead` module (`core/src/decision.rs`)** executing versioned `1–65 KB` linear/MLP weights + temperature scaling + OOD abstention over frozen `256d` vectors in `< 0.1 ms` (zero external ML runtime).
4. **P1 — Superseded-fact temporal boost & KG `supersedes` edge** in Rust `search_hybrid` to close the `0.50` superseded-query R@1 gap.
5. **P2 — Unplugged battery-drain & 10,000-doc initial-index thermal/memory benchmark** on both 16 GB Fold and a 6–8 GB older device (`FD-11`).
6. **P2 — Qualcomm QNN NPU dispatch packaging** (`libLiteRtDispatch_Qualcomm.so`) if `LiteRT-LM` is selected for future `440M`/`740M` multimodal NPU acceleration.
7. **Review note:** Claude Opus 5.5 (`ROLE: INDEPENDENT_OPUS_SPECIALIST`) reviewed the codebase and surfaced 4 concrete findings (VADR-018 register placement, VADR-014/017 adapter constraint, retrieval benchmark answerable-only denominator ceiling, and `memory_relevance` MLP OOD overconfidence — all fixed/incorporated above) before hitting third-party quota (`429 RESOURCE_EXHAUSTED`). Re-run a full Opus pass once quota resets before promoting `VADR-019` to `Accepted`.
