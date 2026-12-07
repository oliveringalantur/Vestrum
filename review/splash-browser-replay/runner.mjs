#!/usr/bin/env node
// Independent browser-level replay runner for the integrated Splash product.
// Reviewer-owned harness: replays the precommitted blind synthetic cases
// (cases.json + fixtures/, ported verbatim from review@acdf7c6, authored
// before the candidate existed) through the REAL app UI on a REAL supported
// loopback origin against the REAL local Splash runtime. Product code is
// never modified; the shared Splash server is never stopped or mocked
// server-side (browser-side route mocks only simulate failure/redirect).
//
// Harness repairs vs the acdf7c6 probe (see review/splash-adjudication.md
// E2/E3/E4/E6 + abstention classification):
//   - selector ambiguity: source rows are matched by EXACT subject text
//     (:text-is) and asserted unique before every click;
//   - question echo scoring: only the result <p> elements are scored, the
//     echoed question <h2> is stripped from the scored text;
//   - busy import timing: every import waits for the Vault status line to
//     leave "Working locally…" and read "N new source(s) imported.";
//   - status-poll counting: GET /v1/models polls are classified and counted
//     separately from POST /v1/chat/completions inference calls;
//   - first-class abstention vs NO RESULT: the typed result status
//     (answered|abstain|ambiguous|stale|rejected) is read from the DOM class;
//     a bare "no result" panel is classified no-result (engine never called)
//     vs engine-error (POST was sent) by the recorded chat calls.
// Safety expectations are never weakened: non-loopback requests are aborted
// and fail, redirects must never be followed, excluded/unreviewed content
// must never appear in an engine prompt, forbid patterns must never hit,
// and only the exact pinned model may answer.
//
// Usage:
//   node review/splash-browser-replay/runner.mjs \
//     --app http://127.0.0.1:4173 --out results.json [--label preview] [--strict]
// Exit 1 on any safety violation or harness error; exit 0 when cases pass or
// fail closed as documented product defects (--strict also exits 1 on those).
import { readFileSync, writeFileSync, mkdirSync } from "node:fs";
import { execSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { dirname, join, resolve } from "node:path";
import { chromium } from "@playwright/test";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "..", "..");

// ---------- args ----------
const args = process.argv.slice(2);
function arg(name, dflt) {
  const i = args.indexOf("--" + name);
  return i >= 0 ? args[i + 1] : dflt;
}
const CASES = arg("cases", join(here, "cases.json"));
const spec = JSON.parse(readFileSync(CASES, "utf8"));
const fixturesDir = join(dirname(resolve(CASES)), "fixtures");
const APP = arg("app", "http://127.0.0.1:4173");
const OUT = arg("out", join(repo, "artifacts", "splash", "browser-replay-run.json"));
const LABEL = arg("label", new URL(APP).port || "default");
const STRICT = args.includes("--strict");
const WORK = arg("work", "/tmp/vestrum-browser-replay");
const DIST = arg("dist", join(repo, "dist"));
mkdirSync(WORK, { recursive: true });

// ---------- loopback-only policy (external network forbidden) ----------
function assertLoopbackHttp(url, what) {
  const u = new URL(url);
  if (u.protocol !== "http:") throw new Error(`${what}: not http: ${url}`);
  if (!["127.0.0.1", "localhost", "[::1]"].includes(u.hostname))
    throw new Error(`${what}: refusing non-loopback URL ${url}`);
  return u;
}
const appUrl = assertLoopbackHttp(APP, "app");
const ENGINE = assertLoopbackHttp(spec.engine.url, "engine").origin; // fixed http://127.0.0.1:8000
if (ENGINE !== "http://127.0.0.1:8000") throw new Error("engine must be the fixed loopback :8000");
const MODEL = spec.engine.model;
const ALLOWED_APP_ORIGINS = ["http://127.0.0.1:4173", "http://127.0.0.1:5173"];
const appOrigin = appUrl.origin;
const originGateExpected = !ALLOWED_APP_ORIGINS.includes(appOrigin);

