// Visual review driver for the chat landing (synthetic data only).
// Captures the required states at desktop, handset (390x844) and fold
// unfolded widths into the destination directory given as argv[2]
// (default review/chat-landing/shots), and writes a small metrics JSON.
// States: landing, typing, drawer, tier sheet, waiting prefill, verified
// answer (mocked loopback engine), streaming, unsupported disclosures.
import { chromium } from "@playwright/test";
import { mkdir, writeFile } from "node:fs/promises";

const dest = process.argv[2] ?? "review/chat-landing/shots";
const APP = "http://127.0.0.1:4173";
const SPLASH = "http://127.0.0.1:8000";
const MODEL = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";
await mkdir(dest, { recursive: true });

const VIEWS = [
  ["desktop", 1280, 800],
  ["handset", 390, 844],
  ["fold-unfolded", 1104, 884], // Galaxy Z Fold inner display 2208x1768 @320dpi -> 1104x884 CSS
];

const CORS = {
  "Access-Control-Allow-Origin": APP,
  "Access-Control-Allow-Headers": "content-type",
  "Access-Control-Allow-Methods": "GET, HEAD, POST, OPTIONS",
};
const modelsBody = JSON.stringify({ object: "list", data: [{ id: MODEL, object: "model" }] });
function chatBody(content) {
  return JSON.stringify({
    id: "chatcmpl-mock",
    object: "chat.completion",
    created: 0,
    model: MODEL,
    choices: [{ index: 0, message: { role: "assistant", content }, finish_reason: "stop" }],
    usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 },
  });
}
// Deterministic oracle: find the excerpt in the posted prompt that contains
// the needle and answer with a verbatim quote citing that excerpt number.
function oracle(postData, needle, answer) {
  const body = JSON.parse(postData);
  const user = body.messages[1].content;
  const parts = user.split(/^\[(\d+)\] /m);
  for (let i = 1; i + 1 < parts.length; i += 2) {
    if (parts[i + 1].includes(answer))
      return JSON.stringify({ status: "answered", answer, citations: [Number(parts[i])], reason: "mock oracle" });
  }
  return JSON.stringify({ status: "abstain", answer: null, citations: [], reason: "not found" });
}

// Mock the on-device engine: SSE stream for stream:true, plain completion else.
async function mockEngine(page, { stream = true, delayMs = 0 } = {}) {
  const posts = [];
  await page.route(SPLASH + "/**", async (route) => {
    const req = route.request();
    if (req.method() === "OPTIONS")
      return route.fulfill({ status: 204, headers: CORS, body: "" });
    if (req.url() === SPLASH + "/v1/models")
      return route.fulfill({ status: 200, contentType: "application/json", headers: CORS, body: modelsBody });
    if (req.url() === SPLASH + "/v1/chat/completions") {
      const post = req.postData() ?? "";
      posts.push(post);
      const body = JSON.parse(post);
      const content = oracle(post, "revised departure", "Your revised departure is 12 December at 09:40.");
      if (body.stream === true && stream) {
        // Real transport streaming: several SSE chunks, then [DONE].
        const parts = [content.slice(0, 40), content.slice(40, 90), content.slice(90)];
        let out = "";
        for (const p of parts)
          out += "data: " + JSON.stringify({
            id: "c", object: "chat.completion.chunk", created: 0, model: MODEL,
            choices: [{ index: 0, delta: { content: p }, finish_reason: null }],
          }) + "\n\n";
        out += "data: " + JSON.stringify({
          id: "c", object: "chat.completion.chunk", created: 0, model: MODEL,
          choices: [{ index: 0, delta: {}, finish_reason: "stop" }],
        }) + "\n\n";
        out += "data: [DONE]\n\n";
        if (delayMs) await new Promise((r) => setTimeout(r, delayMs));
        return route.fulfill({ status: 200, contentType: "text/event-stream", headers: CORS, body: out });
      }
      if (body.stream === true && !stream)
        return route.fulfill({
          status: 500, contentType: "application/json", headers: CORS,
          body: JSON.stringify({ error: { message: "engine error: streaming is not supported" } }),
        });
      if (delayMs) await new Promise((r) => setTimeout(r, delayMs));
      return route.fulfill({ status: 200, contentType: "application/json", headers: CORS, body: chatBody(content) });
    }
    return route.fulfill({ status: 404, contentType: "application/json", body: '{"error":{"message":"not found"}}' });
  });
  return posts;
}

