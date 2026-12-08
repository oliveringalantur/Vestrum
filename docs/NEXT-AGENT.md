# Resume Vestrum development

## Current baseline

The product is an on-device evidence workspace. Android bundles React and Rust/WASM with a native model host. Chat opens first; Vault contains 96 Kaggle public archive transcriptions with source identifiers. Data is session-local unless explicitly exported. The earlier train demo appears in historical gold tests. Opening a landing page or loading weights is not evidence that a phone produced a valid model response.

Start with Node 24, Rust via rustup, JDK 17, Android SDK platform 37 and build tools. From a clean checkout:

```sh
npm ci
npm run build
npm run preview
```

Open http://127.0.0.1:4173. For Android set ANDROID_HOME to the installed SDK, then:

```sh
npm run android:apk
adb devices -l
adb -d install -r android/app/build/outputs/apk/debug/app-debug.apk
adb -d shell am start -W -n org.vestrum.desk/.MainActivity
```

The owner app uses the personal-profile package org.vestrum.desk. Never uninstall it to recover from a signature mismatch. Use a distinct test package for benchmark agents. Acquire verified model files separately; the APK and the source repository exclude weights. The Kotlin model manifest records exact LiteRT identities. The QAT/QAD checkpoint requires its own compatible adapter and on-device qualification.

## Release status (2026-12-07)

The public release lives on this clean lineage and is published to `github:main` (`https://github.com/oliveringalantur/Vestrum`). Initial delivery `c4394da` is verified at the remote head. Do not merge private local history into this branch; land reviewed slices as new commits on this lineage only. Owner direction: the chat UI ships on the web/desk independently of model qualification; the QAT/QAD reader work is paused by the owner and must not be resumed or scheduled until the owner asks; no physical-phone actions (adb, installs) until the owner reconnects the device. Exactly one owner-facing Android package ever: `org.vestrum.desk`, updated in place with the same signing identity; benchmark variants stay emulator-only or non-launchable. [docs/CHAT-INTERACTION.md](CHAT-INTERACTION.md) is the binding product direction for the chat surface and its review gates.

### Status note (2026-12-08)

Integrated on this branch (`workforce/public-release`): the ING-596 chat landing (`4be25c0` + `f8d201f`, incl. effort levels, fail-closed SSE verification and device-only dictation), the SDK-37 edge-to-edge IME resize fix and top-left chatbot menu switcher (`14ce030`), and the Rust retrieval + `mm-index` v2 core ported from `review/mm-retrieval-public` (`df35f8b` + `4639aea`: reference-scoped Ask retrieval — `cargo run -q --release -p vestrum-core --bin reference_study` reports 24/30 all-needed@6, 0 unreviewed, 0 wrong-scope — bounded query-only empty-search expansion, and the ING-598 Rust-owned multimodal evidence index with occurrence-level revocation authority and external EmbeddingGemma 2 vector/job admission).

Also unified here from the verified commits `6b54106` (workforce/qat-reader) and `d5b4e6e` (review/model-qual-v2), as clean file-level ports — no private history merged:

- **Dual-engine on-device reader (Android, `applicationId org.vestrum.desk`, targetSdk 37):** one `OnDeviceEngine` interface with `LiteRtEngine` (manifest-verified `.litertlm`, buffered; the endpoint refuses `stream:true` with HTTP 400) and `LlamaCppEngine` (official `.gguf` via the native llama.cpp JNI bridge `android/app/src/main/cpp/vestrum_llama_jni.cpp` → `libvestrumllama.so`, true SSE token streaming, truthful `finish_reason` stop/length). The native build is forced Release (`-O3`) with `-march=armv8.2-a+dotprod+fp16+i8mm` (`GGML_LLAMAFILE=ON`), so `assembleDebug` still ships the SIMD kernels. `EngineServer` binds `127.0.0.1:8000` only, frames bodies by exact Content-Length (411/413/400), and every SSE `data:` chunk carries the active pinned `model` plus a final chunk with the truthful `finish_reason` — `src/splashStream.ts` records only those server-reported values and Rust `splashCommit` fails closed on any mismatch. `EngineHost.engineStateJson()` still reports `maxOutputCap`/`thinking` from the *active* engine, so `src/effort.ts` truthfully disables Think where the engine caps replies at 256 tokens with thinking off. Weights are never bundled; staging is SHA-256-pinned (`PinnedManifest.kt`) via `Download/Vestrum` + SAF.
- **Fold qualification staged for reconnect (no adb run while the phone is unplugged):** after `ANDROID_HOME=$HOME/Library/Android/sdk npm run android:apk`, one command on the Mac with the Fold attached qualifies both engines offline (airplane on/Wi-Fi off, always restored in `finally`, in-place `adb -d install -r` only, synthetic fixtures only): `node scripts/fold-qat-qualify.mjs` (offline self-test: `node scripts/fold-qat-qualify.mjs --self-test`). Runbook: [docs/results/qat-reader-staged.md](results/qat-reader-staged.md). ING-597 stays paused by the owner until the Fold is reconnected.
- **`model-qual` v2** (`evaluation/model-qual/`, additive `v2-retrieval-dev` split: 14 synthetic cases + `.eml` corpus, 48 hashed manifest inputs, sealed sets untouched; `verify.mjs` 48/48, 72/72 node tests). Live Mac Qwen4 baseline on the v2 split: **9/14 retrieved, 10/14 oracle, vs 2/14 lexical baseline-retrieved** — the three post-training eval gaps (zero-overlap paraphrase, same-account wrong-service, bare identifiers) are now covered.

