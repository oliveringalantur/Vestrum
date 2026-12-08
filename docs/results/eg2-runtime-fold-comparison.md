# EmbeddingGemma 2 — Physical Fold Runtime Comparison & Ecosystem Verification

- **Date:** 2026-12-08
- **Device:** Samsung Galaxy Z Fold (`SM-F976B` / `q8q`, Snapdragon 8 Elite Gen 5 / SM8850 Oryon CPU + Adreno GPU, Android 16)
- **App under test:** `org.vestrum.desk` (commit `5f56fce`, in-place debug build with both `libvestrumllama.so` / `llama.cpp v0.8.0` and `com.google.ai.edge.litertlm:litertlm-android:0.20.1`)
- **Methodology:** All timings below were measured directly on the physical Fold via `adb`, using synthetic prompts and documents (`16` synthetic passages for cross-runtime parity, `8` queries + `8` passages per iteration for LiteRT-LM `/v1/bench/embedding`, `25` consecutive iterations = `400` embeddings for sustained thermal behavior).

## 1. Verified Artifact & Ecosystem Inventory

| Artifact / Library | Version / Source | Verified Size & Hash | Verified Runtime Status (2026-12-08) |
|---|---|---|---|
| `embeddinggemma-2-text-270m.litertlm` | Google `litert-community` | `164,626,432 B` (`157.0 MiB`), sha256 `2d079ee2...ab286fb` | **Works live** in `org.vestrum.desk` via `litertlm-android:0.20.1` (`Backend.GPU()`, Adreno GPU; `CPU` fallback). |
| `embeddinggemma-2-text-270m_Qualcomm_SM8850.litertlm` | Google `litert-community` | `202.3 MB` | **Blocked without Qualcomm QNN runtime** (`libLiteRtDispatch_Qualcomm.so` absent from APK -> fails on NPU, GPU, and CPU). |
| `embeddinggemma-2-UD-Q4_K_XL.gguf` | `unsloth/embeddinggemma-2-GGUF` | `175.7 MB`, sha256 `ea905fd0...19493` | **Works live** on physical Fold via `llama.cpp v0.8.0` (`LLM_ARCH_GEMMA_EMBEDDING2`, `-O3 -march=armv8.2-a+dotprod+fp16+i8mm`). |
| `embeddinggemma-2-Q8_0.gguf` | `ggml-org/embeddinggemma-2-GGUF` | `309.9 MB`, sha256 `2188ac1d...2ebb840` | **Works live** on physical Fold via `llama.cpp v0.8.0` Oryon CPU. |
| `com.google.mediapipe:tasks-decision:1.3.0` | Google Maven AAR (inspected directly) | Ships separate `13.8 MB` `libmediapipe_tasks_decision_jni.so` + `tasks-core:1.3.0` | **Live Apache-2.0 API** (`BooleanQuestion`, `ChoiceQuestion`, `ScoreQuestion`, `prewarm`, `DecisionContext` with text/image/audio/precomputed `float[]` embedding). **Cannot share** a `litertlm-android` `EmbeddingEngine` instance (`DecisionMakerOptions` accepts only `modelPath`/`FD`/`ByteBuffer`), so adding it loads duplicate weights + 13.8 MB native binary. |
| `J33-AI/j33-jev` | Hugging Face (`gemma_jev.py` inspected) | `1.09 GB` checkpoint | Fine-tunes EmbeddingGemma 2 end-to-end with `<mask>` markers + 2-layer transformer head + per-type temperature scaling (`ECE 0.019` vendor-reported). **Mutates encoder weights** -> cannot share weights with stock EmbeddingGemma 2 retrieval index. |

## 2. Head-to-Head Runtime Benchmarks on Physical Fold (`SM-F976B`)

| Metric | LiteRT-LM `0.20.1` (`text-270m.litertlm`, Adreno GPU) | `llama.cpp v0.8.0` (`UD-Q4_K_XL.gguf`, Oryon CPU `t=8`) | `llama.cpp v0.8.0` (`Q8_0.gguf`, Oryon CPU `t=8`) |
|---|---|---|---|
| Model file size on disk | `164.6 MB` | `175.7 MB` | `309.9 MB` |
| Cold load (first init / shader compile) | `4,165 ms` | **`272 ms`** (15.3x faster) | `287–289 ms` |
| Warm load (cached shader / mmap) | `1,798 ms` | **`272 ms`** (6.6x faster) | `287 ms` |
| Single query latency (`256d`, warm) | `26 ms` median (`26–27 ms` p95) | **`13.2 ms`** (`-ub 2048`, `1,363 tok/s`) | `20.6 ms` (`-ub 2048`) |
| Single query latency (`t=4` / `t=6`) | n/a (GPU) | `15.5 ms` (`t=4`), `20.9 ms` (`t=6`) | — |
| Batch throughput | `216–220 ms` / 8 docs (**`36.4–37.3 docs/s`**) | **`362.9 ms` / 16 docs (`22.7 ms/doc`, `44.1 docs/s`, `2,058.6 tok/s`, `-ub 512`)**; `443.2 ms` (`1,685 tok/s`, `-ub 2048`) | `751.2 ms` / 16 docs (`46.9 ms/doc`, `994.4 tok/s`) |
| Runtime memory footprint | `~233 MB` GL mtrack + ~100 MB runtime (`~333 MB` est.) | **`~207 MiB`** (`80.2 MiB` CPU_REPACK + `54.5 MiB` compute + `~72 MiB` mmap) | `~362 MiB` (`132.2 MiB` CPU_REPACK + `230.1 MiB` compute) |
| Unit L2 norm (`256d`) | `[0.9999999994, 1.0000000541]` | `1.0000` (normalized) | `1.0000` (normalized) |
| Coexistence with `LFM3` (`libvestrumllama.so`) | Second inference runtime in APK (`litertlm-android`) | **Single unified C++ runtime** (`libvestrumllama.so`) across Android, iOS & desktop | Same unified C++ runtime |
| Future multimodal (`vision`/`audio`) path | Turnkey `.litertlm` GPU/NPU multimodal bundles (`440M`/`740M`) | Supported via `mmproj-embeddinggemma-2-Q8_0.gguf` (`mtmd`), CPU/Vulkan only (no Qualcomm NPU delegate) | Same `mmproj` path |

