# QAT reader — staged Fold qualification (verified on workforce/qat-reader 6b54106, ported onto workforce/public-release)

Status: **staged, Mac-side verified, awaiting the Fold.** The owner unplugged
the handset, so nothing here ran `adb`, touched the preview port, or pushed.
The qualification itself is one command once the Fold is reconnected (below).
The on-device app origin is `http://127.0.0.1:5173` (`LoopbackServer.java`),
allowlisted in `APP_ORIGINS` / `EngineServer.APP_ORIGINS`.

## What is staged

Dual-engine on-device reader in the Android debug shell
(`applicationId org.vestrum.desk`), behind one `OnDeviceEngine` interface:

| Engine | Format | Runtime | Streaming |
|---|---|---|---|
| `LiteRtEngine` | `.litertlm` | LiteRT-LM Android 0.20.1 (`com.google.ai.edge.litertlm:litertlm-android:0.20.1`) | buffered only — `supportsStreaming=false`, and the endpoint refuses `stream:true` with HTTP 400 so the UI never fakes it |
| `LlamaCppEngine` | `.gguf` | native llama.cpp via `src/main/cpp/vestrum_llama_jni.cpp` → `libvestrumllama.so` (arm64-v8a, CPU) | true token streaming (SSE `stream:true`, one `data:` chunk per piece, final chunk with truthful `finish_reason` + usage, then `[DONE]`) |

Both load only after the staged file's exact name, byte size and SHA-256
match `engine/PinnedManifest.kt`, and both report
`<format>/<file>@sha256:<hex>` in `/v1/models` and in every reply, which the
Rust core verifies (`splashModels` / `splashCommit`). Weights are never
bundled in the APK; the owner stages them in `Download/Vestrum` and grants
the folder via SAF. `EngineServer.kt` binds `127.0.0.1:8000` only, reads
exactly `Content-Length` bytes (411 missing/invalid, 413 > 64 KiB, 400 on a
truncated body), refuses foreign Host/Origin, and runs one completion at a
time (180 s socket timeout). The JNI bridge keeps llama.cpp's default load
mode (`LLAMA_LOAD_MODE_AUTO` → read-only `mmap`, intentional: the GGUF is
~1 GiB and `NONE` would require a full in-RAM copy), bounds the context to
4096 tokens with a 256-token output cap, samples deterministically
(temperature 0 + request seed), reports truthful `finish_reason`
(`stop` on EOS/EOT, `length` on the cap), and stops cleanly when the caller
cancels mid-stream (sink exception → `cancelled by caller`, never a partial
reply masquerading as `length`).

## Pinned GGUF provenance (QAD-Q4_0 qualification engine)

- Upstream: Hugging Face repo `LiquidAI/LFM3-1.7B-GGUF`, file resolved at
  `https://huggingface.co/LiquidAI/LFM3-1.7B-GGUF/resolve/main/LFM3-1.7B-QAD-Q4_0.gguf`
  (filename, byte size and LFS SHA-256 confirmed against the HF paths-info
  API on 2026-12-08).
- Filename: `LFM3-1.7B-QAD-Q4_0.gguf`
- Byte size: **1,049,615,680**
- SHA-256: **43a7d09a0e9cba91b63eb7052488b9564569bddfd65754d2e426465e572a7452**
  (re-verified locally on this Mac over `artifacts/models/LFM3-1.7B-QAD-Q4_0.gguf`
  on 2026-12-08; matches `PinnedManifest.kt`)
- License: **LFM Open License v1.0 (`lfm1.0`)**, as published with the
  LiquidAI LFM3 model family.
- Also pinned: `LFM3-1.7B_int8_ekv4096.litertlm` (1,801,617,408 bytes,
  sha256 `dfbf080c8ffeb3caf48d7da7e8ceeb4f0fb1caf254975bfcf8e69afddc11d8d2`) and
  `LFM3-1.7B_mixed_int4_ekv4096.litertlm` (1,441,693,696 bytes,
  sha256 `662dd1c3d844081ccfaaac8ee26daf477788f08aedbc7588d52465296064de64`).

## Verified Release + SIMD native build (this Mac, offline, 2026-12-08)

- `ANDROID_HOME=$HOME/Library/Android/sdk npm run android:apk` →
  **BUILD SUCCESSFUL, exit 0, zero errors**; APK at
  `android/app/build/outputs/apk/debug/app-debug.apk` containing
  `lib/arm64-v8a/libvestrumllama.so` (9,174,352 bytes).
- `compile_commands.json` (`.cxx/Release/.../arm64-v8a`): **136/136 TUs at
  `-O3`, none at -O0/-O1**; the ggml-cpu ARM kernel TUs carry
  **`-march=armv8.2-a+dotprod+fp16+i8mm`**; `-DGGML_USE_LLAMAFILE` present
  (`GGML_LLAMAFILE=ON`); `GGML_NATIVE=OFF`, `GGML_BACKEND_DL=OFF`, static
  CPU-only build. `CMakeLists.txt` forces `CMAKE_BUILD_TYPE=Release` in the
  cache and `-O3` on the JNI TU, so `assembleDebug` cannot degrade the
  engine to -O0.
- Disassembly of the `.so` **inside the APK** (NDK llvm-objdump):
  **989 `sdot` + 260 `smmla`** instructions (0 `udot`) — the dotprod/i8mm
  Q4_0 matmul kernels are compiled in.
- `cargo test`: all suites pass (0 failed). `npm run test:gate`: **33 pass,
  0 fail** (includes the new `fold-qat-qualify` tests).

## One-command procedure when the Fold is reconnected

Prerequisites on the Mac: this branch checked out, `npm ci` done, and

```sh
ANDROID_HOME=$HOME/Library/Android/sdk npm run android:apk   # fresh APK, Release+SIMD
```

On the Fold: both pinned files staged in `Download/Vestrum`, and the folder
granted once in the app (model picker → "Choose model folder"). Then, from
the repo root on the Mac with the Fold attached over USB:

```sh
node scripts/fold-qat-qualify.mjs
```

The script: checks `adb devices` cleanly (exactly one authorized USB handset,
no serial hardcoded), updates `org.vestrum.desk` **in place** with
`adb -d install -r` only (never uninstalls), switches the handset offline
(airplane mode on, Wi-Fi off), loads INT8 LiteRT-LM and QAD-Q4_0 GGUF in
turn, verifies each reported identity against the pins above, and runs the
same synthetic suite through the real product path on both engines —
grounded fresh nonce (answer must contain the runtime-generated nonce),
citation-open (`Desk::resolve` on every citation must return the original
with the exact highlighted span), abstention (no invented answer), and
conflict (competing reviewed values must yield `ambiguous` with ≥2
citations) — plus `dumpsys meminfo org.vestrum.desk` around each engine.
All fixtures are generated synthetically at runtime; the script never reads
the bundled demo vault. In a `finally` block it **always restores airplane
mode off and Wi-Fi on**. Offline self-test (no device needed):
`node scripts/fold-qat-qualify.mjs --self-test`.

## Machine-local artifacts (never committed)

`android/app/.cxx/`, `android/local.properties`, `*.apk`, `*.gguf`,
`*.litertlm` are git-ignored on this lineage (no APK is tracked here at all).
No weights, build dirs or logs are staged.
