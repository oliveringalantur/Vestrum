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
```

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
- On-device inference: the initial build ships **no** local model runtime, and
  the app reports the engine truthfully as `unavailable` (nothing listens on
  `127.0.0.1:8000`). See the bridge contract for how the model worker's runtime
  plugs in later without app changes.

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