## 3. Cross-Runtime & Quantization Equivalence (`16` Synthetic Docs, `256d` MRL)

Pairwise cosine similarity of identical inputs across runtimes and quantizations:

- `llama.cpp Q8_0` vs `llama.cpp UD-Q4_K_XL`: **mean `0.98995`**, min `0.98565`
- `llama.cpp Q8_0` vs `LiteRT-LM 0.20.1`: **mean `0.98156`**, min `0.97354`

Both runtimes produce nearly identical geometry (`> 0.98` mean cosine). Because minor numerical drift exists across runtimes/quantizers, Vestrum tags every persisted vector row with `encoder_id` (e.g. `embeddinggemma-2-text-270m@256d`) and must re-index if switching runtime/quantization (`VADR` invariant: never mix vectors from different `encoder_id`s in one cosine scan).

## 4. Sustained Thermal Stability & Live Clinton Vault Measurements (`org.vestrum.desk` on Fold)

### Sustained 400-Embedding Series (`LiteRT-LM 0.20.1`, Adreno GPU, `25` consecutive `/v1/bench/embedding` calls)
- **Total embeddings:** `400` (`200` queries + `200` doc chunks) in `16.18 s` (including HTTP loopback overhead)
- **Battery temperature:** `25.0 °C` before -> `25.0 °C` after (max `25.0 °C`, `+0.0 °C` delta)
- **Android Thermal Status:** `0` (`THERMAL_STATUS_NONE`) before and after
- **Latency drift:**
  - First 5 batch-8 latencies: `[214, 213, 214, 214, 214]` ms
  - Last 5 batch-8 latencies: `[216, 215, 215, 212, 214]` ms
  - First 5 & last 5 single-query medians: `[26, 26, 26, 26, 26]` ms -> `[26, 26, 26, 26, 26]` ms
  - Sustained throughput: **`37.27 docs/s`** with **0.0% thermal throttling**

### Live 96-Source Clinton Vault Indexing & Concurrent `LFM3` Coexistence
- **Indexed corpus (`bundled-clinton` inside encrypted `vault.db`):**
  - `blobs: 96`, `live_occurrences: 96`, `fts_rows: 96`, `embeddings: 317` (encrypted `256d` float32 chunks), `indexedCount: 96`, `pendingCount: 0`, `lastError: null`
  - **Encrypted SQLCipher database size:** `1.0 MB` (`vault.db`) + `3.9 MB` WAL
  - **Vector payload size:** `317 * 1,024 B = 324.6 KB` (`3.38 KB` per source email; `3x` smaller than `768d` = `973.8 KB`)
- **Concurrent steady-state memory (`LFM3-1.7B-QAD-Q4_0.gguf` loaded + `EmbeddingGemma 2 GPU` loaded + `96` Clinton indexed):**
  - `TOTAL PSS`: **`2.10–2.68 GB`** (`Native Heap: 985–1,224 MB`, `GL mtrack: 233 MB`, `Graphics: 314 MB`)
  - Fits safely inside a 12–16 GB flagship phone's process budget, but on 6–8 GB devices concurrent residency of both `LFM3` and `EmbeddingGemma 2` requires lifecycle eviction (keep the ~207–333 MB encoder resident, load/evict `LFM3` on demand).

## 5. Limitations & Open Measurement Gaps
- **iOS physical measurements:** Not yet run on iPhone hardware (`Metal` / `CoreML` / `ANE`). `llama.cpp` compiles identically on iOS with `Metal` GPU + `Accelerate` CPU; `LiteRT-LM` iOS `EmbeddingEngine` API maturity must be verified before committing iOS to LiteRT-LM.
- **Qualcomm NPU (`SM8850` Hexagon HTP):** Blocked until Qualcomm QNN runtime libraries (`libLiteRtDispatch_Qualcomm.so`) are licensed/bundled in the APK; GPU (`26 ms`) and Oryon CPU (`13.2 ms`) already exceed Vestrum's interactive latency target (`< 50 ms`).
- **Per-embedding energy (mJ):** Only battery temperature (`+0.0 °C` over 400 embeddings) and `dumpsys battery` current were sampled while USB-attached; unplugged battery drain profiling over 10,000+ document initial indexing remains a follow-up benchmark.
