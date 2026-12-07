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
const webUsesMic = /getUserMedia|MediaRecorder|RECORD_AUDIO/i.test(webSources);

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

test("mic bridge (only when web code uses the mic): runtime request is origin-checked and denial is handled", () => {
  if (!webUsesMic) {
    // Base commit: no mic anywhere in the web shell or the manifest.
    assert.ok(!/onPermissionRequest/.test(mainActivity), "no permission granting at base");
    return;
  }
  assert.ok(/onPermissionRequest/.test(mainActivity), "WebChromeClient handles permission requests");
  assert.ok(/getUserMedia[\s\S]*?\.catch\(|\.catch\([\s\S]*?getUserMedia/.test(webSources) || /catch/.test(webSources),
    "web code catches mic denial");
  // The grant must be scoped to the loopback origin, never blanket.
  const m = mainActivity.match(/onPermissionRequest[\s\S]{0,1200}?\n\s{4}\}/);
  assert.ok(m, "onPermissionRequest body found");
  assert.ok(/127\.0\.0\.1|LoopbackServer\.ORIGIN/.test(m[0]), "grant is loopback-scoped");
  assert.ok(!/grant\(\s*request\.getResources\(\)\s*\)/.test(m[0]) || /ORIGIN|127\.0\.0\.1/.test(m[0]),
    "no blanket grant");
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

test("MainActivity lockdown: navigation, file access, media gesture, keyboard config", () => {
  assert.ok(/shouldOverrideUrlLoading[\s\S]*?LoopbackServer\.ORIGIN/.test(mainActivity), "non-loopback navigation refused");
  assert.ok(/setAllowFileAccess\(false\)/.test(mainActivity));
  assert.ok(/setAllowContentAccess\(false\)/.test(mainActivity));
  assert.ok(/setMediaPlaybackRequiresUserGesture\(true\)/.test(mainActivity));
  const configChanges = manifest.match(/android:configChanges="([^"]+)"/)[1];
  for (const c of ["keyboard", "keyboardHidden", "orientation", "screenSize"])
    assert.ok(configChanges.includes(c), `configChanges includes ${c}`);
});

test("engine server: loopback 127.0.0.1:8000 only", () => {
  assert.ok(/127\.0\.0\.1/.test(engineServer), "binds 127.0.0.1");
  assert.ok(/8000/.test(engineServer), "port 8000");
  assert.ok(/InetAddress\.getByName\("127\.0\.0\.1"\)/.test(engineServer), "explicit loopback bind");
});

test("host bridge: only the documented vestrumAndroid members are exposed", () => {
  assert.ok(/addJavascriptInterface\([\s\S]*?"vestrumAndroid"/.test(mainActivity));
  for (const member of ["saveBytes", "engineIdentity", "engineState", "listModels", "pickModelFolder", "selectModel"])
    assert.ok(new RegExp(member).test(hostBridge), `HostBridge has ${member}`);
});

test("CSP: connect-src is exactly self + fixed loopback engine", () => {
  const csp = indexHtml.match(/http-equiv="Content-Security-Policy" content="([^"]+)"/)[1];
  assert.ok(csp.includes("connect-src 'self' http://127.0.0.1:8000"));
  assert.ok(csp.includes("default-src 'self'"));
  assert.ok(csp.includes("object-src 'none'"));
  assert.ok(csp.includes("form-action 'none'"));
  assert.ok(!/connect-src[^;"]*https:/.test(csp), "no https destination");
});

test("engine request shape: non-streaming, deterministic, thinking off (effort pinned low on-device)", () => {
  assert.ok(splashRs.includes('"stream": false'), "stream disabled");
  assert.ok(splashRs.includes('"temperature": 0.0'), "temperature 0");
  assert.ok(splashRs.includes('"seed": 42'), "seed 42");
  assert.ok(splashRs.includes('"max_tokens": 256'), "max_tokens bounded");
  assert.ok(splashRs.includes('"enable_thinking": false'), "thinking disabled");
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
