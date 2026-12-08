# Vestrum evidence desk · Android debug shell

This directory packages the existing React + Rust/WASM web desk (root of this
repository) as an Android debug APK. The web app itself is not forked: the
APK bundles the unmodified production build from `dist/` and serves it
inside the app on the **fixed on-device loopback origin
`http://127.0.0.1:5173`** (`LoopbackServer.java`), which is allowlisted in
`APP_ORIGINS` (`src/splashPolicy.ts`) exactly like the desktop preview origin
`http://127.0.0.1:4173`, so the verified origin, Content-Security-Policy,
service worker, module worker and WASM loading all behave exactly as in the
browser gate.

## Layout

```
android/
  app/src/main/java/org/vestrum/desk/
    MainActivity.java    WebView shell: loopback load, navigation lockdown, file chooser
    LoopbackServer.java  serves assets/www on 127.0.0.1:5173 (loopback only)
    HostBridge.java      window.vestrumAndroid.saveBytes — encrypted-vault export to Downloads
  app/src/main/assets/www/   synced from dist/ by scripts/android-sync.mjs (gitignored)
  app/src/main/res/xml/network_security_config.xml  cleartext allowed for 127.0.0.1 only
  app/src/main/java/org/vestrum/desk/store/  VaultKeyManager.kt + VaultStore.kt (staged,
    not yet called from MainActivity): Android Keystore-wrapped DEK + Kotlin wrapper over
    the Rust C-ABI encrypted store bridge
  app/src/main/cpp/vestrum_store_jni.cpp  JNI shim over core/include/vestrum_store.h,
    linked against the aarch64-linux-android libvestrum_core.a staged by
    scripts/build-android-store.mjs into app/src/main/cpp/prebuilt/ (gitignored)
```

## Encrypted vault store (staged, VADR-002/005/013)

`npm run android:store` cross-compiles `vestrum-core` for `aarch64-linux-android`
(SQLCipher compiled with the Rust-implemented libtomcrypt crypto provider,
`core/src/store/ltc.rs` — see docs/results/native-store-android.md) and stages
`libvestrum_core.a`; CMake links it with `vestrum_store_jni.cpp` into
`libvestrumstore.so` inside the APK. `store/VaultStore.kt` wraps the C ABI
(`vestrum_store_open_raw_key` / `vestrum_store_call` / `vestrum_store_close`)
and `store/VaultKeyManager.kt` keeps a random 32-byte DEK wrapped by an Android
Keystore AES/GCM KEK (StrongBox preferred, TEE fallback), persisting only the
wrapped ciphertext. `MainActivity` and the WebView flow are unchanged; the
vault classes are compiled and packaged but not yet invoked.

## Build

```sh
npm run android:apk     # npm run build && android-sync && gradlew assembleDebug
```

Output: `android/app/build/outputs/apk/debug/app-debug.apk` (debug-signed).
Requires the Android SDK (platforms;android-37, build-tools 37.0.0) and JDK 17.
The Gradle wrapper pins gradle-9.7.0 with AGP 9.3.1 (see `gradle/wrapper`).

## Runtime posture

- The only listening sockets are `127.0.0.1:5173` (the app itself) and
  `127.0.0.1:8000` (the on-device engine) inside the app process. No
  external server, relay or cloud endpoint exists; `shouldOverrideUrlLoading`
  refuses any URL outside that origin, and the network security config permits
  cleartext to loopback only.
- The web app's CSP (`index.html`) allows `connect-src 'self' http://127.0.0.1:8000`;
  the only other permitted destination is the fixed on-device inference
  address documented in [docs/android/MOBILE-INFERENCE-BRIDGE.md](../../docs/android/MOBILE-INFERENCE-BRIDGE.md).
- Import (EML/mbox) and vault-open use the system document picker
  (`WebChromeClient.onShowFileChooser`); vault-save exports through the
  `vestrumAndroid` bridge hook in `src/envelope.ts`, which is inert in
  browsers.
- On-device inference: the app hosts a loopback engine endpoint on
  `127.0.0.1:8000` (`engine/EngineServer.kt`) backed by **one** manifest-verified
  model at a time behind a common `OnDeviceEngine` interface:
  - `LiteRtEngine` — LiteRT-LM `.litertlm` packages
    (`com.google.ai.edge.litertlm:litertlm-android:0.20.1`), buffered replies
    (`supportsStreaming=false`; the endpoint refuses `stream:true` with HTTP
    400 so the UI never fakes streaming);
  - `LlamaCppEngine` — official `.gguf` checkpoints via the native llama.cpp
    bridge `app/src/main/cpp/vestrum_llama_jni.cpp` → `libvestrumllama.so`
    (arm64-v8a, CPU, built by CMake against the llama.cpp tree in
    `LLAMA_CPP_DIR`, default the read-only tooling checkout under
    `~/Projects/vestrum-app/.tooling/llama.cpp`; override with
    `-PllamaCppDir=...` or the `LLAMA_CPP_DIR` env var). True token streaming
    (SSE `stream: true`, one `data:` chunk per generated piece carrying the
    active `model`, final chunk with the truthful `finish_reason` + usage, then
    `[DONE]`) is supported on this path only. The native build is forced to
    Release (`-O3`) with `-march=armv8.2-a+dotprod+fp16+i8mm` so the SIMD
    dotprod/i8mm kernels are compiled in even for `assembleDebug`.
  - Both load only after the staged file's exact name, byte size and SHA-256
    match `engine/PinnedManifest.kt`, and both report their identity as
    `litertlm/<file>@sha256:<hex>` / `llamacpp/<file>@sha256:<hex>` in
    `/v1/models`, in `engineState()` (with the active engine's `maxOutputCap`
    and `thinking` capabilities for the effort control) and in every
    completion reply, which the Rust core verifies (`splashModels` /
    `splashCommit`). Weights are never bundled in the APK; the owner stages
    them in `Download/Vestrum` and grants the folder through the system picker
    (SAF). The staged Fold qualification runbook is
    [docs/results/qat-reader-staged.md](../../docs/results/qat-reader-staged.md).

## Verify on an emulator

Use a fresh temporary AVD (never reset an existing device), e.g.:

```sh
avdmanager create avd -n vestrum-debug-tmp -k "system-images;android-33;google_apis;arm64-v8a" -d pixel_6
~/Library/Android/sdk/emulator/emulator -avd vestrum-debug-tmp -no-window -no-audio -gpu swiftshader_indirect &
adb install -r android/app/build/outputs/apk/debug/app-debug.apk
adb shell am start -n org.vestrum.desk/.MainActivity
```

Drive the UI with `uiautomator dump` / `input tap`, capture
`adb exec-out screencap -p`, and check `adb logcat` for `vestrum-*` tags.
Disable radios (`adb shell svc wifi off && adb shell svc data off`) to prove
offline operation — the app only ever talks to its own loopback server.
The recorded run lives in `artifacts/android/build-packet.md`.
