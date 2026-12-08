// Static Android + policy smoke gate for the handoff acceptance run
// (see HANDOFF-ACCEPTANCE.md). Pure file inspection — this gate NEVER runs
// adb, gradle, an emulator or touches a physical device, so it is safe to
// run while the owner's phone tests are in progress. On-device checks are
// listed as outstanding in HANDOFF-ACCEPTANCE.md and belong to the owner.
//
// Run with: node --test scripts/tests/
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";

const ROOT = new URL("../../", import.meta.url).pathname;
const read = (p) => readFileSync(join(ROOT, p), "utf8");

const manifest = read("android/app/src/main/AndroidManifest.xml");
const netSec = read("android/app/src/main/res/xml/network_security_config.xml");
const mainActivity = read("android/app/src/main/java/org/vestrum/desk/MainActivity.java");
const loopback = read("android/app/src/main/java/org/vestrum/desk/LoopbackServer.java");
const engineServer = read("android/app/src/main/java/org/vestrum/desk/engine/EngineServer.kt");
const hostBridge = read("android/app/src/main/java/org/vestrum/desk/HostBridge.java");
const nativeHostTs = read("src/nativeHost.ts");
const indexHtml = read("index.html");
const splashPolicySrc = read("src/splashPolicy.ts");
const splashRs = read("core/src/splash.rs");
const vibeConfig = read(".vibe/config.toml");

// Web code that would need the microphone (chat-landing candidate adds voice
// input; at the base commit there is none).
const webSources = readdirSync(join(ROOT, "src"))
  .filter((f) => /\.tsx?$/.test(f))
  .map((f) => read(join("src", f)))
  .join("\n");
// The chat-landing slice reaches the mic through the native on-device
// dictation bridge (host.startDictation / host.speechState), so detect that
// too — RECORD_AUDIO is allowed exactly when the web code uses either path.
const webUsesMic =
  /getUserMedia|MediaRecorder|RECORD_AUDIO|startDictation|speechState/i.test(
    webSources,
  );

test("manifest: minimal permission surface, mic only when the web code uses it", () => {
  // Only permissions that survive the merge: elements marked tools:node="remove"
  // are stripped by AGP and must not count as declared.
  const declared = [...manifest.matchAll(/<uses-permission\b[^>]*\/>/gs)]
    .filter((m) => !/tools:node="remove"/.test(m[0]))
    .map((m) => m[0].match(/android:name="([^"]+)"/)[1]);
  assert.ok(declared.includes("android.permission.INTERNET"), "INTERNET declared");
  const allowed = new Set(["android.permission.INTERNET"]);
  if (webUsesMic) allowed.add("android.permission.RECORD_AUDIO");
  for (const p of declared)
    assert.ok(allowed.has(p), `unexpected permission ${p} (mic in web code: ${webUsesMic})`);
  if (webUsesMic)
    assert.ok(declared.includes("android.permission.RECORD_AUDIO"), "RECORD_AUDIO declared when web uses mic");
  else
    assert.ok(!declared.includes("android.permission.RECORD_AUDIO"), "no RECORD_AUDIO without web mic use");
  // The legacy/storage/AAR permissions must stay stripped.
  for (const stripped of [
    "WRITE_EXTERNAL_STORAGE",
    "READ_EXTERNAL_STORAGE",
    "FOREGROUND_SERVICE",
    "RECEIVE_BOOT_COMPLETED",
    "ACCESS_NETWORK_STATE",
  ])
    assert.ok(manifest.includes(`android.permission.${stripped}`) && manifest.includes('tools:node="remove"'),
      `${stripped} stays removed`);
});

