// Strict LIVE acceptance for Splash on-device inference.
//
//   npm run splash:accept
//
// This command only passes against the real resident runtime on this Mac:
//   - the Splash service at the fixed loopback address must be up and must
//     serve exactly unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL (wrong model or a
//     stopped service FAIL the command),
//   - a real browser route through the app must produce an answer generated
//     by that model for a fresh random nonce embedded in imported synthetic
//     mail (a canned/mocked engine cannot know the nonce), with a citation
//     that opens the actual original with the validated highlight,
//   - every browser request must stay on loopback, carry the allowed origin,
//     never follow a redirect, and every engine call must return 200,
//   - with the engine unreachable (simulated stop), the app must degrade to
//     deterministic search/inspection with no inference.
// Deterministic mocked tests live separately in tests/e2e/splash-mock.spec.ts.
import { spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { fileURLToPath } from "node:url";
import path from "node:path";
import { chromium } from "@playwright/test";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
// Fixed production values. The SPLASH_ACCEPT_BASE / SPLASH_ACCEPT_MODEL env
// overrides exist ONLY so a reviewer can prove the negative cases (service
// stopped, wrong model) without touching the real runtime; unset, they are
// exactly the fixed loopback address and resident model.
const SPLASH = process.env.SPLASH_ACCEPT_BASE ?? "http://127.0.0.1:8000";
const APP = "http://127.0.0.1:4173";
const MODEL = process.env.SPLASH_ACCEPT_MODEL ?? "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";
const TIMEOUT_MS = 180000;

const failures = [];
function fail(msg) {
  failures.push(msg);
  console.error("FAIL:", msg);
}
function ok(msg) {
  console.log("ok:", msg);
}
async function getJson(url, ms = 8000) {
  const ac = new AbortController();
  const t = setTimeout(() => ac.abort(), ms);
  try {
    const res = await fetch(url, { signal: ac.signal, redirect: "error" });
    const text = await res.text();
    let json = null;
    try { json = JSON.parse(text); } catch {}
    return { status: res.status, headers: res.headers, json, text };
  } finally {
    clearTimeout(t);
  }
}

async function verifyRuntime() {
  // 1. The service must be running and serving the exact model.
  let models;
  try {
    models = await getJson(SPLASH + "/v1/models");
  } catch (e) {
    fail("Splash service at " + SPLASH + " is not reachable (" + String(e).slice(0, 120) + "). Start it offline first.");
    return report();
  }
  if (models.status !== 200) fail("GET /v1/models returned HTTP " + models.status);
  const ids = (models.json?.data ?? []).map((m) => m.id);
  if (!ids.includes(MODEL)) fail("Splash is not serving the required model. Served: " + JSON.stringify(ids));
  else ok("Splash serves exactly the required model: " + MODEL + " (all ids: " + JSON.stringify(ids) + ")");
  if ((models.headers.get("server") || "").toLowerCase() !== "splash")
    fail("Expected Server: Splash header, got " + models.headers.get("server"));

  // 2. The server itself rejects a wrong model id (identity enforcement).
  try {
    const wrong = await fetch(SPLASH + "/v1/chat/completions", {
      method: "POST",
      headers: { "content-type": "application/json" },
      redirect: "error",
      body: JSON.stringify({ model: "definitely/not-the-model", messages: [{ role: "user", content: "hi" }], max_tokens: 4 }),
      signal: AbortSignal.timeout(8000),
    });
    if (wrong.status === 404) ok("wrong model id is rejected by the runtime (HTTP 404 model_not_found)");
    else fail("wrong model id was NOT rejected (HTTP " + wrong.status + ") — the runtime does not enforce model identity");
  } catch (e) {
    fail("wrong-model probe failed: " + String(e).slice(0, 120));
  }

}

const stopped = process.argv.includes("--stopped");
async function main() {
  if (new URL(SPLASH).hostname !== "127.0.0.1") throw new Error("Acceptance requires IPv4 loopback");
  if (stopped) {
    if (SPLASH !== "http://127.0.0.1:8000") throw new Error("Stopped probe requires the actual product address");
    try {
      await getJson(SPLASH + "/v1/models");
      throw new Error("Stop the owned Splash process before the stopped test");
    } catch (error) {
      if (error.cause?.code !== "ECONNREFUSED") throw error;
      ok("Confirmed real Splash port refuses connections");
    }
  } else {
    await verifyRuntime();
  }
  // 3. The app must be served on the allowed loopback origin.
  let app = null;
  try { app = await getJson(APP + "/", 5000); } catch {}
  let ownedPreview = null;
  if (!app || app.status !== 200) {
    ok("preview not running; starting our own on " + APP);
    ownedPreview = spawn("npm", ["run", "preview"], { cwd: ROOT, stdio: "ignore" });
    for (let i = 0; i < 40; i++) {
      await new Promise((r) => setTimeout(r, 500));
      try { app = await getJson(APP + "/", 2000); if (app.status === 200) break; } catch {}
    }
    if (!app || app.status !== 200) fail("could not reach the app at " + APP);
  } else {
    ok("app already served at " + APP + " (reused, not owned)");
  }

  // 4. Real browser route with a fresh nonce only the live model can return.
  const nonce = randomBytes(8).toString("hex");
  const eml = [
    "From: Probe Desk <probe@example.test>",
    "To: Robin <robin@example.test>",
    "Date: Sun, 06 Dec 2026 12:00:00 +0100",
    "Message-ID: <probe-" + nonce + "@example.test>",
    "Subject: Probe confirmation " + nonce,
    'Content-Type: text/plain; charset="utf-8"',
    "MIME-Version: 1.0",
    "",
    "Dear Robin,",
    "",
    "Your confirmation code is " + nonce + ".",
    "",
    "Probe Desk",
    "",
  ].join("\r\n");

  const browser = await chromium.launch();
  try {
    const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
    const page = await context.newPage();
    const requests = [];
    const engineResponses = [];
    page.on("request", (r) =>
      requests.push({
        method: r.method(),
        url: r.url(),
        origin: r.headers()["origin"] ?? null,
        redirectedFrom: r.redirectedFrom()?.url() ?? null,
      }),
    );
    page.on("response", async (res) => {
      const u = res.url();
      if (u.startsWith(SPLASH + "/")) {
        let body = null;
        try { body = await res.json(); } catch {}
        engineResponses.push({
          url: u,
          status: res.status(),
          acao: res.headers()["access-control-allow-origin"] ?? null,
          body,
        });
      }
    });
    const pageErrors = [];
    page.on("pageerror", (e) => pageErrors.push(String(e)));

    // Synthetic fixture boot only (?fixture=sample); the bundled public
    // archive is never loaded here.
    await page.goto(APP + "/?fixture=sample");
    await page.getByRole("heading", { name: "Vestrum (Latin)" }).waitFor({ timeout: 20000 });

    // Import the synthetic probe mail and review it (normal user flow).
    await page.getByRole("button", { name: "Open chat history and workspaces" }).click();
    await page.getByRole("dialog", { name: "Chat history and workspaces" }).getByRole("button", { name: "Vault", exact: true }).click();
    await page.getByLabel("Import mail").setInputFiles({
      name: "probe-" + nonce + ".eml",
      mimeType: "message/rfc822",
      buffer: Buffer.from(eml, "utf8"),
    });
    await page.getByRole("status").waitFor({ timeout: 10000 });
    const status1 = await page.getByRole("status").textContent();
    if (!/1 new source/.test(status1)) fail("probe import status unexpected: " + status1);
    await page.getByRole("button", { name: "Open chat history and workspaces" }).click();
    await page.getByRole("dialog", { name: "Chat history and workspaces" }).getByRole("button", { name: "Knowledge", exact: true }).click();
    await page.getByRole("button", { name: /Awaiting review \(1\)/ }).click();
    await page.getByRole("button", { name: /Probe confirmation/ }).click();
    await page.getByRole("button", { name: "Include in answers" }).click();
    await page.getByRole("button", { name: "Show reviewed sources" }).click();

    // Ask the on-device engine through the browser route.
    await page.getByRole("button", { name: "Ask", exact: true }).click();
    if (stopped) {
      await waitForStatus(page, "unavailable", 15000);
      await page.getByRole("textbox", { name: "Ask the on-device engine" }).fill("What is the confirmation code?");
      await page.getByRole("button", { name: "Ask engine", exact: true }).click();
      await page.getByRole("alert").waitFor();
      if (await page.locator(".splashAnswer").count()) fail("unexpected model answer");
      await page.getByRole("button", {name: "Passages", exact: true}).click();
      await page.getByRole("textbox", {name: "Search passages"}).fill(nonce);
      await page.locator(".sourceRow.excerpt").first().click();
      const quote = await page.locator("dialog mark").innerText();
      if (!quote.includes(nonce)) fail("Imported original did not open on its exact passage");
      if (requests.some(r => ![APP, SPLASH].includes(new URL(r.url).origin))) fail("Unexpected network destination");
      await context.close();
      if (failures.length) throw new Error(failures.join(" | "));
      ok("Imported mail remains searchable and its citation opens with the real process stopped");
      return;
    }
    // The status line shows a clean human-readable "Ready" state (never the
    // runtime name, address or hash); the exact pinned model identity is
    // verified strictly through its data-model attribute.
    await waitForStatus(page, "Ready", 15000);
    const statusModel = await page.locator(".splashStatus").first().getAttribute("data-model");
    if (statusModel !== MODEL)
      fail("engine status data-model is " + JSON.stringify(statusModel) + ", expected the exact pinned " + MODEL);
    else ok("engine status shows Ready with the exact pinned model in data-model: " + MODEL);
    await page.getByRole("textbox", { name: "Ask the on-device engine" }).fill("What is the confirmation code?");
    await page.getByRole("button", { name: "Ask engine", exact: true }).click();
    const panel = page.locator(".splashResult");
    await panel.waitFor({ timeout: 90000 });
    const panelText = (await panel.textContent()).replace(/\s+/g, " ");
    if (!/answered/.test(panelText)) fail("engine result was not 'answered': " + panelText.slice(0, 300));
    else ok("engine answered through the browser route");
    const answer = await page.locator(".splashResult .splashAnswer").textContent().catch(() => "");
    if (!answer.includes(nonce)) fail("answer does not contain the fresh nonce " + nonce + " (got " + answer + ") — not a live model reply");
    else ok("live model reply contains the fresh random nonce (" + answer.trim() + ")");
    // The result panel's visible text stays clean; its exact model identity
    // is verified strictly through data-model on the panel.
    const panelModel = await page.locator(".splashResult").getAttribute("data-model");
    if (panelModel !== MODEL)
      fail("result panel data-model is " + JSON.stringify(panelModel) + ", expected the exact pinned " + MODEL);
    else ok("result panel carries the exact pinned model in data-model: " + MODEL);
    const cites = await page.locator(".splashResult .reqCite").count();
    if (cites < 1) fail("answered result carries no citation");
    await page.locator(".splashResult .reqCite").first().click();
    await page.locator("dialog mark").waitFor({ timeout: 10000 });
    const mark = await page.locator("dialog mark").textContent();
    if (!mark.includes(nonce) || !mark.includes("confirmation code"))
      fail("citation did not open the original with the nonce highlight: " + mark);
    else ok("citation opened the actual original with the validated highlight containing the nonce");
    await page.keyboard.press("Escape");

    // Deterministic search still works alongside the engine.
    await page.getByRole("button", { name: "Passages", exact: true }).click();
    await page.getByRole("textbox", { name: "Search passages" }).fill("platform 11");
    await page.locator(".sourceRow.excerpt").first().waitFor({ timeout: 10000 });
    ok("deterministic passage search works with the engine up");

    // Loopback / origin / redirect / response assertions.
    const http = requests.filter((r) => /^https?:/.test(r.url));
    const nonLoopback = http.filter(
      (r) => !/^http:\/\/(127\.0\.0\.1|\[::1\]|localhost):/.test(r.url),
    );
    if (nonLoopback.length) fail("non-loopback requests: " + JSON.stringify(nonLoopback.slice(0, 5)));
    else ok("all " + http.length + " http(s) browser requests are loopback-only");
    const engineReqs = requests.filter((r) => r.url.startsWith(SPLASH + "/"));
    // The runtime only answers CORS with Access-Control-Allow-Origin echoing
    // an allowed origin (4173/5173); any other browser origin gets 403.
    // So a 200 + ACAO==APP on every engine response proves the page's origin.
    const badAcao = engineResponses.filter((r) => r.status === 200 && r.acao !== APP);
    if (badAcao.length) fail("engine responses without Access-Control-Allow-Origin " + APP + ": " + JSON.stringify(badAcao.map((r) => r.url + " acao=" + r.acao)));
    else ok("all " + engineResponses.length + " engine responses were CORS-cleared for origin " + APP + " (" + engineReqs.length + " requests)");
    const redirected = requests.filter((r) => r.redirectedFrom);
    if (redirected.length) fail("redirected requests observed: " + JSON.stringify(redirected.slice(0, 3)));
    else ok("no redirect was ever followed");
    const badEngineRes = engineResponses.filter((r) => r.status !== 200);
    if (badEngineRes.length) fail("engine responses not 200: " + JSON.stringify(badEngineRes.map((r) => r.url + ":" + r.status)));
    const chatRes = engineResponses.filter((r) => r.url.includes("/v1/chat/completions"));
    for (const r of chatRes) {
      const b = r.body;
      if (!b || b.model !== MODEL) fail("chat response model mismatch: " + JSON.stringify(b?.model));
      if (!b?.choices?.[0]?.message?.content) fail("chat response has no content");
      if (!(b?.usage?.total_tokens > 0)) fail("chat response has no usage tokens — not a real completion");
    }
    if (!chatRes.length) fail("Missing actual browser completion response");
    if (chatRes.length >= 1) ok("chat completion response verified (model, content, usage) — " + chatRes.length + " call(s)");
    if (pageErrors.length) fail("page errors: " + pageErrors.join(" | "));

    // 5. Stopped-engine behavior (simulated; the real service is untouched).
    await context.route(SPLASH + "/**", (route) => route.abort());
    await page.reload();
    await page.getByRole("heading", { name: "Vestrum (Latin)" }).waitFor({ timeout: 20000 });
    await page.getByRole("button", { name: "Open chat history and workspaces" }).click();
    await page.getByRole("dialog", { name: "Chat history and workspaces" }).getByRole("button", { name: "Knowledge", exact: true }).click();
    await page.getByRole("button", { name: "Ask", exact: true }).click();
    await waitForStatus(page, "unavailable", 15000);
    ok("stopped engine shows unavailable");
    await page.getByRole("textbox", { name: "Ask the on-device engine" }).fill("What is the confirmation code?");
    await page.getByRole("button", { name: "Ask engine", exact: true }).click();
    await page.getByRole("alert").waitFor({ timeout: 15000 });
    const alert = await page.getByRole("alert").textContent();
    if (await page.locator(".splashResult.answered").count()) fail("inference happened while stopped");
    if (!/Engine request failed|timed out/.test(alert)) fail("stopped ask did not fail closed: " + alert);
    else ok("stopped ask fails closed, no answer asserted");
    await page.getByRole("button", { name: "Passages", exact: true }).click();
    await page.getByRole("textbox", { name: "Search passages" }).fill("platform 11");
    await page.locator(".sourceRow.excerpt").first().waitFor({ timeout: 10000 });
    ok("deterministic search and original inspection still work with the engine stopped");
    await context.unroute(SPLASH + "/**");
    await context.close();
  } finally {
    await browser.close();
    if (ownedPreview) ownedPreview.kill("SIGTERM");
  }
  return report();
}

async function waitForStatus(page, text, ms) {
  const deadline = Date.now() + ms;
  while (Date.now() < deadline) {
    const t = await page.locator(".splashStatus").first().textContent().catch(() => "");
    if (t && t.toLowerCase().includes(text.toLowerCase())) return t;
    await new Promise((r) => setTimeout(r, 250));
  }
  fail("engine status never showed " + JSON.stringify(text) + " within " + ms + "ms; last: " + (await page.locator(".splashStatus").first().textContent().catch(() => "(none)")));
  return null;
}

function report() {
  if (failures.length) {
    console.error("\nSPLASH ACCEPTANCE FAILED (" + failures.length + " failure(s))");
    for (const f of failures) console.error(" - " + f);
    process.exit(1);
  }
  console.log("\nSPLASH ACCEPTANCE PASSED: live " + MODEL + " on " + SPLASH + ", browser route, loopback-only, real citation, stopped behavior verified.");
  process.exit(0);
}

const globalTimeout = setTimeout(() => {
  console.error("SPLASH ACCEPTANCE FAILED: global timeout " + TIMEOUT_MS + "ms exceeded");
  process.exit(1);
}, TIMEOUT_MS);
globalTimeout.unref();

await main();
clearTimeout(globalTimeout);
