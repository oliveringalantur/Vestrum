# On-device EmbeddingGemma 2 runtime + encrypted background indexer (ING-598 / VADR-018) — 2026-12-08

Branch `review/embeddinggemma2-runtime`. Implements the on-device
**EmbeddingGemma 2** embedding runtime and the encrypted background indexing
worker on Android using the **already-depended**
`com.google.ai.edge.litertlm:litertlm-android:0.20.1` `EmbeddingEngine` API —
zero new Gradle dependencies, zero runtime network downloads, zero `adb`
calls. On the Rust side it adds deterministic occurrence chunking and
missing-job enqueue to the encrypted `NativeStore`, exposed over the existing
C-ABI/JSON bridge so the Kotlin worker never touches raw store pointers.

Scope discipline: `HostBridge.java`, `MainActivity.java`, `src/*`,
`tests/e2e/*` and `VaultRuntime.kt` are untouched (a sibling worker owns the
Android persistent-mail wiring); `VaultStore.kt` is also untouched — the
indexer calls `store.call(handle, op, params)` directly. No physical-device
work (the phone is disconnected); everything below is verified by compile,
unit tests and static API checks against the pinned artifact.

## Deliverables

| Piece | Where |
|---|---|
| Deterministic chunking + missing-job enqueue + unit tests | `core/src/store/vectors.rs` (`chunk_occurrence_text`, `enqueue_missing_embeddings`, `chunk_body`/`chunk_break`, `OccurrenceChunk(s)`) |
| Bridge ops `chunk_occurrence_text`, `enqueue_missing_embeddings` (+ tests) | `core/src/store/bridge.rs` |
| Pinned manifest (digests, encoder ids, official prompts) | `android/app/src/main/java/org/vestrum/desk/store/EmbeddingManifest.kt` |
| LiteRT-LM `EmbeddingEngine` wrapper (verify + backend fallback + embed) | `android/.../store/EmbeddingRunner.kt` |
| Background indexing worker (daemon drain loop + telemetry) | `android/.../store/EmbeddingIndexer.kt` |

## Verified `litertlm-android:0.20.1` API (javap on the cached `-api.jar`)

Checked against
`~/.gradle/caches/9.7.0/transforms/.../litertlm-android-0.20.1-api.jar`
before use (2026-12-08):

- `EmbeddingEngine(config: EmbeddingEngineConfig) : AutoCloseable` with
  `initialize()`, `isInitialized(): Boolean`,
  `computeEmbedding(inputs: List<InputData>, options: EmbeddingOptions): EmbeddingResponse`,
  `computeEmbeddingBatch(inputs: List<List<InputData>>, options: EmbeddingOptions): List<EmbeddingResponse>`,
  `close()`.
- `EmbeddingEngineConfig(modelPath: String, backend: Backend, visionBackend: Backend? = null, audioBackend: Backend? = null, cacheDir: String? = null, ...)`.
- `EmbeddingOptions(normalize: Boolean? = true, insertSpecialTokens: Boolean? = true, outputSize: Int? = null, visionTokensPerImage: Int? = null)`.
- `EmbeddingResponse.embedding: FloatArray`; `InputData.Text(text: String)`.
- `Backend.NPU(nativeLibraryDir: String)` (also a no-arg default),
  `Backend.GPU()`, `Backend.CPU(threadCount: Int? = null, numOfThreads: Int? = null)`;
  `backend.name` reports the loaded backend.

`EmbeddingRunner` uses exactly these signatures (named-argument construction
like the existing `LiteRtEngine`): NPU only for a manifest entry with an NPU
target and a non-null `nativeLibraryDir`, then `Backend.GPU()`, then
`Backend.CPU(threadCount = 4)`.

## Pinned provenance (HuggingFace API, `google/embeddinggemma-2`, Apache-2.0, ungated; verified 2026-12-08)

| File | Bytes | SHA-256 |
|---|---|---|
| `embeddinggemma-2-text-270m.litertlm` | 164626432 | `2d079ee2f6f066b1f368e8d7c819f55214eaef1d0513b312321901f30ab286fb` |
| `embeddinggemma-2-text-270m_Qualcomm_SM8850.litertlm` | 202293248 | `72992b649c812ae9e30ffa9ad88fc662e649f7b643500d28051fbd457ad0d22a` |
| `embeddinggemma-2-text-vision-440m.litertlm` | 387710976 | `92dcbea108899e5d6e30d919b0744f90d9967e80c67a4ab5503ac16d54f62eb0` |
| `embeddinggemma-2-text-vision-440m_Qualcomm_SM8850.litertlm` | 462536704 | `661369235aa9fc23cf04a213d4e445c4634073832279f5a261ed22650a8ebc5b` |

