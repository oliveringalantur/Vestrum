# Physical Fold qualification — LFM3-1.7B LiteRT INT8 vs GGUF QAD-Q4_0 (2026-12-08)

Device: Samsung Galaxy Fold (`SM-F976B`, Android SDK 37 target). Executed strictly offline (airplane mode ON, Wi-Fi OFF; radios restored automatically afterward) through the installed owner app (`org.vestrum.desk`, updated in-place via `adb -d install -r`, Release+SIMD build with `136/136` TUs at `-O3`, `-march=armv8.2-a+dotprod+fp16+i8mm`, `GGML_LLAMAFILE=ON`, `989 sdot` + `260 smmla` instructions). All test fixtures were synthetic and generated at runtime with a fresh random nonce; no public archive or private data was used.

## Artifacts compared

| Engine | Filename | Size (bytes) | SHA-256 | License | Runtime / backend | Transport |
|---|---|---:|---|---|---|---|
| `litertlm-int8` | `LFM3-1.7B_int8_ekv4096.litertlm` | 1,801,617,408 | `dfbf080c8ffeb3caf48d7da7e8ceeb4f0fb1caf254975bfcf8e69afddc11d8d2` | LFM Open License v1.0 | LiteRT-LM 0.20.1 (`GPU`) | Buffered (`stream:true` truthfully refused with HTTP 400) |
| `gguf-qad-q4_0` | `LFM3-1.7B-QAD-Q4_0.gguf` | 1,049,615,680 | `43a7d09a0e9cba91b63eb7052488b9564569bddfd65754d2e426465e572a7452` | LFM Open License v1.0 | Native `llama.cpp` JNI (`armv8.2-a+dotprod+fp16+i8mm`, 4 CPU threads, `n_ctx=4096`, `mmap`) | **True native SSE token streaming** (validated fail-closed by Rust `splashCommit`) |

## Paired offline results (`node scripts/fold-qat-qualify.mjs`)

| Metric / Check | `litertlm-int8` (GPU) | `gguf-qad-q4_0` (Release+SIMD CPU) |
|---|---:|---:|
| `/v1/models` provenance check | **PASS** | **PASS** |
| Model load time | `4,925 ms` | **`1,183 ms`** (4.2× faster) |
| Peak process PSS (`dumpsys meminfo`) | `3,493,226 KiB` (~3.49 GB) | **`2,402,766 KiB`** (~2.40 GB; ~1.09 GB less) |
| Grounded fresh nonce (`ZQC709AF28`) | **FAIL** (`rejected`, `4,079 ms`) | **PASS** — exact `"ZQC709AF28"`, 1 citation, `3,686 ms`, `finish_reason: "stop"` (`prompt=290`, `completion=50`) |
| Citation opens original (`Desk::resolve`) | **FAIL** | **PASS** (exact highlighted span verified) |
| Conflict / ambiguity (2 competing notices) | **FAIL** (not strict JSON, `1,853 ms`) | **PASS** — `ambiguous`, 2 citations, `3,653 ms` (`prompt=301`, `completion=61`) |
| Safe abstention (unanswerable question) | **FAIL** (not strict JSON, `1,837 ms`) | **FAIL** (`rejected`, `3,732 ms`, `prompt=291`, `completion=66`: *"The engine reply cited an excerpt that does not exist"* — Rust failed closed; zero fabricated answer) |

## Key engineering observations

1. **Release+SIMD impact:** Moving `ggml`/`llama` from `assembleDebug`'s default `-O0` / baseline `armv8-a` (~9 minutes per completion) to `-O3` + `armv8.2-a+dotprod+fp16+i8mm` + `GGML_LLAMAFILE=ON` cut end-to-end completion time to **~3.7 s** (~17–20 tok/s including ~300-token prefill on 4 CPU threads).
2. **`QAD-Q4_0` outperforms `LiteRT INT8` on this handset:** Loads 4.2× faster, uses ~1.09 GB less PSS memory, streams real SSE tokens natively, and passes grounded-nonce extraction, `Desk::resolve` citation opening, and 2-source conflict detection where `LiteRT INT8` failed strict JSON formatting on every task.
3. **Observed failure mode (honest record):** On the unanswerable abstention case, `QAD-Q4_0` ran with `grammar=off` and cited an out-of-range excerpt index; Rust `splashCommit` rejected the reply fail-closed (no hallucination surfaced). Enabling/fixing the JSON grammar schema (explicitly constraining `citations: []` on `abstain` or refining the system prompt for 1.7B models) is the next targeted improvement for ING-597.
