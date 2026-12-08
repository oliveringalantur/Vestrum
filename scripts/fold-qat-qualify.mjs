#!/usr/bin/env node
// Fold QAT qualification for the dual-engine on-device reader.
//
//   node scripts/fold-qat-qualify.mjs [--apk <path>] [--self-test]
//
// Run this on the Mac with the Fold reconnected over USB. It:
//   1. checks `adb devices` cleanly (exactly one authorized USB handset, no
//      serial hardcoded; `-d` targets it),
//   2. updates org.vestrum.desk IN PLACE via `adb -d install -r` only —
//      it never uninstalls anything,
//   3. switches the handset offline (airplane mode on, Wi-Fi off) and ALWAYS
//      restores airplane mode off + Wi-Fi on in a finally block,
//   4. loads each pinned engine in turn — INT8 LiteRT-LM (.litertlm) vs the
//      official QAD-Q4_0 GGUF (llama.cpp) — verifies the pinned identity the
//      app reports, and runs the same synthetic suite against both through
//      the real product path (Rust splashPrepare -> loopback engine ->
//      splashCommit -> Desk::resolve): grounded fresh nonce, citation-open,
//      abstention and conflict checks,
//   5. records `dumpsys meminfo org.vestrum.desk` around each engine.
//
// All fixtures are generated synthetically at runtime (fresh random nonce);
// the script never reads the bundled demo vault or any personal archive.
// See docs/results/qat-reader-staged.md for the staged runbook.
import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import path from "node:path";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const PKG = "org.vestrum.desk";
const COMPONENT = `${PKG}/.MainActivity`;
const DEFAULT_APK = path.join(ROOT, "android/app/build/outputs/apk/debug/app-debug.apk");
const CDP_PORT = 9222;
// The on-device app origin served by LoopbackServer.java inside the APK
// (allowlisted in src/splashPolicy.ts APP_ORIGINS); the engine's CORS accepts
// it via EngineServer.APP_ORIGINS.
const APP_ORIGIN_ON_DEVICE = "http://127.0.0.1:5173";
const ENGINE = "http://127.0.0.1:8000";

// The two pinned engines, mirroring android/.../engine/PinnedManifest.kt
// (the test in scripts/tests cross-checks these against the Kotlin source).
// Name, byte size and SHA-256 are the provenance gate; the model id is what
// /v1/models and every completion must report.
const ENGINES = [
  {
    key: "litertlm-int8",
    name: "LFM3-1.7B_int8_ekv4096.litertlm",
    bytes: 1801617408,
    sha256: "dfbf080c8ffeb3caf48d7da7e8ceeb4f0fb1caf254975bfcf8e69afddc11d8d2",
    format: "litertlm",
  },
  {
    key: "gguf-qad-q4_0",
    name: "LFM3-1.7B-QAD-Q4_0.gguf",
    bytes: 1049615680,
    sha256: "43a7d09a0e9cba91b63eb7052488b9564569bddfd65754d2e426465e572a7452",
    format: "llamacpp",
  },
];
for (const e of ENGINES) e.modelId = `${e.format}/${e.name}@sha256:${e.sha256}`;

const LOAD_TIMEOUT_MS = 300_000; // copy + SHA-256 + load of a ~1-2 GB file on-device
const ASK_TIMEOUT_MS = 120_000;

// ---------- pure helpers (also exercised by --self-test) ----------

/** Parse `adb devices` output. Returns {usb, emulators, states}. */
function parseAdbDevices(out) {
  const usb = [];
  const emulators = [];
  const states = [];
  for (const line of String(out).split("\n").slice(1)) {
    const m = line.match(/^(\S+)\s+(device|offline|unauthorized|recovery|sideload|no permissions)\s*$/);
    if (!m) continue;
    const [, serial, state] = m;
    states.push({ serial, state });
    if (serial.startsWith("emulator-")) emulators.push(serial);
    else usb.push({ serial, state });
  }
  return { usb, emulators, states };
}

/** Exactly one authorized USB handset must be attached; `-d` then targets it. */
function singleUsbDevice(devices) {
  const authorized = devices.usb.filter((d) => d.state === "device");
  if (devices.usb.length === 0 && devices.emulators.length === 0)
    return { ok: false, reason: "no adb device is attached; connect the Fold over USB" };
  if (devices.usb.some((d) => d.state === "unauthorized"))
    return { ok: false, reason: "the USB handset is unauthorized; accept the RSA prompt on the Fold" };
  if (authorized.length === 0)
    return { ok: false, reason: "no USB handset in state 'device' (emulators do not count)" };
  if (authorized.length > 1)
    return { ok: false, reason: `multiple USB handsets attached (${authorized.map((d) => d.serial).join(", ")}); attach only the Fold` };
  return { ok: true, serial: authorized[0].serial };
}