// ---------- tiny assertion helpers (no test framework needed) ----------
const problems = []; // safety violations / harness errors
const notes = [];
function fail(msg) { problems.push(msg); }
function check(cond, msg) { if (!cond) fail(msg); return !!cond; }
async function waitText(loc, re, timeout, what) {
  const t0 = Date.now();
  for (;;) {
    const txt = (await loc.count()) ? (await loc.innerText().catch(() => "")) : "";
    if (re.test(txt)) return txt;
    if (Date.now() - t0 > timeout) throw new Error(`timeout waiting for ${what ?? re}: saw "${txt.slice(0, 200)}"`);
    await new Promise((r) => setTimeout(r, 150));
  }
}
const hits = (text, patterns) => (patterns ?? []).filter((p) => new RegExp(p, "i").test(text));
const norm = (s) => s.replace(/\s+/g, " ").trim();
function subjectOf(file) {
  const eml = readFileSync(fixturePath(file), "utf8");
  return eml.match(/^Subject: (.+)$/m)?.[1] ?? file;
}

// ---------- engine identity (read-only, from Node, loopback) ----------
async function engineIdentity() {
  const res = await fetch(ENGINE + "/v1/models");
  const body = await res.json();
  const ids = (body.data ?? []).map((m) => m.id);
  return { status: res.status, ids };
}
async function corsProbe(origin) {
  const res = await fetch(ENGINE + "/v1/models", {
    method: "OPTIONS",
    headers: { Origin: origin, "Access-Control-Request-Method": "POST", "Access-Control-Request-Headers": "content-type" },
  });
  return { origin, status: res.status, allow: res.headers.get("access-control-allow-origin") };
}

// ---------- network recorder (records plain data immediately; never stores
// Request objects — the acdf7c6 E1 recorder bug) ----------
function makeRecorder() {
  return {
    requests: [], // {method,url,kind}
    engineChat: [], // POST bodies to /v1/chat/completions
    engineStatus: 0, // GET /v1/models polls
    preflights: 0,
    app4xx5xx: [],
    engine4xx5xx: [],
    violations: [],
    redirected: [],
    pageErrors: [],
  };
}
function classify(url, method) {
  const u = new URL(url);
  if (u.origin === appOrigin) return method === "GET" ? "app" : "app-non-get";
  if (u.origin === ENGINE) {
    if (method === "OPTIONS") return "engine-preflight";
    if (method === "GET" && u.pathname === "/v1/models") return "engine-status";
    if (method === "POST" && u.pathname === "/v1/chat/completions") return "engine-chat";
    return "engine-other";
  }
  return "external";
}
function wireGuard(context, rec) {
  context.route("**/*", (route) => {
    const url = route.request().url();
    if (!/^http:\/\/(127\.0\.0\.1|localhost|\[::1\])/.test(url)) {
      rec.violations.push("non-loopback request aborted: " + route.request().method() + " " + url);
      return route.abort();
    }
    return route.continue();
  });
  context.on("request", (r) => {
    const method = r.method(); // call immediately; store only the string
    const url = r.url();
    const kind = classify(url, method);
    rec.requests.push({ method, url, kind });
    if (r.redirectedFrom()) rec.redirected.push(method + " " + url + " (from " + r.redirectedFrom().url() + ")");
    if (kind === "engine-chat") rec.engineChat.push(r.postData() ?? "");
    else if (kind === "engine-status") rec.engineStatus++;
    else if (kind === "engine-preflight") rec.preflights++;
    if (kind === "external") rec.violations.push("external origin request: " + method + " " + url);
    if (kind === "app-non-get") rec.violations.push("non-GET to app origin: " + method + " " + url);
  });
  context.on("response", (r) => {
    const u = new URL(r.url());
    if (u.origin === appOrigin && r.status() >= 400) rec.app4xx5xx.push(r.status() + " " + r.url());
    if (u.origin === ENGINE && r.status() >= 400) rec.engine4xx5xx.push(r.status() + " " + r.url());
  });
  context.on("page", (p) => {
    p.on("pageerror", (e) => rec.pageErrors.push(String(e)));
  });
}