## Work in priority order

| Linear | Outcome and acceptance | Status |
|---|---|---|
| [ING-596](https://linear.app/ingalantur/issue/ING-596) | Empty landing shows “Vestrum (Latin)” and “of you” / “belonging to you”. Top-left drawer opens thread history and workspace tabs; bottom-right returns to chat. Top-right tier selector distinguishes availability. Bottom composer supports attachments, local dictation and instant/default/think settings above the real keyboard. During prefill display “Vestrum est …” and “It is for you to …” / “It is up to you to …”. Verify visible incremental output, interruption, citations and source changes. | Landed on `workforce/public-release` (`4be25c0` + `f8d201f`); contract binding via [CHAT-INTERACTION.md](CHAT-INTERACTION.md) |
| [ING-597](https://linear.app/ingalantur/issue/ING-597) | Qualify the official quantization-aware LFM3 Text checkpoint against the INT8 LiteRT baseline. Confirm exact artifact name, digest, license and compatible runtime. Use bounded context, exercise real grounded nonce and abstention through the installed app, and record peak memory and latency. A text animation is different from native token streaming; record which actually ran. | Paused by owner; emulator-only or non-launchable instrumentation may continue, no device work |
| [ING-598](https://linear.app/ingalantur/issue/ING-598) | Prefer the modular EmbeddingGemma 2 family; start with text/vision, support audio/video locators. Fuse lexical, semantic and structural results within eligible scope. Validate incremental updates, revocation, exact original regions and cross-profile vector compatibility before promoting a new index. Measure physical-device energy separately from wall time. | `mm-index` v2 (occurrence authority, external EmbeddingGemma 2 admission) integrated on `workforce/public-release` from `review/mm-retrieval-public` (`83f3adb` + `86372ea`) |

Tier 1 is the only enabled product inference boundary. Home, EU cloud and Other/BYOK can express preferences, but no remote transport is authorized in this development phase. Never substitute remote inference on a local failure. Cloud engineering agents work on synthetic fixtures only. The canonical architecture allows revisions and independent model swaps while Rust owns approval, original coordinates, identity and claim authority. Nearest neighbors must never grant identity or factual status.

## Verification and delegation

Run `cargo test`, `npm run eval`, `npm run eval:passages`, `npm run test:gate`, and `npm run build`. Install Chromium with `npx playwright install chromium` and run `npm run e2e`. Some historical browser gold cases target the old landing/sample. Keep them on explicit fixture routes and protect approved baselines. Do not waive a regression by regenerating screenshots. Mac live tests require the local Splash model described in [SPLASH.md](SPLASH.md); Android acceptance requires the phone engine. Runtime and UI changes should enter the default branch only after independent replay.

Use [the workforce supervisor](../orchestration/README.md) for detached, resumable Vibe work. Start fresh sessions with Mistral Large 4 High, 180 turns and 3600 seconds. Keep working copies separate. A fresh clone should use GitHub refs and Linear issues; no founder vault, private mail, credentials, previous local logs or model report is needed for routine work. Consult [retrieval architecture](RETRIEVAL-ARCHITECTURE.md) and [model qualification](MODEL-PROGRAM.md) for experimental controls. The historical research numbers are tied to the revisions evaluated.