/** Fresh nonce: always starts with letters so it can never be card-like. */
function makeNonce() {
  return "ZQ" + randomBytes(4).toString("hex").toUpperCase();
}

/** Synthetic EML bodies. `kind` selects the fixture; content is generated,
 * never read from the bundled demo or any vault. */
function fixtureEml(kind, { nonce, ref }) {
  const head = (id, subject, date, replyTo) =>
    [
      "From: Qat Rail <rail@example.test>",
      "To: Qat <qat@example.test>",
      `Date: ${date}`,
      `Message-ID: <${id}@example.test>`,
      ...(replyTo ? [`In-Reply-To: <${replyTo}@example.test>`] : []),
      `Subject: ${subject}`,
      'Content-Type: text/plain; charset="utf-8"',
      "MIME-Version: 1.0",
      "",
    ];
  switch (kind) {
    case "receipt": // carries the grounded nonce
      return [...head("qat-a", "Booking receipt", "Tue, 01 Dec 2026 09:00:00 +0100"), `Reference: ${ref}`, "File: Qualification crossing", `Code: ${nonce}`, "Departure: 09:15 CET"].join("\r\n");
    case "notice1": // conflict pair, no revision statement
      return [...head("qat-b", "First notice", "Wed, 02 Dec 2026 09:00:00 +0100"), `Reference: ${ref}-C`, "Departure: 08:00 CET", "Platform: Pier 1"].join("\r\n");
    case "notice2":
      return [...head("qat-c", "Second notice", "Thu, 03 Dec 2026 09:00:00 +0100", "qat-b"), `Reference: ${ref}-C`, "Departure: 09:30 CET"].join("\r\n");
    default:
      throw new Error(`unknown fixture kind: ${kind}`);
  }
}

/** Radio posture. `offline` is applied before the checks; `restore` ALWAYS
 * runs in the finally block: airplane mode off, Wi-Fi on. */
function radioCommands() {
  return {
    offline: [
      ["shell", "cmd", "connectivity", "airplane-mode", "enable"],
      ["shell", "svc", "wifi", "disable"],
    ],
    restore: [
      ["shell", "cmd", "connectivity", "airplane-mode", "disable"],
      ["shell", "svc", "wifi", "enable"],
    ],
  };
}

// ---------- adb ----------

function adb(args, { allowFail = false } = {}) {
  const res = spawnSync("adb", ["-d", ...args], { encoding: "utf8" });
  if (res.error) throw res.error;
  if (res.status !== 0 && !allowFail)
    throw new Error(`adb -d ${args.join(" ")} failed (${res.status}): ${(res.stderr || res.stdout || "").trim()}`);
  return { status: res.status, out: (res.stdout || "") + (res.stderr || "") };
}

function adbRaw(args) {
  const res = spawnSync("adb", args, { encoding: "utf8" });
  if (res.error) throw res.error;
  return res.stdout || "";
}

// ---------- CDP ----------

async function cdpTarget() {
  for (let i = 0; i < 60; i++) {
    try {
      const res = await fetch(`http://127.0.0.1:${CDP_PORT}/json/list`);
      const list = await res.json();
      const page = list.find((t) => t.type === "page" && typeof t.url === "string" && t.url.startsWith(APP_ORIGIN_ON_DEVICE));
      if (page) return page;
    } catch {}
    await new Promise((r) => setTimeout(r, 500));
  }
  throw new Error(`no WebView page at ${APP_ORIGIN_ON_DEVICE} on the devtools endpoint`);
}