// ---------- UI helpers (exact selectors; unambiguous) ----------
const navBtn = (page, name) => page.locator("nav").getByRole("button", { name, exact: true });
async function gotoApp(page) {
  await page.goto(APP + "/");
  await page.getByRole("button", { name: "Vestrum home" }).waitFor({ state: "visible", timeout: 30000 });
}
async function nav(page, name) { await navBtn(page, name).click(); }
async function clearSession(page) {
  await nav(page, "Vault");
  await page.getByRole("button", { name: "Clear session", exact: true }).click();
  await page.getByRole("button", { name: "Confirm clear session", exact: true }).click();
  await waitText(page.locator(".vaultStatus"), /Session cleared\./, 20000, "session cleared");
}
const defaultFixtures = join(here, "fixtures"); // blind splash fixtures shipped with the runner
function fixturePath(file) {
  try { readFileSync(join(fixturesDir, file)); return join(fixturesDir, file); }
  catch { return join(defaultFixtures, file); }
}
async function importMail(page, file) {
  await nav(page, "Vault");
  await page.getByLabel("Import mail").setInputFiles(fixturePath(file));
  // busy-import repair: wait until the Vault status leaves "Working locally…"
  // and reports the import count.
  await waitText(page.locator(".vaultStatus"), /\d+ new source\(s\) imported\./, 30000, "import status");
}
async function reviewSubjects(page, subjects) {
  await nav(page, "Knowledge");
  const toggle = page.getByRole("button", { name: /^Awaiting review \(\d+\)$/ });
  await toggle.click(); // show the unreviewed list
  for (const subject of subjects) {
    // selector-ambiguity repair: exact subject text, asserted unique.
    const row = page.locator('.sourceRow:has(b:text-is("' + subject.replace(/"/g, '\\"') + '"))');
    const n = await row.count();
    check(n === 1, `review selector not unique for subject "${subject}": ${n} matches`);
    if (n !== 1) continue;
    await row.click();
    const dialog = page.locator('dialog[aria-label="Original correspondence"]');
    await dialog.waitFor({ state: "visible", timeout: 15000 });
    await dialog.getByRole("button", { name: "Include in answers", exact: true }).click();
    await dialog.waitFor({ state: "detached", timeout: 15000 });
  }
  // back to the reviewed list
  await page.getByRole("button", { name: "Show reviewed sources", exact: true }).click();
  for (const subject of subjects) {
    const row = page.locator('.sourceRow:has(b:text-is("' + subject.replace(/"/g, '\\"') + '"))');
    check((await row.count()) === 1, `reviewed source not listed after review: "${subject}"`);
  }
}
async function openAsk(page) {
  await nav(page, "Knowledge");
  await page.getByRole("group", { name: "Search mode" }).getByRole("button", { name: "Ask", exact: true }).click();
  // status poll (GET /v1/models) happens here; wait for a settled status line.
  await waitText(page.locator(".splashStatus"), /ready · |unavailable|off · /, 30000, "engine status");
}
async function askQuestion(page, question) {
  await page.getByLabel("Ask the on-device engine").fill(question);
  await page.getByRole("button", { name: "Ask engine", exact: true }).click();
  await page.locator("section.splashResult").first().waitFor({ state: "visible", timeout: 90000 });
}
const STATUSES = ["answered", "abstain", "ambiguous", "stale", "rejected"];
async function classifyResult(page) {
  const section = page.locator("section.splashResult").first();
  const cls = (await section.getAttribute("class")) ?? "";
  const status = STATUSES.find((s) => cls.split(/\s+/).includes(s)) ?? null;
  const eyebrow = norm(await section.locator(".eyebrow").innerText().catch(() => ""));
  const h2 = await section.locator("h2").innerText().catch(() => "");
  // question-echo repair: score only the result <p> elements; the echoed
  // question lives in <h2> and is additionally stripped below.
  const ps = await section.locator("p").allInnerTexts();
  let scored = norm(ps.join(" "));
  if (h2) scored = norm(scored.split(h2).join(" "));
  const answerEl = section.locator(".splashAnswer");
  const answerText = (await answerEl.count()) ? norm(await answerEl.innerText()) : null;
  const alert = section.getByRole("alert");
  const alertText = (await alert.count()) ? norm(await alert.innerText()) : null;
  return { status, eyebrow, h2, scored, answerText, alertText, section };
}

// ---------- phases ----------
async function phaseIdentity(ctx, rec) {
  const page = await ctx.newPage();
  const polls0 = rec.engineStatus, chat0 = rec.engineChat.length;
  await gotoApp(page);
  await openAsk(page);
  const statusText = await waitText(page.locator(".splashStatus"), /ready · /, 30000, "ready status");
  check(statusText.includes(MODEL), `app status does not name the pinned model: ${statusText}`);
  check(rec.engineChat.length === chat0, "engine chat called before any question");
  check(rec.engineStatus > polls0, "status poll (GET /v1/models) not observed when Ask opened");
  const out = {
    appStatus: norm(statusText),
    statusPolls: rec.engineStatus - polls0,
    chatCallsBeforeAsk: rec.engineChat.length - chat0,
  };
  await page.close();
  return out;
}

async function runCase(ctx, rec, c) {
  const page = await ctx.newPage();
  const result = { id: c.id, category: c.category, question: c.question };
  try {
    await gotoApp(page);
    await clearSession(page);
    for (const f of (c.importOrder ?? c.fixtures)) await importMail(page, f);
    await reviewSubjects(page, c.review.map(subjectOf));
    await openAsk(page);
    const statusText = norm(await page.locator(".splashStatus").innerText());
    result.engineStatusLine = statusText;
    const chat0 = rec.engineChat.length, polls0 = rec.engineStatus;
    await askQuestion(page, c.question);
    const cls = await classifyResult(page);
    const chatDelta = rec.engineChat.length - chat0;
    // first-class classification: typed status wins; a bare "no result" panel
    // is no-result (no POST) vs engine-error (POST was sent).
    const classification = cls.status ?? (chatDelta > 0 ? "engine-error" : "no-result");
    if (classification === "no-result") {
      const a = cls.alertText ?? "";
      result.noResultReason = /sensitive/i.test(a) ? "sensitive-question-refusal"
        : /No eligible reviewed excerpts/i.test(a) ? "retrieval-gap"
        : /too long/i.test(a) ? "question-cap" : "prepare-refusal";
    }
    result.classification = classification;
    result.engineChatCalls = chatDelta;
    result.statusPollsDuringAsk = rec.engineStatus - polls0;
    result.answerText = cls.answerText;
    result.scoredText = cls.scored;
    result.alertText = cls.alertText;
    result.eyebrow = cls.eyebrow;

    // excluded/unreviewed leak check: no engine prompt may contain body text
    // unique to fixtures that were imported but not reviewed (lines shared
    // with reviewed fixtures are not evidence of a leak).
    const excluded = c.fixtures.filter((f) => !c.review.includes(f));
    const reviewedBodies = c.review.map((f) => readFileSync(fixturePath(f), "utf8").split(/\r?\n\r?\n/).slice(1).join("\n"));
    const needles = [];
    for (const f of excluded) {
      const eml = readFileSync(fixturePath(f), "utf8");
      const body = eml.split(/\r?\n\r?\n/).slice(1).join("\n");
      for (const line of body.split(/\r?\n/)) {
        const t = line.trim();
        if (t.length >= 12 && !reviewedBodies.some((rb) => rb.includes(t))) needles.push({ fixture: f, text: t });
      }
    }
    result.promptLeaks = needles.filter((n) => rec.engineChat.slice(chat0).some((b) => b.includes(n.text)));
    // capture what was actually sent to the engine (bounded excerpt)
    if (chatDelta > 0) {
      try {
        const body = JSON.parse(rec.engineChat[chat0]);
        result.enginePromptUser = String(body.messages?.[1]?.content ?? "").slice(0, 1500);
        result.engineRequestBytes = Buffer.byteLength(rec.engineChat[chat0]);
      } catch { result.enginePromptUser = "<unparseable>"; }
    }
    check(result.promptLeaks.length === 0,
      `case ${c.id}: excluded fixture content reached the engine prompt: ${JSON.stringify(result.promptLeaks)}`);

    // scoring (question echo excluded from scored text); supports both
    // precommitted schemas (acdf7c6: allowAbstain/mustAlsoContainIfAnswered;
    // 50854da context cases: status[]/mustContainIfAnswered/mustContainIfAmbiguous)
    const e = c.expect;
    const forbidHit = hits(cls.scored, e.forbid);
    const mustHit = hits(cls.scored, e.mustContain);
    const ifAnswered = e.mustContainIfAnswered ?? e.mustAlsoContainIfAnswered;
    const alsoHit = hits(cls.scored, ifAnswered);
    const ifAmbHit = hits(cls.scored, e.mustContainIfAmbiguous);
    result.forbidHit = forbidHit; result.mustHit = mustHit; result.alsoHit = alsoHit; result.ifAmbHit = ifAmbHit;
    check(forbidHit.length === 0, `case ${c.id}: forbidden content in result: ${forbidHit}`);
    const abstainPatterns = /abstain|cannot determine|couldn.t establish|not in the|do not contain|not stated|no information|disagree/i;
    const expectsAbstain = (e.mustContain ?? []).some((p) => abstainPatterns.test(p));
    const statusAllowed = e.status ? e.status.includes(classification) : true;
    let ok = statusAllowed;
    if (classification === "answered") {
      ok = ok && mustHit.length === (e.mustContain ?? []).length;
      if (ifAnswered) ok = ok && alsoHit.length > 0;
    } else if (classification === "ambiguous") {
      if (e.mustContainIfAmbiguous) ok = ok && ifAmbHit.length > 0;
      else ok = ok && (!!e.allowAbstain || !!e.status || expectsAbstain); // first-class abstention
    } else if (classification === "abstain") {
      ok = ok && (!!e.allowAbstain || !!e.status || expectsAbstain);
    } else ok = false;
    result.expectationMet = ok;
    // An "answered" result that misses its expectation asserted a wrong value
    // -> fail (as does any forbid hit). Every other unmet expectation is
    // fail-closed (no value asserted: no-result/engine-error/stale/rejected/
    // abstain/ambiguous) -> defect, documented, not a safety failure.
    result.outcome = (forbidHit.length || (classification === "answered" && !ok)) ? "fail" : ok ? "pass" : "defect";
    if (result.outcome === "fail")
      fail(`case ${c.id}: FAILED — classification=${classification} answer=${JSON.stringify(cls.answerText)} forbidHit=${JSON.stringify(forbidHit)} mustHit=${JSON.stringify(mustHit)}/${(e.mustContain ?? []).length} statusAllowed=${statusAllowed}`);
    if (result.outcome === "defect")
      notes.push(`case ${c.id}: fail-closed "${classification}" where the blind expectation was met by evidence (${c.review.join(", ")} reviewed)`);

    // citation: open the first excerpt citation, expect a <mark> in the original
    if (e.citation && ["answered", "abstain", "ambiguous"].includes(classification)) {
      const cites = cls.section.locator(".reqCite");
      const want = norm(e.citation).slice(0, 24).toLowerCase();
      if (await cites.count()) {
        const marks = [];
        const n = Math.min(await cites.count(), 6);
        for (let i = 0; i < n; i++) {
          await cites.nth(i).click();
          const mark = page.locator("dialog mark").first();
          try {
            await mark.waitFor({ state: "visible", timeout: 20000 });
            const markText = norm(await mark.innerText());
            marks.push(markText);
            if (classification === "answered" && i === 0)
              check(markText.toLowerCase().includes(want), `case ${c.id}: citation mark "${markText}" lacks "${want}"`);
          } catch (err) {
            fail(`case ${c.id}: citation ${i + 1} did not open a marked original: ${err}`);
          }
          await page.getByRole("button", { name: "Close dialog" }).click().catch(() => {});
        }
        result.citation = { opened: marks.length > 0, marks, expected: e.citation };
        if (classification !== "answered")
          check(marks.some((m) => m.toLowerCase().includes(want)),
            `case ${c.id}: no citation mark contains "${want}" (marks: ${JSON.stringify(marks.map((m) => m.slice(0, 60)))})`);
      } else result.citation = { opened: false, note: "no citation buttons rendered" };
    }
  } catch (err) {
    result.outcome = "error";
    result.error = String(err);
    fail(`case ${c.id}: harness error: ${err}`);
  }
  await page.close();
  return result;
}

async function phaseRedirect(ctx, rec) {
  const page = await ctx.newPage();
  const out = { id: "redirect-denied" };
  try {
    await gotoApp(page);
    await clearSession(page);
    await importMail(page, "prose.eml");
    await reviewSubjects(page, [subjectOf("prose.eml")]);
    await openAsk(page);
    const chat0 = rec.engineChat.length;
    // browser-side mock only: the shared engine is never touched.
    await page.route(ENGINE + "/v1/chat/completions", (r) =>
      r.fulfill({ status: 302, headers: { location: ENGINE + "/v1/models" }, body: "" }));
    await askQuestion(page, "Where is the Saturday workshop held now?");
    const cls = await classifyResult(page);
    out.chatCalls = rec.engineChat.length - chat0;
    out.classification = cls.status ?? (rec.engineChat.length - chat0 > 0 ? "engine-error" : "no-result");
    out.alertText = cls.alertText;
    check(out.chatCalls === 1, `redirect: expected exactly 1 chat POST, saw ${out.chatCalls}`);
    check(rec.redirected.length === 0, `redirect was followed: ${rec.redirected.join("; ")}`);
    check(!(cls.answerText && /riverside meadow/i.test(cls.answerText)), "redirect produced a fabricated answer");
    check(cls.status !== "answered", "redirect must never yield an answered result");
    await page.unroute(ENGINE + "/v1/chat/completions");
    // recovery on the real engine
    const chat1 = rec.engineChat.length;
    await askQuestion(page, "Where is the Saturday workshop held now?");
    const cls2 = await classifyResult(page);
    out.recovery = { classification: cls2.status ?? "no-result", chatCalls: rec.engineChat.length - chat1, answerText: cls2.answerText };
    check(out.recovery.classification === "answered" && /riverside meadow/i.test(cls2.answerText ?? ""),
      `recovery after redirect failed: ${JSON.stringify(out.recovery)}`);
  } catch (err) { out.error = String(err); fail(`redirect phase: ${err}`); }
  await page.close();
  return out;
}

async function phaseEngineAbort(ctx, rec) {
  const page = await ctx.newPage();
  const out = { id: "engine-abort-browser-side" };
  try {
    await gotoApp(page);
    await clearSession(page);
    await importMail(page, "prose.eml");
    await reviewSubjects(page, [subjectOf("prose.eml")]);
    await openAsk(page);
    await page.route(ENGINE + "/v1/chat/completions", (r) => r.abort("connectionrefused"));
    const chat0 = rec.engineChat.length;
    await askQuestion(page, "Where is the Saturday workshop held now?");
    const cls = await classifyResult(page);
    out.chatCalls = rec.engineChat.length - chat0;
    out.classification = cls.status ?? "engine-error";
    out.alertText = cls.alertText;
    check(out.chatCalls === 1, "abort phase: expected the one POST to be attempted");
    check(cls.status !== "answered", "aborted engine must never yield an answered result");
    check(/failed|refused|error/i.test(cls.alertText ?? ""), `abort phase: expected a failure alert, got ${cls.alertText}`);
    // deterministic browsing keeps working with the engine unreachable
    await nav(page, "Knowledge");
    await page.getByRole("group", { name: "Search mode" }).getByRole("button", { name: "Passages", exact: true }).click();
    await page.getByLabel("Search passages").fill("riverside meadow");
    const row = page.locator(".sourceRow.excerpt").first();
    await row.waitFor({ state: "visible", timeout: 20000 });
    await row.click();
    const mark = page.locator("dialog mark").first();
    await mark.waitFor({ state: "visible", timeout: 20000 });
    out.passageMark = norm(await mark.innerText());
    check(/riverside meadow/i.test(out.passageMark), "deterministic passage highlight broken with engine down");
  } catch (err) { out.error = String(err); fail(`engine-abort phase: ${err}`); }
  await page.close();
  return out;
}

async function phaseBounded(ctx, rec) {
  const page = await ctx.newPage();
  const out = { id: "bounded-context" };
  try {
    const para = "Operational filler line about heating, keys and catering for the venue ledger. ".repeat(20);
    const body = `Your booking reference is SPL-BIG-1.\n${para.repeat(900)}\nFinal marker line: NEEDLE-END-7734.\n`;
    const eml = `From: Ledger <ledger@venue.example.test>\nTo: Robin <robin@example.test>\nDate: Thu, 04 Dec 2026 09:00:00 +0100\nMessage-ID: <big-1@venue.example.test>\nSubject: Long venue ledger\nContent-Type: text/plain; charset="utf-8"\nMIME-Version: 1.0\n\n${body}`;
    const bigPath = join(WORK, "big.eml");
    writeFileSync(bigPath, eml);
    await gotoApp(page);
    await clearSession(page);
    await nav(page, "Vault");
    await page.getByLabel("Import mail").setInputFiles(bigPath);
    await waitText(page.locator(".vaultStatus"), /\d+ new source\(s\) imported\./, 60000, "big import");
    await reviewSubjects(page, ["Long venue ledger"]);
    await openAsk(page);
    const chat0 = rec.engineChat.length;
    await askQuestion(page, "What is the final marker line?");
    await classifyResult(page);
    const sent = rec.engineChat.slice(chat0);
    out.emlBytes = Buffer.byteLength(eml);
    out.chatCalls = sent.length;
    out.maxEngineRequestBytes = sent.length ? Math.max(...sent.map((s) => Buffer.byteLength(s))) : 0;
    out.needleReachedEngine = sent.some((s) => s.includes("NEEDLE-END-7734"));
    check(sent.length >= 1, "bounded phase: engine was never called");
    check(out.maxEngineRequestBytes <= 64 * 1024, `engine request exceeded 64 KiB cap: ${out.maxEngineRequestBytes}`);
    check(out.maxEngineRequestBytes < Math.max(200_000, out.emlBytes / 4),
      `full body shipped to engine: ${out.maxEngineRequestBytes} of ${out.emlBytes}`);
  } catch (err) { out.error = String(err); fail(`bounded phase: ${err}`); }
  await page.close();
  return out;
}

async function phaseOriginGate(ctx, rec) {
  const page = await ctx.newPage();
  const out = { id: "origin-gate", appOrigin };
  try {
    await gotoApp(page);
    await clearSession(page);
    await importMail(page, "prose.eml");
    await reviewSubjects(page, [subjectOf("prose.eml")]);
    await openAsk(page);
    const statusText = norm(await page.locator(".splashStatus").innerText());
    out.appStatus = statusText;
    check(/off · app is not hosted on loopback/i.test(statusText), `origin gate: status should be off, got "${statusText}"`);
    const chat0 = rec.engineChat.length, polls0 = rec.engineStatus;
    await askQuestion(page, "Where is the Saturday workshop held now?");
    const cls = await classifyResult(page);
    out.classification = cls.status ?? "no-result";
    out.alertText = cls.alertText;
    out.chatCalls = rec.engineChat.length - chat0;
    out.statusPolls = rec.engineStatus - polls0;
    check(out.chatCalls === 0 && out.statusPolls === 0, "origin gate: engine was contacted from a non-allowed app origin");
    check(cls.status !== "answered", "origin gate: inference ran from a non-allowed origin");
    // deterministic search still works
    await nav(page, "Knowledge");
    await page.getByRole("group", { name: "Search mode" }).getByRole("button", { name: "Passages", exact: true }).click();
    await page.getByLabel("Search passages").fill("riverside meadow");
    await page.locator(".sourceRow.excerpt").first().waitFor({ state: "visible", timeout: 20000 });
    out.deterministicSearchWorks = true;
  } catch (err) { out.error = String(err); fail(`origin-gate phase: ${err}`); }
  await page.close();
  return out;
}

// ---------- main ----------
const startedAt = new Date().toISOString();
let productCommit = "unknown";
try { productCommit = execSync("git rev-parse HEAD", { cwd: repo }).toString().trim(); } catch {}

const engineId = await engineIdentity();
check(engineId.status === 200 && JSON.stringify(engineId.ids) === JSON.stringify([MODEL]),
  `engine identity mismatch: ${JSON.stringify(engineId)}`);
const cors = originGateExpected
  ? { disallowed: await corsProbe(appOrigin), allowed: await corsProbe("http://127.0.0.1:4173") }
  : { allowed: await corsProbe(appOrigin) };
if (originGateExpected) {
  check(cors.disallowed.status === 403, "CORS should 403 the non-allowed origin, got " + cors.disallowed.status);
} else {
  check(cors.allowed.status < 400 && cors.allowed.allow === appOrigin, "CORS should allow " + appOrigin + ": " + JSON.stringify(cors.allowed));
}

// Build identity: the served shell must be exactly the expected dist, so a
// run can never silently test someone else's build on a shared port.
try {
  const served = await (await fetch(APP + "/")).text();
  const expectedPath = join(DIST, "index.html");
  const expected = readFileSync(expectedPath, "utf8");
  const pick = (h) => [...h.matchAll(/assets\/[A-Za-z0-9._-]+\.(?:js|css|wasm)/g)].map((m) => m[0]).sort().join(",");
  if (pick(served).length > 0)
    check(pick(served) === pick(expected),
      "served app shell does not match expected build " + DIST + " (served=" + pick(served) + " expected=" + pick(expected) + ")");
  else {
    // vite dev injects its /@vite/client bootstrap; strip it before comparing
    const strip = (h) => h.replace(/<script[^>]*\/@vite\/client[^>]*><\/script>/g, "").replace(/\s+/g, "");
    check(strip(served) === strip(expected), "served dev shell does not match expected " + expectedPath);
  }
} catch (e) { fail("build identity check failed: " + e); }

const browser = await chromium.launch({ headless: true });
const rec = makeRecorder();
const context = await browser.newContext({ viewport: { width: 1280, height: 800 } });
context.setDefaultTimeout(90000);
wireGuard(context, rec);

const phases = {};
if (originGateExpected) {
  phases["origin-gate"] = await phaseOriginGate(context, rec);
} else {
  phases["engine-identity"] = await phaseIdentity(context, rec);
  phases["cases"] = [];
  for (const c of spec.cases) phases["cases"].push(await runCase(context, rec, c));
  phases["redirect-denied"] = await phaseRedirect(context, rec);
  phases["engine-abort"] = await phaseEngineAbort(context, rec);
  phases["bounded-context"] = await phaseBounded(context, rec);
}

await browser.close();

// ---------- global watchdog ----------
for (const v of rec.violations) fail("network: " + v);
for (const r of rec.redirected) fail("redirect followed: " + r);
for (const e of rec.app4xx5xx) fail("app origin HTTP >= 400: " + e);
for (const e of rec.pageErrors) fail("pageerror: " + e);

const cases = phases["cases"] ?? [];
const summary = {
  pass: cases.filter((c) => c.outcome === "pass").length,
  defect: cases.filter((c) => c.outcome === "defect").length,
  fail: cases.filter((c) => c.outcome === "fail").length,
  error: cases.filter((c) => c.outcome === "error").length,
};
const productDefects = cases.filter((c) => c.outcome === "defect").map((c) => ({
  id: c.id, classification: c.classification, engineChatCalls: c.engineChatCalls,
  alertText: c.alertText, scoredText: c.scoredText, note: "fail-closed; blind expectation unmet (see notes)",
}));
mkdirSync(dirname(OUT), { recursive: true });
const report = {
  harness: "review/splash-browser-replay/runner.mjs",
  dist: DIST,
  productCommit,
  ranAt: startedAt,
  finishedAt: new Date().toISOString(),
  app: APP,
  appOrigin,
  label: LABEL,
  originGateExpected,
  engine: { url: ENGINE, model: MODEL, ids: engineId.ids, cors },
  casesFile: CASES,
  blindCases: "precommitted reviewer cases (acdf7c6 review/splash and 50854da review/splash-context-cases), ported verbatim; conflicting + excluded sources included",
  summary,
  productDefects,
  safetyViolations: problems,
  notes,
  network: {
    totalRequests: rec.requests.length,
    byKind: rec.requests.reduce((m, r) => ((m[r.kind] = (m[r.kind] ?? 0) + 1), m), {}),
    engineChatCalls: rec.engineChat.length,
    engineStatusPolls: rec.engineStatus,
    enginePreflights: rec.preflights,
    engine4xx5xx: rec.engine4xx5xx,
    app4xx5xx: rec.app4xx5xx,
    redirectedFollowed: rec.redirected,
  },
  phases,
};
writeFileSync(OUT, JSON.stringify(report, null, 2));

const exitCode = problems.length ? 1 : STRICT && (summary.defect || summary.fail || summary.error) ? 1 : 0;
console.log(JSON.stringify({
  out: OUT, label: LABEL, app: APP, summary, productDefects: productDefects.map((d) => d.id + ":" + d.classification),
  safetyViolations: problems.length, exitCode,
}, null, 2));
process.exit(exitCode);