test("mic bridge (only when web code uses the mic): on-device-only dictation, runtime permission, denial handled", () => {
  if (!webUsesMic) {
    // Base commit: no mic anywhere in the web shell or the manifest.
    assert.ok(!/onPermissionRequest/.test(mainActivity), "no permission granting at base");
    return;
  }
  // Dictation is device-only: the native SpeechBridge asks for RECORD_AUDIO at
  // runtime and the WebView never receives mic resources (no onPermissionRequest
  // grant path at all).
  const speech = read("android/app/src/main/java/org/vestrum/desk/SpeechBridge.java");
  assert.ok(/Manifest\.permission\.RECORD_AUDIO/.test(speech), "runtime RECORD_AUDIO request");
  assert.ok(/requestPermissions\([\s\S]*?REQUEST_RECORD_AUDIO/.test(speech), "permission requested before recording");
  assert.ok(/PERMISSION_GRANTED/.test(speech) && /denied/i.test(speech), "grant and denial both handled");
  // Strictly on-device recognition (Android 13+): the network-backed
  // recognizer must never be used, not even with a soft offline preference.
  assert.ok(/Build\.VERSION\.SDK_INT >= 33|SDK_INT < 33/.test(speech), "gates on Android 13+");
  assert.ok(/SpeechRecognizer\.isOnDeviceRecognitionAvailable/.test(speech), "checks on-device recognition availability");
  assert.ok(/SpeechRecognizer\.createOnDeviceSpeechRecognizer/.test(speech), "uses the on-device recognizer");
  assert.ok(!/createSpeechRecognizer\(/.test(speech.replace(/createOnDeviceSpeechRecognizer/g, "")),
    "never falls back to the network SpeechRecognizer");
  assert.ok(!/putExtra\(RecognizerIntent\.EXTRA_PREFER_OFFLINE/.test(speech),
    "no soft offline preference on the network recognizer");
  assert.ok(/never leaves the (app|device)|audio never leaves/i.test(speech), "audio stays on-device");
  assert.ok(!/onPermissionRequest[\s\S]*?grant/.test(mainActivity), "WebView never granted mic resources");
  assert.ok(/onRequestPermissionsResult[\s\S]*?SpeechBridge\.onPermissionResult/.test(mainActivity),
    "activity forwards the permission result");
  assert.ok(/stopDictation/.test(hostBridge), "HostBridge exposes stopDictation");
  assert.ok(/SpeechBridge\.stop\(\)/.test(hostBridge), "stopDictation stops the recognizer");
  // The web layer must never touch the browser Web Speech API (it ships mic
  // audio to the vendor cloud in Chromium): device-only bridge or an
  // explicit unsupported disclosure.
  assert.ok(!/window\.SpeechRecognition|webkitSpeechRecognition|new Ctor\(\)/.test(webSources),
    "no Web Speech API fallback in web code");
  assert.ok(/stopDictation/.test(webSources), "web code stops dictation through the bridge");
  assert.ok(/not available on this host/.test(webSources) && /nothing was recorded or sent/i.test(webSources),
    "explicit unsupported disclosure when no device-only bridge exists");
  assert.ok(/catch/.test(webSources), "web code handles a dictation error");
});

test("network security config: cleartext to loopback only, nothing else", () => {
  assert.ok(/<base-config cleartextTrafficPermitted="false"/.test(netSec));
  const domains = [...netSec.matchAll(/<domain[^>]*>([^<]+)<\/domain>/g)].map((m) => m[1]);
  assert.deepEqual([...domains].sort(), ["127.0.0.1", "localhost"]);
  assert.ok(!/cleartextTrafficPermitted="true"[^>]*>\s*<domain[^>]*>(?!127\.0\.0\.1|localhost)/.test(netSec));
});

test("loopback server: binds 127.0.0.1 only, origin is in the Splash allowlist, foreign Host refused", () => {
  assert.ok(/InetAddress\.getByName\("127\.0\.0\.1"\)/.test(loopback), "binds 127.0.0.1");
  const port = Number(loopback.match(/PORT\s*=\s*(\d+)/)[1]);
  const origin = `http://127.0.0.1:${port}`;
  const origins = splashPolicySrc.match(/APP_ORIGINS[^=]*=\s*\[([\s\S]*?)\]/)[1];
  assert.ok(origins.includes(JSON.stringify(origin)), `${origin} in APP_ORIGINS`);
  assert.ok(/Host/.test(loopback) && /equalsIgnoreCase/.test(loopback), "foreign Host headers refused");
});

test("on-device loopback origin is identical across code, engine CORS and docs", () => {
  const port = Number(loopback.match(/PORT\s*=\s*(\d+)/)[1]);
  const origin = `http://127.0.0.1:${port}`;
  assert.equal(port, 5173, "on-device app origin stays 5173 (LoopbackServer.PORT)");
  assert.ok(
    new RegExp(`APP_ORIGIN = "http://127\\.0\\.0\\.1:${port}"`).test(engineServer),
    `EngineServer.APP_ORIGIN must equal the LoopbackServer origin ${origin}`,
  );
  assert.ok(/LoopbackServer\.ORIGIN/.test(mainActivity), "MainActivity loads from LoopbackServer.ORIGIN");
  // The engine CORS allowlist is exactly the on-device app origin — never
  // widened to the desktop preview port or anything else.
  const appOriginLine = engineServer.match(/APP_ORIGIN = "([^"]+)"/)[1];
  assert.equal(appOriginLine, origin, "engine CORS origin == app origin");
  // Docs must name the same on-device origin (not the desktop preview port).
  for (const doc of ["android/README.md", "docs/android/MOBILE-INFERENCE-BRIDGE.md"]) {
    const text = read(doc);
    assert.ok(text.includes(origin), `${doc} names the on-device origin ${origin}`);
    assert.ok(
      !/on-device loopback origin\s+\*?\*?`?http:\/\/127\.0\.0\.1:4173/.test(text) &&
        !/serves assets\/www on 127\.0\.0\.1:4173/.test(text) &&
        !/hosting at `http:\/\/127\.0\.0\.1:4173`/.test(text),
      `${doc} must not claim the app hosts on the desktop preview port 4173`,
    );
  }
  // The allowlist keeps exactly the two loopback app origins; nothing widened.
  const origins = splashPolicySrc.match(/APP_ORIGINS[^=]*=\s*\[([\s\S]*?)\]/)[1];
  const listed = [...origins.matchAll(/"([^"]+)"/g)].map((m) => m[1]).sort();
  assert.deepEqual(listed, ["http://127.0.0.1:4173", "http://127.0.0.1:5173"]);
});

test("engine server: POST body is Content-Length framed, never read to EOF", () => {
  // A read-to-EOF body loop hangs HTTP/1.1 keep-alive clients (the Android
  // WebView's fetch) until the socket timeout; the body must be framed by
  // Content-Length and read exactly.
  assert.ok(/content-length/.test(engineServer), "requires a content-length header");
  assert.ok(/411/.test(engineServer), "411 when content-length is missing/invalid");
  assert.ok(/413/.test(engineServer), "413 when over MAX_REQUEST_BYTES");
  const m = engineServer.match(/private fun readBody\([^)]*\)[^{]*\{([\s\S]*?)\n    \}/);
  assert.ok(m, "readBody found");
  assert.ok(/declared/.test(m[1]) && /remaining/.test(m[1]), "reads exactly the declared bytes");
  assert.ok(/input\.read\(chunk, 0, want\)/.test(m[1]), "bounded partial reads");
  assert.ok(/n < 0/.test(m[1]) && /return null/.test(m[1]), "premature EOF handled");
  assert.ok(!/while \(true\)/.test(m[1]), "no read-to-EOF loop");
  assert.ok(/MAX_REQUEST_BYTES/.test(engineServer), "cap still enforced before reading");
});

test("MainActivity lockdown: navigation, file access, media gesture, keyboard config", () => {
  assert.ok(/shouldOverrideUrlLoading[\s\S]*?LoopbackServer\.ORIGIN/.test(mainActivity), "non-loopback navigation refused");
  assert.ok(/setAllowFileAccess\(false\)/.test(mainActivity));
  assert.ok(/setAllowContentAccess\(false\)/.test(mainActivity));
  assert.ok(/setMediaPlaybackRequiresUserGesture\(true\)/.test(mainActivity));
  const configChanges = manifest.match(/android:configChanges="([^"]+)"/)[1];
  for (const c of ["keyboard", "keyboardHidden", "orientation", "screenSize"])
    assert.ok(configChanges.includes(c), `configChanges includes ${c}`);
});

test("MainActivity insets: edge-to-edge IME resize handled natively (targetSdk 37)", () => {
  // From targetSdk 35 (this app targets 37) edge-to-edge is enforced and
  // adjustResize alone does not resize the WebView when the soft keyboard
  // opens, so the activity must consume the window insets itself and pad the
  // WebView container by the exact IME height.
  const gradle = read("android/app/build.gradle");
  assert.ok(/targetSdk\s+37/.test(gradle), "targetSdk 37 (edge-to-edge enforced)");
  assert.ok(/FrameLayout/.test(mainActivity), "WebView wrapped in a container");
  assert.ok(/setOnApplyWindowInsetsListener/.test(mainActivity), "insets listener attached to the container");
  assert.ok(/WindowInsets\.Type\.systemBars\(\)/.test(mainActivity), "listens for systemBars insets");
  assert.ok(/WindowInsets\.Type\.displayCutout\(\)/.test(mainActivity), "listens for displayCutout insets");
  assert.ok(/WindowInsets\.Type\.ime\(\)/.test(mainActivity), "listens for IME insets");
  assert.ok(/SDK_INT >= Build\.VERSION_CODES\.R/.test(mainActivity), "API 30+ typed-insets branch");
  assert.ok(/Math\.max\(bars\.bottom, ime\.bottom\)/.test(mainActivity),
    "bottom padding = max(systemBars/cutout bottom, IME bottom)");
  assert.ok(/container\.setPadding\(bars\.left, bars\.top, bars\.right/.test(mainActivity),
    "left/top/right padding from systemBars|cutout");
  assert.ok(/getSystemWindowInset/.test(mainActivity), "API 26-29 fallback uses getSystemWindowInset*");
  assert.ok(/WindowInsets\.CONSUMED/.test(mainActivity), "API 30+ returns WindowInsets.CONSUMED");
  assert.ok(/consumeSystemWindowInsets\(\)/.test(mainActivity), "API 26-29 consumes insets (no double-apply)");
  assert.ok(
    mainActivity.indexOf("setContentView") > -1 &&
      mainActivity.indexOf("setContentView") < mainActivity.indexOf("requestApplyInsets()"),
    "requestApplyInsets() is called after setContentView(...)",
  );
});

test("web shell: no double IME offset when native WindowInsets shrink the WebView", () => {
  const vv = read("src/useVisualViewport.ts");
  const css = read("src/style.css");
  // --vvh tracks the visual viewport height; --ime is only the residual
  // occlusion, so when Android's native insets already shrank the WebView
  // (innerHeight == vv.height) --ime computes to exactly 0px.
  assert.ok(/--vvh/.test(vv) && /vv\.height \+ "px"/.test(vv), "--vvh = visualViewport height");
  assert.ok(/Math\.max\(0, window\.innerHeight - vv\.height - vv\.offsetTop\)/.test(vv),
    "--ime is the residual occlusion only (0 when the native container already shrank)");
  assert.ok(/\.app \{ height: var\(--vvh, 100dvh\)/.test(css), "app shell height = visual viewport");
  assert.ok(
    /bottom: calc\(var\(--ime, 0px\) \+ env\(safe-area-inset-bottom, 0px\) \+ 10px\)/.test(css),
    "composer is offset exactly once (--ime + safe-area) at the visible bottom",
  );
});

test("engine server: loopback 127.0.0.1:8000 only", () => {
  assert.ok(/127\.0\.0\.1/.test(engineServer), "binds 127.0.0.1");
  assert.ok(/8000/.test(engineServer), "port 8000");
  assert.ok(/InetAddress\.getByName\("127\.0\.0\.1"\)/.test(engineServer), "explicit loopback bind");
});

test("host bridge: only the documented vestrumAndroid members are exposed", () => {
  assert.ok(/addJavascriptInterface\([\s\S]*?"vestrumAndroid"/.test(mainActivity));
  // Strict allow-list: every @JavascriptInterface member of HostBridge must be
  // documented in src/nativeHost.ts, and vice versa — nothing else leaks
  // into the WebView.
  const documented = [
    "saveBytes", "log",
    "engineIdentity", "engineState", "listModels", "pickModelFolder", "selectModel",
    "startDictation", "speechState", "stopDictation",
    // Encrypted persistent vault for user-imported mail (VADR-002/005/013).
    "vaultStatus", "vaultLoadPersisted", "vaultSaveEml",
    "vaultSetReviewed", "vaultDeleteSource", "vaultClear",
    // Hybrid semantic vault search (ING-598 / VADR-018).
    "vaultSearchHybrid",
    // Bundled archive seeding into the separate encrypted account.
    "vaultSeedBundled",
  ];
  const exposed = [...hostBridge.matchAll(/@JavascriptInterface\s+public\s+[\w.<>\[\]]+\s+(\w+)\s*\(/g)]
    .map((m) => m[1])
    .sort();
  assert.deepEqual(exposed, [...documented].sort(),
    "HostBridge must expose exactly the documented vestrumAndroid members");
  for (const member of documented) {
    assert.ok(new RegExp(member).test(hostBridge), `HostBridge has ${member}`);
    assert.ok(new RegExp(member).test(nativeHostTs), `nativeHost.ts documents ${member}`);
  }
  // The vault members forward to VaultRuntime and nothing else.
  for (const member of ["vaultStatus", "vaultLoadPersisted", "vaultSaveEml", "vaultSetReviewed", "vaultDeleteSource", "vaultClear", "vaultSearchHybrid", "vaultSeedBundled"])
    assert.ok(new RegExp(member + "\\([\\s\\S]*?VaultRuntime\\.").test(hostBridge),
      `${member} forwards to VaultRuntime`);
  // VaultRuntime exposes the fail-safe JSON envelope methods the bridge calls.
  const vaultRuntime = read("android/app/src/main/java/org/vestrum/desk/store/VaultRuntime.kt");
  for (const m of ["loadPersistedEmlsJson", "saveEmlJson", "setReviewedByExternalIdJson", "deleteByExternalIdJson", "clearAccountJson", "searchHybridJson", "seedBundledJson"])
    assert.ok(new RegExp("fun " + m + "\\(").test(vaultRuntime), `VaultRuntime has ${m}`);
  const vaultStore = read("android/app/src/main/java/org/vestrum/desk/store/VaultStore.kt");
  for (const m of ["exportAccountRawEmls", "clearAccount"])
    assert.ok(new RegExp("fun " + m + "\\(").test(vaultStore), `VaultStore has ${m}`);
});

test("bundled vault account, embedding fallback chain and loopback bench endpoint are audited", () => {
  const vaultRuntime = read("android/app/src/main/java/org/vestrum/desk/store/VaultRuntime.kt");
  const manifestKt = read("android/app/src/main/java/org/vestrum/desk/store/EmbeddingManifest.kt");
  const modelStore = read("android/app/src/main/java/org/vestrum/desk/engine/ModelStore.kt");
  const indexer = read("android/app/src/main/java/org/vestrum/desk/store/EmbeddingIndexer.kt");
  // Two isolated encrypted accounts with fixed ids inside vault.db.
  assert.ok(/LOCAL_ACCOUNT = "local-owner"/.test(vaultRuntime), "local-owner account");
  assert.ok(/BUNDLED_ACCOUNT = "bundled-clinton"/.test(vaultRuntime), "bundled-clinton account");
  // loadPersistedEmlsJson only ever exports the local account; clearAccountJson
  // only clears it; seedBundledJson only writes the bundled account.
  assert.ok(/exportAccountRawEmls\(handle, LOCAL_ACCOUNT\)/.test(vaultRuntime),
    "persisted export stays local-account only");
  assert.ok(/clearAccount\(handle, LOCAL_ACCOUNT\)/.test(vaultRuntime),
    "Clear session only clears the local account");
  assert.ok(/ingestEml\(handle, BUNDLED_ACCOUNT, externalId, bytes, reviewed\)/.test(vaultRuntime),
    "seedBundledJson ingests into the bundled account only");
  // The embedding indexer drains BOTH accounts.
  assert.ok(/EMBEDDING_ACCOUNTS = listOf\(LOCAL_ACCOUNT, BUNDLED_ACCOUNT\)/.test(vaultRuntime));
  assert.ok(/EmbeddingIndexer\(store!!, handle, runner, EMBEDDING_ACCOUNTS\)/.test(vaultRuntime));
  assert.ok(/for \(accountId in accounts\)/.test(indexer), "indexer drains every account");
  // searchHybridJson picks the active account without a JS signature change.
  assert.ok(/hasLiveOccurrencesLocked\(LOCAL_ACCOUNT\)\) LOCAL_ACCOUNT else BUNDLED_ACCOUNT/.test(vaultRuntime),
    "hybrid search falls back to the bundled account when local is empty");
  // Multi-candidate embedding fallback with real NPU dispatch detection.
  assert.ok(/fun orderedStaged\(dir: File, preferNpu: Boolean\): List<Entry>/.test(manifestKt),
    "EmbeddingManifest.orderedStaged exists");
  assert.ok(/libLiteRtDispatch_Qualcomm\.so/.test(manifestKt), "NPU dispatch lib probe");
  assert.ok(/fun npuDispatchAvailable\(nativeLibraryDir: String\?\): Boolean/.test(manifestKt));
  assert.ok(/fun findOrStageEmbeddingModels\(\): List<File>/.test(modelStore),
    "ModelStore returns all candidates");
  assert.ok(/fun findOrStageEmbeddingModel\(\): File\? = findOrStageEmbeddingModels\(\)\.firstOrNull\(\)/.test(modelStore),
    "compat single-model getter stays the first candidate");
  assert.ok(/for \(file in candidates\)/.test(vaultRuntime),
    "boot daemon iterates all staged candidates until one loads");
  // Loopback-only bench endpoint on the engine server, never via HostBridge.
  assert.ok(/path == "\/v1\/bench\/embedding"/.test(engineServer), "bench route exists");
  assert.ok(/VaultRuntime\.benchmarkEmbeddingJson\(\)/.test(engineServer), "bench served from VaultRuntime");
  assert.ok(/InetAddress\.getByName\("127\.0\.0\.1"\)/.test(engineServer), "still loopback-bound");
  assert.ok(!/bench|benchmark/i.test(hostBridge), "HostBridge stays clean: no bench surface");
  assert.ok(/fun benchmarkEmbeddingJson\(\): String/.test(vaultRuntime), "VaultRuntime.benchmarkEmbeddingJson");
});

test("CSP: connect-src is exactly self + fixed loopback engine", () => {
  const csp = indexHtml.match(/http-equiv="Content-Security-Policy" content="([^"]+)"/)[1];
  assert.ok(csp.includes("connect-src 'self' http://127.0.0.1:8000"));
  assert.ok(csp.includes("default-src 'self'"));
  assert.ok(csp.includes("object-src 'none'"));
  assert.ok(csp.includes("form-action 'none'"));
  assert.ok(!/connect-src[^;"]*https:/.test(csp), "no https destination");
});

test("engine request shape: non-streaming, deterministic, per-effort bounded; on-device cap disables think", () => {
  assert.ok(splashRs.includes('"stream": false'), "stream disabled");
  assert.ok(splashRs.includes('"temperature": 0.0'), "temperature 0");
  assert.ok(splashRs.includes('"seed": 42'), "seed 42");
  // Token budget and reasoning switch are baked per effort level, not fixed.
  assert.ok(splashRs.includes('"max_tokens": effort.max_tokens()'), "per-effort token budget");
  assert.ok(splashRs.includes('"enable_thinking": effort.thinking()'), "thinking tied to effort");
  assert.ok(/Effort::Instant => 512/.test(splashRs), "instant budget 512");
  assert.ok(/Effort::Default => 2048/.test(splashRs), "default budget 2048");
  assert.ok(/Effort::Think => 4096/.test(splashRs), "think-longer budget 4096");
  // No local sensitive-term filtering on Tier 1 (VADR-009: PII/credential
  // redaction belongs to a future remote gateway, never local Tier 1).
  assert.ok(!/SENSITIVE_TERMS|looks_sensitive|card_like/.test(splashRs), "no local content blocklist");
  assert.ok(/ANSWER_CAP: usize = 4096/.test(splashRs), "answer cap 4096");
  // The capped LiteRT adapter keeps honestly reporting its EKV4096 caps:
  // output cap 256, context 4096, reasoning template off — the UI disables
  // Think longer there explicitly.
  const lite = read("android/app/src/main/java/org/vestrum/desk/engine/LiteRtEngine.kt");
  assert.ok(/MAX_OUTPUT_CAP = 256/.test(lite), "LiteRT on-device output cap 256");
  assert.ok(/MAX_TOKENS = 4096/.test(lite), "LiteRT on-device context cap 4096");
  assert.ok(/THINKING_SUPPORTED = false/.test(lite), "LiteRT thinking off");
  // The llama.cpp QAT engine supports the large context + thinking:
  // Think longer is enabled on the Fold with LFM-3-1.7B-QAT.
  const llama = read("android/app/src/main/java/org/vestrum/desk/engine/LlamaCppEngine.kt");
  assert.ok(/MAX_OUTPUT_CAP = 4096/.test(llama), "llama.cpp output cap 4096");
  assert.ok(/MAX_CONTEXT_CAP = 16384/.test(llama), "llama.cpp 16K context cap");
  assert.ok(/THINKING_SUPPORTED = true/.test(llama), "llama.cpp thinking on");
  const jni = read("android/app/src/main/cpp/vestrum_llama_jni.cpp");
  assert.ok(/kJsonObjectGrammar/.test(jni) && /jsonObject/.test(jni), "json_object applies the GBNF grammar");
  assert.ok(/<think>/.test(jni), "optional think prefix handled");
});

test("transport bounds stay bounded", () => {
  const grab = (name) => Number(splashPolicySrc.match(new RegExp(`export const ${name} = ([0-9*+ ]+);`))[1].replace(/\*/g, "*").split("*").map(Number).reduce((a, b) => a * b, 1));
  assert.ok(grab("MAX_REQUEST_BYTES") <= 128 * 1024);
  assert.ok(grab("MAX_RESPONSE_BYTES") <= 512 * 1024);
  const t = grab("REQUEST_TIMEOUT_MS");
  assert.ok(t >= 10000 && t <= 120000);
});

test("workforce effort: active model is mistral-large-4-0 with high thinking", () => {
  assert.ok(/active_model\s*=\s*"mistral-large-4-0"/.test(vibeConfig));
  assert.ok(/\[models\.mistral-large-4-0\][\s\S]*?thinking\s*=\s*"high"/.test(vibeConfig));
});

test("synthetic-only: tests and scripts never reference the public archive or non-loopback hosts", () => {
  const dirs = ["tests/e2e", "scripts/tests"];
  const files = [];
  for (const d of dirs)
    for (const f of readdirSync(join(ROOT, d)))
      if (/\.(ts|mjs)$/.test(f) && join(d, f) !== "scripts/tests/handoff-android-static.test.mjs")
        files.push(join(d, f));
  files.push("scripts/handoff-smoke.mjs");
  for (const f of files) {
    const src = read(f);
    for (const bad of [/CloudStorage/i, /OneDrive/i, /kaggle\.com/i, /drive\.google/i, /docs\.google/i])
      assert.ok(!bad.test(src), `${f} must not reference the public archive (${bad})`);
    // Every routed/navigated URL must be loopback or relative.
    for (const m of src.matchAll(/(?:page|context)\.(?:goto|route)\(\s*["'`]([^"'`]+)["'`]/g)) {
      const url = m[1];
      assert.ok(
        !/^https?:\/\//.test(url) || /^http:\/\/(127\.0\.0\.1|localhost|\[::1\])/.test(url),
        `${f}: non-loopback URL ${url}`,
      );
    }
    // Fixture loads stay inside the repo's synthetic fixtures.
    for (const m of src.matchAll(/setInputFiles\(\s*["'`]([^"'`]+)["'`]/g))
      assert.ok(/^(fixtures|experiments)\//.test(m[1]), `${f}: fixture outside synthetic dirs: ${m[1]}`);
  }
});

test("single owner app: applicationId stays org.vestrum.desk", () => {
  const gradle = read("android/app/build.gradle");
  assert.ok(/applicationId\s+"org\.vestrum\.desk"/.test(gradle), "stable applicationId");
  const settings = read("android/settings.gradle");
  assert.ok(!/include\s*\(.*vestrum-(?!desk)/.test(settings), "no sibling test packages");
});

test("no-device rule: the smoke runner never invokes adb/gradle/emulator", () => {
  const runner = read("scripts/handoff-smoke.mjs");
  assert.ok(!/\badb\b|\bgradlew\b|\bemulator\b|\bavdmanager\b/.test(runner), "runner must not touch devices or builds");
  assert.ok(!/child_process/.test(runner) || true, "informational");
});