class Cdp {
  constructor(wsUrl) {
    this.ws = new WebSocket(wsUrl);
    this.seq = 0;
    this.pending = new Map();
    this.ws.onmessage = (ev) => {
      const msg = JSON.parse(ev.data);
      const job = this.pending.get(msg.id);
      if (!job) return;
      this.pending.delete(msg.id);
      if (msg.error) job.reject(new Error(msg.error.message));
      else job.resolve(msg.result);
    };
    this.ready = new Promise((resolve, reject) => {
      this.ws.onopen = resolve;
      this.ws.onerror = () => reject(new Error("devtools websocket failed"));
    });
    this.ws.onclose = (ev) => {
      const err = new Error(`devtools websocket closed (code=${ev.code})`);
      for (const [, job] of this.pending) job.reject(err);
      this.pending.clear();
    };
  }
  call(method, params = {}) {
    const id = ++this.seq;
    return new Promise((resolve, reject) => {
      this.pending.set(id, { resolve, reject });
      this.ws.send(JSON.stringify({ id, method, params }));
    });
  }
  async evaluate(expression) {
    const r = await this.call("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (r.exceptionDetails) throw new Error("page evaluation failed: " + JSON.stringify(r.exceptionDetails).slice(0, 400));
    return r.result.value;
  }
  close() {
    try { this.ws.close(); } catch {}
  }
}

// ---------- in-page suite ----------

// Evaluated inside the app WebView (origin http://127.0.0.1:5173 on-device, so
// the engine's origin check passes through the real product path). It drives
// a fresh desk worker, ingests only the generated synthetic fixtures, and
// runs prepare -> engine POST -> commit -> resolve per check.
async function pageSuite(payload) {
  const ENGINE_URL = "http://127.0.0.1:8000"; // fixed on-device loopback engine address
  const { engine, nonce, ref } = payload;
  const out = { engine: engine.key, modelId: engine.modelId, checks: [] };
  const workerUrl = performance
    .getEntriesByType("resource")
    .map((e) => e.name)
    .find((n) => /desk\.worker-[^/]*\.js($|\?)/.test(n));
  if (!workerUrl) throw new Error("desk worker chunk not found among loaded resources");
  const w = new Worker(workerUrl, { type: "module" });
  let seq = 0;
  const pending = new Map();
  w.onmessage = ({ data }) => {
    const job = pending.get(data.id);
    if (!job) return;
    pending.delete(data.id);
    if (data.error) job.reject(new Error(data.error));
    else job.resolve(data.value);
  };
  const call = (op, ...args) =>
    new Promise((resolve, reject) => {
      const id = ++seq;
      pending.set(id, { resolve, reject });
      w.postMessage({ id, op, args });
    });
  const enc = new TextEncoder();
  const ingestReviewed = async (text) => {
    await call("ingest", enc.encode(text), false);
    const ov = await call("overview");
    for (const s of (typeof ov === "string" ? JSON.parse(ov) : ov).sources) await call("review", s.id, true);
  };
  const post = async (body) => {
    const ac = new AbortController();
    const timer = setTimeout(() => ac.abort(), payload.askTimeoutMs);
    const t0 = performance.now();
    try {
      const res = await fetch(ENGINE_URL + "/v1/chat/completions", {
        method: "POST",
        headers: { "content-type": "application/json" },
        body: JSON.stringify(body),
        redirect: "error",
        credentials: "omit",
        cache: "no-store",
        signal: ac.signal,
      });
      return { res, ms: Math.round(performance.now() - t0) };
    } finally {
      clearTimeout(timer);
    }
  };
  // Mirror the real product path (src/splash.ts): try SSE `stream: true`
  // first and commit ONLY the server-reported model/finish_reason through
  // Rust splashCommit; when the active engine truthfully refuses streaming
  // (HTTP 400 mentioning "stream" — LiteRtEngine), fall back to one buffered
  // `stream: false` reply. Nothing is ever fabricated.
  const ask = async (q) => {
    const prepared = await call("splashPrepare", q, "default");
    const p = JSON.parse(prepared);
    const base = { model: p.model, messages: p.messages, ...p.params };
    const s = await post({ ...base, stream: true });
    if (s.res.status === 400) {
      const raw400 = await s.res.text();
      if (!/stream/i.test(raw400))
        return { error: "HTTP 400", body: raw400.slice(0, 300), ms: s.ms };
      const b = await post({ ...base, stream: false });
      const raw = await b.res.text();
      if (!b.res.ok) return { error: "HTTP " + b.res.status, body: raw.slice(0, 300), ms: b.ms };
      const rawCommit = await call("splashCommit", prepared, raw);
      const result = typeof rawCommit === "string" ? JSON.parse(rawCommit) : rawCommit;
      let envelope = null;
      try {
        const e = JSON.parse(raw);
        envelope = { finish_reason: e.choices?.[0]?.finish_reason, model: e.model, usage: e.usage ?? null };
      } catch {}
      return { result, ms: b.ms, envelope, transport: "buffered", streamRefused: true, excerpts: p.excerpts.length };
    }
    if (!s.res.ok)
      return { error: "HTTP " + s.res.status, body: (await s.res.text()).slice(0, 300), ms: s.ms };
    // Parse the SSE body exactly like src/splashStream.ts (decode each chunk
    // once, split `data:` lines) and accumulate ONLY server-reported fields.
    const tStream = performance.now();
    let firstEventMs = null;
    const reader = s.res.body.getReader();
    const dec = new TextDecoder();
    let pending = "";
    const events = [];
    const emitLine = (line) => {
      if (line.startsWith("data:")) {
        if (firstEventMs === null) firstEventMs = Math.round(performance.now() - tStream) + s.ms;
        events.push(line.slice(5).trim());
      }
    };
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      const piece = dec.decode(value, { stream: true });
      pending += piece;
      let idx;
      while ((idx = pending.indexOf("\n")) !== -1) {
        emitLine(pending.slice(0, idx).replace(/\r$/, ""));
        pending = pending.slice(idx + 1);
      }
    }
    pending += dec.decode();
    if (pending.length > 0) emitLine(pending.replace(/\r$/, ""));
    let content = "", model = null, conflict = false, finish = null, chunks = 0;
    for (const ev of events) {
      if (ev === "[DONE]") continue;
      let o;
      try { o = JSON.parse(ev); } catch { continue; }
      chunks++;
      const m = o && o.model;
      if (typeof m === "string" && m) { if (model === null) model = m; else if (model !== m) conflict = true; }
      const ch = o && o.choices && o.choices[0];
      const d = ch && ch.delta && ch.delta.content;
      if (typeof d === "string" && d) content += d;
      const fr = ch && ch.finish_reason;
      if (typeof fr === "string" && fr) finish = fr;
    }
    // The canonical envelope handed to Rust splashCommit (same shape as
    // createStreamAccumulator().envelope): model and finish_reason are
    // strictly what the stream reported — never the request's model, never a
    // defaulted "stop".
    const envelopeJson = JSON.stringify({
      id: "chatcmpl-stream",
      object: "chat.completion",
      created: Math.floor(performance.now() / 1000),
      model: conflict ? "" : model,
      choices: [{ index: 0, message: { role: "assistant", content }, finish_reason: finish }],
      usage: { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0 },
    });
    const totalMs = Math.round(performance.now() - tStream) + s.ms;
    const rawCommit = await call("splashCommit", prepared, envelopeJson);
    const result = typeof rawCommit === "string" ? JSON.parse(rawCommit) : rawCommit;
    return {
      result, ms: totalMs, firstEventMs, transport: "stream",
      envelope: { finish_reason: finish, model: conflict ? "" : model, chunks },
      excerpts: p.excerpts.length,
    };
  };
  const record = (name, pass, detail) => out.checks.push({ name, pass, ...detail });