`EmbeddingManifest` pins file name + byte size + digest + display name +
modality (`TEXT` / `TEXT_VISION`) + NPU target (`SM8850` vs generic).
`EmbeddingRunner.verifyAndLoad` checks exact byte size and a streaming SHA-256
**before** constructing the engine — any mismatch fails closed, nothing loads.

Official asymmetric retrieval prompts (`config_sentence_transformers.json`),
mirrored verbatim in `EmbeddingManifest`:

- Query: `"task: search result | query: " + query`
- Document: `"title: " + (subject.ifBlank { "none" }) + " | text: " + chunkText`

Canonical encoder id: `encoderId(entry, dim)` = e.g.
`embeddinggemma-2-text-270m@256d` (default Matryoshka dim **256**, max
**768**, L2-normalized via `normalize = true`).

## Rust chunking + encrypted vector boundary (VADR-018)

`core/src/store/vectors.rs`:

- `chunk_occurrence_text(occurrence_id)` — **fails closed** with
  `InvalidInput` on an unknown, `deleted = 1` or `reviewed = 0` occurrence
  (unreviewed mail is never chunked/embedded). Otherwise splits
  `blobs.body` (the normalized projection) deterministically into
  UTF-8-char-boundary-safe windows: ~`CHUNK_TARGET_BYTES = 900` target,
  ~`CHUNK_OVERLAP_BYTES = 150` overlap (next start re-aligned to a char
  boundary; a chunk shorter than the overlap cuts cleanly instead of
  re-overlapping), breaking on the latest paragraph/sentence/whitespace
  boundary inside the window (at least 64 bytes in, otherwise a hard cut),
  max `MAX_OCCURRENCE_CHUNKS = 64` chunks; the last allowed chunk covers the
  tail exactly when it fits `WINDOW_CAP`. Every chunk carries exact byte
  offsets `span_start..span_end` into `blobs.body` with
  `body[span_start..span_end] == chunk.text`, so `resolve_locator` verifies the
  span verbatim and `put_embedding` accepts every span (non-empty,
  boundary-aligned, ≤ 1024). Pure function of the body — identical input,
  identical chunks.
- `enqueue_missing_embeddings(account_id, encoder_id)` — one transaction that
  enqueues `pending` jobs for every reviewed, non-deleted occurrence in the
  account lacking an up-to-date embedding for that encoder (`body_sha256`
  match, same eligibility as `pending_embedding_jobs`), returning the number
  of job rows transitioned into `pending` (idempotent: already-pending jobs
  are not re-counted; `done`/`failed` jobs whose embedding went missing —
  e.g. after a body change purged the stale vectors — are re-armed).
- Bridge ops `chunk_occurrence_text` (`{occurrence_id}`) and
  `enqueue_missing_embeddings` (`{account_id, encoder_id}`), both
  `#[serde(deny_unknown_fields)]` like every other op.

Vectors still only enter the store through `put_embedding`, which validates
and L2-normalizes them and stores little-endian f32 inside the SQLCipher
database — encrypted at rest with the same AES-256 key as the mail — and
`search_hybrid`/`search_vectors` stay scoped to reviewed, non-deleted,
current-projection rows.

## Android runtime (fail-safe by construction)

- `EmbeddingRunner` — thread-safe (`synchronized`) wrapper; `verifyAndLoad`
  records `backendName`, `encoderId`, `outputDim`, `loadMs`;
  `embedQuery`/`embedDocument`/`embedDocumentsBatch` wrap text in the official
  prompts, call `computeEmbedding`/`computeEmbeddingBatch` with
  `EmbeddingOptions(normalize = true, insertSpecialTokens = true, outputSize = dim)`,
  and defensively validate + re-normalize (rejecting NaN/Inf/zero vectors and
  norms deviating from 1.0 by > 1e-3 after re-normalization). Returns null /
  false when no pinned model is staged; never throws; never touches the
  network.
- `EmbeddingIndexer` — single `MIN_PRIORITY` daemon thread draining
  `pending_embedding_jobs` for the active encoder in bounded passes
  (`BATCH_OCCURRENCES = 8`): `enqueue_missing_embeddings` →
  `pending_embedding_jobs` → `chunk_occurrence_text` →
  `embedDocumentsBatch` → `put_embedding` per chunk (all-or-nothing per
  occurrence, in-memory retry cap 3, cooperative cancellation on `close()`).
  Telemetry via `statusJson()`:
  `{available, encoderId, backend, indexedCount, pendingCount, lastError}`.
  Uses `store.call(handle, ...)` directly; typed wrappers
  `EmbeddingIndexer.chunkOccurrenceText` / `enqueueMissingEmbeddings` live in
  the indexer's companion so `VaultStore.kt` stays untouched.

## Verification outputs (exact commands, all exit code 0, run 2026-12-08 on this branch)