const report = [];
const browser = await chromium.launch();
try {
  for (const [name, w, h] of VIEWS) {
    const page = await browser.newPage({ viewport: { width: w, height: h } });
    const errors = [];
    page.on("pageerror", (e) => errors.push(String(e)));
    page.on("console", (e) => {
      if (e.type() === "error" && !/Failed to load resource|net::ERR/.test(e.text())) errors.push(e.text());
    });
    await mockEngine(page);
    await page.goto(APP + "/");
    await page.getByRole("heading", { name: /Vestrum/ }).first().waitFor({ timeout: 20000 });
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: `${dest}/${name}-1-landing.png` });

    // typing in the composer
    const box = page.getByRole("textbox", { name: "Message Vestrum" });
    await box.click();
    await box.fill("When is the revised departure?");
    await page.screenshot({ path: `${dest}/${name}-2-typing.png` });

    // drawer open (draft preserved)
    await page.getByRole("button", { name: "Open chat history and workspaces" }).click();
    await page.getByRole("dialog", { name: "Chat history and workspaces" }).waitFor();
    await page.screenshot({ path: `${dest}/${name}-3-drawer.png` });
    // close via Escape -> same draft
    await page.keyboard.press("Escape");
    await page.waitForTimeout(120);
    const draftAfter = await box.inputValue();
    await page.screenshot({ path: `${dest}/${name}-4-after-drawer.png` });

    // tier sheet
    await page.getByRole("button", { name: /Local/ }).click();
    await page.getByRole("dialog", { name: "Inference settings" }).waitFor();
    await page.getByRole("button", { name: /EU cloud/ }).click();
    await page.screenshot({ path: `${dest}/${name}-5-tier.png` });
    await page.keyboard.press("Escape");

    // send -> waiting prefill, then streaming, then verified reveal
    await page.getByRole("button", { name: "Send message" }).click();
    await page.getByText("Vestrum est …").waitFor({ timeout: 8000 });
    await page.screenshot({ path: `${dest}/${name}-6-prefill.png` });
    await page.locator(".turn.phase-verified").waitFor({ timeout: 20000 });
    await page.waitForTimeout(250);
    await page.screenshot({ path: `${dest}/${name}-7-verified.png` });

    // plus menu + unsupported disclosure (image import)
    await page.getByRole("button", { name: /Attach/ }).click();
    await page.screenshot({ path: `${dest}/${name}-8-plus.png` });
    await page.locator('input[aria-label="Choose photos"]').setInputFiles({
      name: "photo.jpg", mimeType: "image/jpeg", buffer: Buffer.from([0xff, 0xd8, 0xff, 0xd9]),
    });
    await page.getByText(/can’t become evidence/).waitFor({ timeout: 8000 });
    await page.screenshot({ path: `${dest}/${name}-9-unsupported.png` });

    // effort menu
    await page.getByRole("button", { name: /Effort:/ }).click();
    await page.screenshot({ path: `${dest}/${name}-10-effort.png` });
    await page.keyboard.press("Escape");

    // mic unsupported state in a plain browser profile without the API is
    // environment-dependent; capture whatever state shows.
    await page.getByRole("button", { name: /Dictate/ }).click();
    await page.waitForTimeout(400);
    await page.screenshot({ path: `${dest}/${name}-11-mic.png` });

    // geometry gate: no horizontal overflow, 44px touch targets on the bar
    const metrics = await page.evaluate(() => ({
      viewport: [innerWidth, innerHeight],
      scrollWidth: document.documentElement.scrollWidth,
      drawerBtn: (() => { const r = document.querySelector(".drawerBtn")?.getBoundingClientRect(); return r ? [Math.round(r.width), Math.round(r.height)] : null; })(),
      tierBtn: (() => { const r = document.querySelector(".topbar .tier")?.getBoundingClientRect(); return r ? [Math.round(r.width), Math.round(r.height)] : null; })(),
      composerBottom: (() => { const r = document.querySelector(".composer")?.getBoundingClientRect(); return r ? Math.round(r.bottom) : null; })(),
      vh: getComputedStyle(document.documentElement).getPropertyValue("--vvh"),
      ime: getComputedStyle(document.documentElement).getPropertyValue("--ime"),
      fonts: document.fonts.check("16px Spectral"),
    }));
    report.push({ view: name, metrics, draftAfterDrawer: draftAfter, errors });
    await page.close();
  }
  // buffered (non-streaming) engine variant at handset width: verified reveal only
  const page = await browser.newPage({ viewport: { width: 390, height: 844 } });
  await mockEngine(page, { stream: false });
  await page.goto(APP + "/");
  await page.getByRole("heading", { name: /Vestrum/ }).first().waitFor({ timeout: 20000 });
  await page.getByRole("textbox", { name: "Message Vestrum" }).fill("When is the revised departure?");
  await page.getByRole("button", { name: "Send message" }).click();
  await page.locator(".turn.phase-verified").waitFor({ timeout: 20000 });
  await page.getByText(/single request · verified reveal/).waitFor();
  await page.screenshot({ path: `${dest}/handset-12-buffered-verified.png` });
  await page.close();
} finally {
  await browser.close();
  await writeFile(dest + "/../metrics.json", JSON.stringify(report, null, 2));
}
console.log(JSON.stringify(report.map((r) => ({ view: r.view, metrics: r.metrics, draftAfterDrawer: r.draftAfterDrawer, errors: r.errors })), null, 2));