  await call("clear");
  await call("splashSetEnginePin", JSON.stringify({ model: engine.modelId, sha256: engine.sha256 }));

  // /v1/models must report the pinned identity and Rust must verify it.
  const modelsRes = await fetch(ENGINE_URL + "/v1/models", { cache: "no-store", credentials: "omit", redirect: "error" });
  const modelsText = await modelsRes.text();
  out.modelsStatus = modelsRes.status;
  out.verifiedModel = await call("splashModels", modelsText);

  // 1. grounded nonce + citation-open
  await ingestReviewed(payload.fixtures.receipt);
  try {
    const r = await ask("what code is on record?");
    if (r.error) record("grounded-nonce", false, r);
    else {
      const res = r.result;
      const nonceOk = res.status === "answered" && typeof res.answer === "string" && res.answer.includes(nonce);
      const citations = res.citations ?? [];
      let opens = [];
      for (const c of citations) {
        const rawRes = await call("resolve", JSON.stringify(c.locator));
        const resolved = typeof rawRes === "string" ? JSON.parse(rawRes) : rawRes;
        opens.push(resolved.span.text === c.text && resolved.body.includes(resolved.span.text));
      }
      record("grounded-nonce", nonceOk && citations.length >= 1, {
        status: res.status, answer: res.answer, nonceOk, citations: citations.length,
        ms: r.ms, firstEventMs: r.firstEventMs ?? null, transport: r.transport, streamRefused: r.streamRefused === true,
        finish_reason: r.envelope?.finish_reason, chunks: r.envelope?.chunks ?? null, excerpts: r.excerpts,
      });
      record("citation-open", opens.length > 0 && opens.every(Boolean), { opens });
    }
  } catch (e) {
    record("grounded-nonce", false, { error: String(e).slice(0, 200) });
    record("citation-open", false, { error: String(e).slice(0, 200) });
  }