```sh
cargo fmt --manifest-path core/Cargo.toml --check
#   -> clean (no diff), exit 0
cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings
#   -> "Finished `dev` profile ...", zero warnings, exit 0
cargo test --manifest-path core/Cargo.toml
#   -> every suite "test result: ok"; 188 passed, 0 failed across all targets
ANDROID_HOME="$HOME/Library/Android/sdk" npm run android:apk
#   -> npm run build OK; scripts/build-android-store.mjs: cargo build --locked
#      -p vestrum-core --lib --target aarch64-linux-android --release OK,
#      staticlib staged, link smoke test ok; gradle "BUILD SUCCESSFUL", exit 0
npm run test:gate
#   -> tests 71, pass 71, fail 0, exit 0
```

APK contents verified (`android/app/build/outputs/apk/debug/app-debug.apk`):
`lib/arm64-v8a/libvestrumllama.so` (9,179,320 B) and
`lib/arm64-v8a/libvestrumstore.so` (5,889,496 B, contains the mangled
`NativeStore::enqueue_missing_embeddings` symbol and the
`chunk_occurrence_text` / `enqueue_missing_embeddings` op literals) plus the
LiteRT-LM JNI libs; `classes*.dex` contains
`org/vestrum/desk/store/EmbeddingManifest`, `EmbeddingRunner`,
`EmbeddingIndexer`.

New unit tests (all synthetic mail): `store::vectors::tests::*`
(UTF-8 safety with Dutch/accented text + emoji, exact
`body[span_start..span_end] == chunk.text`, deterministic overlap, hard-cut of
one huge word, 64-chunk cap, short/empty bodies, fail-closed
unreviewed/deleted/unknown eligibility, verbatim `resolve_locator` per chunk,
`put_embedding` compatibility of every chunk, enqueue scoping/idempotency/
re-enqueue after body change and per-encoder) and `store::bridge::tests::*`
(op round trips, `deny_unknown_fields`, fail-closed error kinds, full
enqueue → pending → chunk → put_embedding → drained-queue flow over the
handle API).

The `android:apk` gate compiles all three new Kotlin files against
`litertlm-android:0.20.1` and packages the APK containing both
`libvestrumllama.so` and `libvestrumstore.so` (the latter now including the
two new bridge ops, cross-compiled by `scripts/build-android-store.mjs`:
`cargo build --locked -p vestrum-core --lib --target aarch64-linux-android
--release` → staticlib staged, link smoke test ok).

Runtime numbers on a physical device (NPU load ms, encode throughput, energy)
are deliberately **not** claimed here: the handset is disconnected, and per
VADR-017 a model being available for Android does not establish a successful
inference run on it.

## Empirical Mac Benchmark (`litert-lm 0.20.1` + Rust `NativeStore::search_hybrid`)

Measured 2026-12-08 on Apple M1 Max (Metal WebGPU) running the exact SHA-256-verified
`embeddinggemma-2-text-270m.litertlm` (`164,626,432 B`, `output_size = 256`,
unit L2 norm `0.99999994` confirmed natively by `litert-lm 0.20.1`) against
the compiled Rust `vestrum-store` CLI (SQLCipher 4.6.1 AES-256 + FTS5 + hard-token
enforcement + encrypted `occurrence_embeddings` + RRF) over the full synthetic
reviewed corpora (excluding unreviewed traps `b5`, `c12`):

- **Per-item latency (Apple M1 Max GPU):** `30.3–31.9 ms` median per doc, `29.1–33.1 ms` median per query; end-to-end query + CLI SQLCipher `search-hybrid` median `141–144 ms`.
- **`v2-retrieval-dev` (11 answerable cases + unreviewed trap `b5`):**
  - **Hit@1: `9/11`**, **Hit@3: `11/11` (100%)**, **AllOracle@3: `11/11` (100%)**, **Unreviewed leaks: `0`**.
  - Pure zero-overlap paraphrase (`v2-sem-02-pure-zero-overlap`) and same-account wrong-service trap (`v2-mix-04-wrong-service-trap`) both resolved; 256d Matryoshka matched/beat full 768d at 3x lower encrypted vector footprint (1,024 B vs 3,072 B per chunk).
- **`v3-conversational-dev` (13 answerable cases + unreviewed trap `c12`):**
  - **Hit@1: `12/13` (92.3%)**, **Hit@3: `13/13` (100%)**, **AllOracle@3: `12/13`** (only broad overview `v3-ov-01-vault-overview` spans >3 topical clusters, which the broad overview synthesizer handles), **Unreviewed leaks: `0`**.
- **Physical Fold staging ready:** `embeddinggemma-2-text-270m_Qualcomm_SM8850.litertlm` (`202,293,248 B`) and `embeddinggemma-2-text-270m.litertlm` (`164,626,432 B`) are SHA-256 verified on the Mac host for immediate Fold NPU/GPU qualification once the handset reconnects.