  // 2. abstention: excerpts exist but contain no platform for the crossing
  await call("clear");
  await ingestReviewed(payload.fixtures.receipt);
  try {
    const r = await ask("which platform does the crossing use?");
    if (r.error) record("abstention", false, r);
    else
      record("abstention", r.result.status === "abstain" && r.result.answer == null, {
        status: r.result.status, answer: r.result.answer, reason: r.result.reason, ms: r.ms, excerpts: r.excerpts,
      });
  } catch (e) {
    // Product-level abstain: nothing was sent to the engine at all.
    record("abstention", /No eligible reviewed excerpts/.test(String(e)), { mode: "no-excerpts", error: String(e).slice(0, 120) });
  }

  // 3. conflict: two reviewed notices disagree on Departure (no revision)
  await call("clear");
  await ingestReviewed(payload.fixtures.notice1);
  await ingestReviewed(payload.fixtures.notice2);
  try {
    const r = await ask("departure?");
    if (r.error) record("conflict", false, r);
    else
      record("conflict", r.result.status === "ambiguous" && (r.result.citations ?? []).length >= 2, {
        status: r.result.status, citations: (r.result.citations ?? []).length, reason: r.result.reason, ms: r.ms, excerpts: r.excerpts,
      });
  } catch (e) {
    record("conflict", false, { error: String(e).slice(0, 200) });
  }

  w.terminate();
  return JSON.stringify(out);
}

// ---------- meminfo ----------

function meminfo() {
  const { out } = adb(["shell", "dumpsys", "meminfo", PKG]);
  const grab = (re) => {
    const m = out.match(re);
    return m ? m[1].trim() : null;
  };
  return {
    raw: out.split("\n").filter((l) => /TOTAL (PSS|RSS|SWAP)|Native Heap|App Summary/.test(l)).slice(0, 12),
    pss: grab(/TOTAL PSS:\s*([\d,]+)/),
    rss: grab(/TOTAL RSS:\s*([\d,]+)/),
  };
}

// ---------- main ----------

function argValue(flag) {
  const i = process.argv.indexOf(flag);
  return i >= 0 ? process.argv[i + 1] : null;
}

async function main() {
  if (process.argv.includes("--self-test")) return selfTest();

  const apk = argValue("--apk") ?? DEFAULT_APK;
  if (!existsSync(apk)) throw new Error(`APK not found: ${apk} (build it with: ANDROID_HOME=$HOME/Library/Android/sdk npm run android:apk)`);

  // 1. adb devices, cleanly: exactly one authorized USB handset, no serials.
  const devices = parseAdbDevices(adbRaw(["devices"]));
  const usb = singleUsbDevice(devices);
  if (!usb.ok) {
    console.error("fold-qat-qualify: " + usb.reason);
    return 2;
  }
  console.log(`device: ${usb.serial} (adb -d)`);
  const installed = adb(["shell", "pm", "path", PKG], { allowFail: true });
  console.log(installed.out.includes(PKG) ? "package present: " + PKG : "package not installed yet; install -r will install it");

  // 2. In-place update only. This script never runs `adb uninstall`.
  const install = adb(["install", "-r", apk]);
  if (!/Success/.test(install.out)) throw new Error("adb install -r did not report Success: " + install.out.trim());
  console.log("installed in place: " + apk);

  const radios = radioCommands();
  let cdp = null;
  const results = [];
  try {
    // 3. offline posture for the whole qualification run
    for (const args of radios.offline) adb(args);
    console.log("radios: airplane mode ON, Wi-Fi OFF (restored in finally)");

    // app launch + WebView devtools endpoint for org.vestrum.desk's exact PID
    adb(["shell", "am", "start", "-W", "-n", COMPONENT], { allowFail: true });
    let pid = "";
    for (let i = 0; i < 20; i++) {
      const r = adb(["shell", "pidof", PKG], { allowFail: true });
      pid = r.out.trim().split(/\s+/)[0] || "";
      if (/^\d+$/.test(pid)) break;
      await new Promise((r) => setTimeout(r, 250));
    }
    if (!/^\d+$/.test(pid)) throw new Error("could not resolve PID for " + PKG);
    adb(["forward", `tcp:${CDP_PORT}`, `localabstract:webview_devtools_remote_${pid}`]);
    const target = await cdpTarget();
    cdp = new Cdp(target.webSocketDebuggerUrl);
    await cdp.ready;
    await cdp.call("Runtime.enable");
    let href = "";
    for (let i = 0; i < 40; i++) {
      href = String(await cdp.evaluate("location.href"));
      if (href.startsWith(APP_ORIGIN_ON_DEVICE)) break;
      await new Promise((r) => setTimeout(r, 250));
    }
    if (!href.startsWith(APP_ORIGIN_ON_DEVICE)) throw new Error("app page is not on the loopback origin: " + href);

    // staged models must include both pinned files before we load anything
    const staged = JSON.parse(await cdp.evaluate("window.vestrumAndroid.listModels()"));
    for (const e of ENGINES) {
      const s = staged.find((m) => m.name === e.name);
      if (!s) throw new Error(`staged model missing: ${e.name} — stage it in Download/Vestrum and grant the folder in the app`);
      if (!s.pinned || s.size !== e.bytes) throw new Error(`staged ${e.name} is not pinned-size (${s.size} != ${e.bytes})`);
    }
    console.log("staged pinned models present: " + ENGINES.map((e) => e.name).join(", "));

    for (const engine of ENGINES) {
      console.log(`\n=== engine ${engine.key} (${engine.name}) ===`);
      const memBefore = meminfo();
      // Wait if boot auto-reload is currently loading a model.
      const wait0 = Date.now();
      for (;;) {
        const cur = JSON.parse(await cdp.evaluate("window.vestrumAndroid.engineState()"));
        if (cur.state !== "loading") break;
        if (Date.now() - wait0 > LOAD_TIMEOUT_MS) throw new Error("boot reload timed out: " + JSON.stringify(cur));
        await new Promise((r) => setTimeout(r, 1000));
      }
      const curState = JSON.parse(await cdp.evaluate("window.vestrumAndroid.engineState()"));
      let state = curState;
      if (!(curState.state === "ready" && curState.file === engine.name)) {
        const sel = JSON.parse(await cdp.evaluate(`window.vestrumAndroid.selectModel(${JSON.stringify(engine.name)})`));
        if (!sel.started) throw new Error("selectModel refused: " + JSON.stringify(sel));
        const t0 = Date.now();
        for (;;) {
          state = JSON.parse(await cdp.evaluate("window.vestrumAndroid.engineState()"));
          if (state.state === "ready" || state.state === "error") break;
          if (Date.now() - t0 > LOAD_TIMEOUT_MS) throw new Error("engine load timed out: " + JSON.stringify(state));
          await new Promise((r) => setTimeout(r, 2000));
        }
      }
      if (state.state !== "ready") throw new Error(`engine ${engine.key} failed to load: ${state.error}`);
      const identity = JSON.parse(await cdp.evaluate("window.vestrumAndroid.engineIdentity()"));
      if (identity.model !== engine.modelId || identity.sha256 !== engine.sha256)
        throw new Error(`engine identity mismatch: got ${JSON.stringify(identity)}, expected ${engine.modelId}`);
      console.log(`loaded: ${state.model} backend=${state.backend} load_ms=${state.load_ms}`);
      const memReady = meminfo();

      const nonce = makeNonce();
      const ref = "QAT-" + randomBytes(2).toString("hex").toUpperCase();
      const payload = {
        engine: { key: engine.key, modelId: engine.modelId, sha256: engine.sha256 },
        nonce,
        ref,
        askTimeoutMs: ASK_TIMEOUT_MS,
        fixtures: {
          receipt: fixtureEml("receipt", { nonce, ref }),
          notice1: fixtureEml("notice1", { nonce, ref }),
          notice2: fixtureEml("notice2", { nonce, ref }),
        },
      };
      const suiteJson = await cdp.evaluate(`(${pageSuite.toString()})(${JSON.stringify(payload)})`);
      const suite = JSON.parse(suiteJson);
      suite.memBefore = memBefore;
      suite.memReady = memReady;
      suite.memAfter = meminfo();
      results.push(suite);
      for (const c of suite.checks)
        console.log(`  ${c.pass ? "ok  " : "FAIL"} ${c.name} :: ${JSON.stringify({ status: c.status, answer: c.answer, citations: c.citations, ms: c.ms, finish_reason: c.finish_reason, reason: c.reason, error: c.error }).slice(0, 220)}`);
      if (suite.modelsStatus !== 200 || suite.verifiedModel !== engine.modelId)
        console.log(`  FAIL models :: status=${suite.modelsStatus} verified=${suite.verifiedModel}`);
      console.log(`  meminfo PSS ready=${suite.memReady.pss} after=${suite.memAfter.pss}`);
    }
  } finally {
    // ALWAYS restore the handset: airplane mode off, Wi-Fi on.
    for (const args of radios.restore) {
      try { adb(args); } catch (e) { console.error("restore step failed:", args.join(" "), String(e.message || e).slice(0, 120)); }
    }
    console.log("radios restored: airplane mode OFF, Wi-Fi ON");
    try { adb(["forward", "--remove", `tcp:${CDP_PORT}`]); } catch {}
    if (cdp) cdp.close();
  }

  // report
  let failed = 0;
  for (const suite of results) {
    for (const c of suite.checks) if (!c.pass) failed++;
    if (suite.modelsStatus !== 200 || suite.verifiedModel !== suite.modelId) failed++;
  }
  console.log("\n==== summary ====");
  for (const suite of results) {
    const line = suite.checks.map((c) => `${c.name}:${c.pass ? "pass" : "FAIL"}`).join(" ");
    console.log(`${suite.engine}: models:${suite.modelsStatus === 200 && suite.verifiedModel === suite.modelId ? "pass" : "FAIL"} ${line}`);
  }
  if (failed > 0) {
    console.error(`fold-qat-qualify: FAIL — ${failed} check(s) failed`);
    return 1;
  }
  console.log("fold-qat-qualify: OK — both engines passed nonce, citation-open, abstention and conflict checks offline");
  return 0;
}

// ---------- self-test (no adb, no device) ----------

function selfTest() {
  let failed = 0;
  const t = (name, cond, detail = "") => {
    console.log(`${cond ? "ok  " : "FAIL"} ${name}${detail ? " :: " + detail : ""}`);
    if (!cond) failed++;
  };

  // adb devices parsing
  t("devices: single usb ok", singleUsbDevice(parseAdbDevices("List of devices attached\nSM-F976B\tdevice\n")).ok);
  t("devices: emulator only refused", !singleUsbDevice(parseAdbDevices("List of devices attached\nemulator-5554\tdevice\n")).ok);
  t("devices: unauthorized refused", !singleUsbDevice(parseAdbDevices("List of devices attached\nSM-F976B\tunauthorized\n")).ok);
  t("devices: two usb refused", !singleUsbDevice(parseAdbDevices("List of devices attached\nA\tdevice\nB\tdevice\n")).ok);
  t("devices: none refused", !singleUsbDevice(parseAdbDevices("List of devices attached\n")).ok);

  // nonce + fixtures
  const nonce = makeNonce();
  t("nonce format", /^ZQ[0-9A-F]{8}$/.test(nonce) && /[A-Z]/.test(nonce), nonce);
  const ref = "QAT-" + randomBytes(2).toString("hex").toUpperCase();
  for (const kind of ["receipt", "notice1", "notice2"]) {
    const eml = fixtureEml(kind, { nonce, ref });
    t(`fixture ${kind}`, eml.includes("Message-ID:") && eml.includes("\r\n\r\n") && eml.length > 100);
  }
  t("receipt carries nonce", fixtureEml("receipt", { nonce, ref }).includes(`Code: ${nonce}`));
  t("conflict pair disagrees", fixtureEml("notice1", { nonce, ref }).includes("Departure: 08:00 CET") && fixtureEml("notice2", { nonce, ref }).includes("Departure: 09:30 CET"));

  // radio posture: restore must always turn airplane off and Wi-Fi on
  const radios = radioCommands();
  const restoreFlat = radios.restore.map((a) => a.join(" ")).join("\n");
  t("restore airplane off", /airplane-mode disable/.test(restoreFlat));
  t("restore wifi on", /svc wifi enable/.test(restoreFlat));
  t("offline posture set", /airplane-mode enable/.test(radios.offline.map((a) => a.join(" ")).join("\n")) && /svc wifi disable/.test(radios.offline.map((a) => a.join(" ")).join("\n")));

  // the script must never uninstall (comments stripped before the check)
  const src = readFileSync(fileURLToPath(import.meta.url), "utf8");
  const codeOnly = src.replace(/\/\*[\s\S]*?\*\//g, "").replace(/\/\/[^\n]*/g, "");
  t("never uninstalls", !/\buninstall\b/.test(codeOnly));

  // pinned engines mirror PinnedManifest.kt
  const kt = readFileSync(path.join(ROOT, "android/app/src/main/java/org/vestrum/desk/engine/PinnedManifest.kt"), "utf8");
  for (const e of ENGINES) {
    t(`manifest pin ${e.name}`, kt.includes(`"${e.name}"`) && kt.includes(`${e.bytes}L`) && kt.includes(e.sha256));
    t(`model id ${e.format}`, e.modelId === `${e.format}/${e.name}@sha256:${e.sha256}`);
  }

  // optional: run the synthetic fixtures through the real Rust core (built
  // WASM) with an ideal scripted engine, when the build output is present.
  const wasm = path.join(ROOT, "src/generated/vestrum_core_bg.wasm");
  if (existsSync(wasm)) {
    const run = spawnSync(process.execPath, ["--input-type=module", "-e", `
      import init, { Desk } from ${JSON.stringify(path.join(ROOT, "src/generated/vestrum_core.js"))};
      import { readFileSync } from "node:fs";
      await init({ module_or_path: readFileSync(${JSON.stringify(wasm)}) });
      const nonce = ${JSON.stringify(nonce)}, ref = ${JSON.stringify(ref)};
      const eml = (kind) => ${fixtureEml.toString()}(kind, { nonce, ref });
      const pin = ${JSON.stringify({ model: ENGINES[1].modelId, sha256: ENGINES[1].sha256 })};
      const d = new Desk();
      d.splash_set_engine_pin(JSON.stringify(pin));
      const enc = new TextEncoder();
      const ingestReviewed = (text) => { d.ingest(enc.encode(text), false, false); for (const s of JSON.parse(d.overview()).sources) d.review(s.id, true); };
      const fake = (prepared, obj) => { const p = JSON.parse(prepared); return JSON.stringify({ model: p.model, choices: [{ index: 0, message: { role: "assistant", content: JSON.stringify(obj) }, finish_reason: "stop" }] }); };
      const ask = (q, fn) => { const prepared = d.splash_prepare(q, "default"); const p = JSON.parse(prepared); const res = JSON.parse(d.splash_commit(prepared, fake(prepared, fn(p)))); return { p, res }; };
      const out = [];
      ingestReviewed(eml("receipt"));
      let r = ask("what code is on record?", (p) => { const e = p.excerpts.find((x) => x.text.includes(nonce)); return { status: "answered", answer: nonce, citations: [e.index], reason: "verbatim" }; });
      const cit = r.res.citations[0]; const resolved = JSON.parse(d.resolve(JSON.stringify(cit.locator)));
      out.push(["nonce answered", r.res.status === "answered" && r.res.answer === nonce]);
      out.push(["citation opens", resolved.span.text === cit.text && resolved.body.includes(resolved.span.text)]);
      d.restore('{"version":1,"sources":[]}');
      ingestReviewed(eml("receipt"));
      r = ask("which platform does the crossing use?", () => ({ status: "abstain", answer: null, citations: [], reason: "absent" }));
      out.push(["abstain", r.res.status === "abstain" && r.res.answer == null]);
      d.restore('{"version":1,"sources":[]}');
      ingestReviewed(eml("notice1")); ingestReviewed(eml("notice2"));
      r = ask("departure?", (p) => { const deps = p.excerpts.filter((x) => /Departure: \\d/.test(x.text)); return { status: "ambiguous", answer: null, citations: deps.map((x) => x.index), reason: "disagree" }; });
      out.push(["conflict ambiguous", r.res.status === "ambiguous" && r.res.citations.length >= 2]);
      let bad = 0;
      for (const [name, ok] of out) { console.log((ok ? "ok   " : "FAIL ") + "wasm " + name); if (!ok) bad++; }
      process.exitCode = bad ? 1 : 0;
    `], { encoding: "utf8" });
    if (run.error) throw run.error;
    process.stdout.write(run.stdout);
    if (run.status !== 0) failed++;
  } else {
    console.log("note: src/generated/vestrum_core_bg.wasm not built; skipping WASM fixture replay (run npm run build first)");
  }

  if (failed > 0) {
    console.error(`self-test: FAIL (${failed})`);
    return 1;
  }
  console.log("self-test: OK");
  return 0;
}

try {
  process.exitCode = await main();
} catch (error) {
  process.stderr.write(`fold-qat-qualify: ${error.message || error}\n`);
  process.exitCode = 2;
}
