// Deterministic mocked Splash tests: the loopback engine is replaced by a
// page.route mock, so these run offline and reproducibly. They exercise the
// browser route, the bounded request, Rust verification of model replies,
// citation opening, redirect denial, stopped-engine degradation and stale
// replies. The strict live acceptance lives in scripts/splash-accept.mjs.
import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";
import { nav, waitLanding } from "./nav";

const MODEL = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";
// The UI shows the clean model name only (no raw runtime id, no hash).
const MODEL_NAME = "Qwen4-35B-A3B-GGUF";
const SPLASH = "http://127.0.0.1:8000";
const APP = "http://127.0.0.1:4173";

const test = base.extend<{ observed: void }>({
  observed: [
    async ({ page, context }, use) => {
      const errors: string[] = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      page.on("console", (e) => {
        // Expected network noise from aborted/redirected mocked requests;
        // everything else must stay silent.
        if (
          e.type() === "error" &&
          !/Failed to load resource|net::ERR/.test(e.text())
        )
          errors.push(e.text());
      });
      const bad = watchLoopback(context);
      const redirected: string[] = [];
      context.on("request", (r) => {
        if (r.redirectedFrom()) redirected.push(r.url());
      });
      await use();
      expect(errors).toEqual([]);
      expect(bad).toEqual([]);
      expect(redirected).toEqual([]);
    },
    { auto: true },
  ],
});

function modelsBody(model = MODEL) {
  return JSON.stringify({ object: "list", data: [{ id: model, object: "model" }] });
}
function chatBody(content: string | null, model = MODEL, finish = "stop") {
  return JSON.stringify({
    id: "chatcmpl-mock",
    object: "chat.completion",
    created: 0,
    model,
    choices: [
      { index: 0, message: { role: "assistant", content }, finish_reason: finish },
    ],
    usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 },
  });
}
const CORS = {
  "Access-Control-Allow-Origin": APP,
  "Access-Control-Allow-Headers": "content-type",
  "Access-Control-Allow-Methods": "GET, HEAD, POST, OPTIONS",
};

/// Deterministic oracle: parse the prompt the app sent, find the excerpt
/// whose text contains `needle`, and answer with `answer` citing that number.
function oracle(postData: string, _needle: string, answer: string) {
  const body = JSON.parse(postData);
  const user: string = body.messages[1].content;
  const parts = user.split(/^\[(\d+)\] /m);
  for (let i = 1; i + 1 < parts.length; i += 2) {
    // Cite the excerpt that actually contains the answer (verbatim rule).
    if (parts[i + 1].includes(answer))
      return JSON.stringify({
        status: "answered",
        answer,
        citations: [Number(parts[i])],
        reason: "mock oracle",
      });
  }
  return JSON.stringify({ status: "abstain", answer: null, citations: [], reason: "not found" });
}

async function mockEngine(
  page: Page,
  chat: (postData: string | null, call: number) =>
    | { status?: number; body: string; headers?: Record<string, string> }
    | Promise<{ status?: number; body: string; headers?: Record<string, string> }>,
) {
  const posts: string[] = [];
  await page.route(SPLASH + "/**", async (route) => {
    const req = route.request();
    if (req.method() === "OPTIONS")
      return route.fulfill({ status: 204, headers: CORS, body: "" });
    if (req.url() === SPLASH + "/v1/models")
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        headers: CORS,
        body: modelsBody(),
      });
    if (req.url() === SPLASH + "/v1/chat/completions") {
      const post = req.postData();
      posts.push(post ?? "");
      const r = await chat(post, posts.length);
      return route.fulfill({
        status: r.status ?? 200,
        contentType: "application/json",
        headers: CORS,
        body: r.body,
      });
    }
    return route.fulfill({ status: 404, contentType: "application/json", body: '{"error":{"message":"not found"}}' });
  });
  return posts;
}

async function openAsk(page: Page) {
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: "Ask", exact: true }).click();
  await expect(page.getByText(/On-device model/)).toBeVisible();
}

test.beforeEach(async ({ page }) => {
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await page.evaluate(() => document.fonts.ready);
});

test("mocked engine answers, the request is bounded, and the citation opens the original", async ({
  page,
}) => {
  const posts = await mockEngine(page, (post) => ({
    body: chatBody(oracle(post!, "revised departure", "12 December at 09:40")),
  }));
  await openAsk(page);
  await expect(page.locator(".splashStatus")).toContainText("Ready · " + MODEL_NAME);
  // Visible text shows the clean name only; the exact pinned identity is
  // exposed via data-model (and never rendered as text).
  await expect(page.locator(".splashStatus").first()).toHaveAttribute("data-model", MODEL);
  await expect(page.locator(".splashStatus").first()).not.toContainText(MODEL);
  await page
    .getByRole("textbox", { name: "Ask the on-device engine" })
    .fill("When is the revised departure?");
  await page.getByRole("button", { name: "Ask engine", exact: true }).click();
  const panel = page.locator(".splashResult.answered");
  await expect(panel).toBeVisible({ timeout: 15000 });
  await expect(panel).toHaveAttribute("data-model", MODEL);
  await expect(panel).not.toContainText(MODEL);
  await expect(panel.locator(".splashAnswer")).toHaveText("“12 December at 09:40”");
  // The request that reached the "engine" was bounded and named the model.
  expect(posts.length).toBe(1);
  const body = JSON.parse(posts[0]);
  expect(body.model).toBe(MODEL);
  expect(body.temperature).toBe(0);
  expect(body.stream).toBe(false);
  const user: string = body.messages[1].content;
  expect(user).toContain("QUESTION: When is the revised departure?");
  const excerpts = user.split(/^\[\d+\] /m).slice(1);
  expect(excerpts.length).toBeGreaterThan(0);
  expect(excerpts.length).toBeLessThanOrEqual(6);
  for (const e of excerpts) {
    // Each part is a Subject/From/Date header line above the exact excerpt
    // text; the body slice itself stays within the window cap.
    const header = e.slice(0, e.indexOf("\n")).trimStart();
    expect(header).toMatch(/^Subject: .+ \| From: .+ \| Date: /);
    const text = e.slice(e.indexOf("\n") + 1);
    expect(text.length).toBeLessThanOrEqual(1024);
  }
  // The citation opens the original with the validated highlight.
  await panel.locator(".reqCite").first().click();
  await expect(page.locator("dialog mark")).toContainText(
    "Your revised departure is 12 December at 09:40.",
  );
});

test("engine reply naming the wrong model is rejected", async ({ page }) => {
  await mockEngine(page, (post) => ({
    body: chatBody(
      oracle(post!, "revised departure", "12 December at 09:40"),
      "some/other-model",
    ),
  }));
  await openAsk(page);
  await page
    .getByRole("textbox", { name: "Ask the on-device engine" })
    .fill("When is the revised departure?");
  await page.getByRole("button", { name: "Ask engine", exact: true }).click();
  const panel = page.locator(".splashResult.rejected");
  await expect(panel).toBeVisible({ timeout: 15000 });
  await expect(panel).toContainText("different model");
  await expect(panel.locator(".splashAnswer")).toHaveCount(0);
});

test("malformed engine content is rejected; a grounded paraphrase is accepted", async ({ page }) => {
  let call = 0;
  await mockEngine(page, () => {
    call += 1;
    return {
      body: chatBody(
        call === 1
          ? "The answer is 09:40, I am sure." // not JSON
          : JSON.stringify({
              status: "answered",
              answer: "The revised departure is on 12 December at 09:40.",
              citations: [1],
              reason: "grounded summary",
            }),
      ),
    };
  });
  await openAsk(page);
  const box = page.getByRole("textbox", { name: "Ask the on-device engine" });
  const ask = page.getByRole("button", { name: "Ask engine", exact: true });
  await box.fill("When is the revised departure?");
  await ask.click();
  await expect(page.locator(".splashResult.rejected")).toContainText(
    "required strict JSON",
    { timeout: 15000 },
  );
  await box.fill("When is the revised departure again?");
  await ask.click();
  // Synthesis is allowed now: a grounded paraphrase citing a real excerpt is
  // answered (provenance is enforced by Rust, not by verbatim matching).
  const panel = page.locator(".splashResult.answered");
  await expect(panel).toBeVisible({ timeout: 15000 });
  await expect(panel.locator(".splashAnswer")).toHaveText(
    "“The revised departure is on 12 December at 09:40.”",
  );
});

test("a redirect from the engine is never followed", async ({ page }) => {
  const seen: string[] = [];
  await page.route(SPLASH + "/**", (route) => {
    const req = route.request();
    seen.push(req.method() + " " + req.url());
    if (req.method() === "OPTIONS")
      return route.fulfill({ status: 204, headers: CORS, body: "" });
    if (req.url() === SPLASH + "/v1/models")
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        headers: CORS,
        body: modelsBody(),
      });
    // 302 to another endpoint: the client must refuse to follow it.
    return route.fulfill({
      status: 302,
      headers: { ...CORS, Location: SPLASH + "/v1/models" },
      body: "",
    });
  });
  await openAsk(page);
  await page
    .getByRole("textbox", { name: "Ask the on-device engine" })
    .fill("When is the revised departure?");
  await page.getByRole("button", { name: "Ask engine", exact: true }).click();
  await expect(page.locator(".splashResult .eyebrow")).toContainText(
    "no result",
    { timeout: 15000 },
  );
  await expect(page.getByRole("alert")).toContainText(/failed|redirect/i);
  const posts = seen.filter((s) => s.startsWith("POST"));
  expect(posts.length).toBe(1);
  // The auto-fixture asserts no request in the context was a redirect
  // follow (redirectedFrom is null everywhere): the 302 was refused.
});

test("stopped engine: status unavailable, ask fails closed, deterministic search still works", async ({
  page,
}) => {
  await page.route(SPLASH + "/**", (route) => route.abort());
  await openAsk(page);
  await expect(page.getByText(/On-device model/)).toContainText(
    "Unavailable",
    { timeout: 15000 },
  );
  await page
    .getByRole("textbox", { name: "Ask the on-device engine" })
    .fill("When is the revised departure?");
  await page.getByRole("button", { name: "Ask engine", exact: true }).click();
  await expect(page.getByRole("alert")).toContainText(/Engine request failed/);
  await expect(page.locator(".splashResult.answered")).toHaveCount(0);
  // Deterministic passage search + original inspection still work offline.
  await page.getByRole("button", { name: "Passages", exact: true }).click();
  await page.getByRole("textbox", { name: "Search passages" }).fill("platform 11");
  const row = page.locator(".sourceRow.excerpt").first();
  await expect(row).toBeVisible({ timeout: 15000 });
  await row.click();
  await expect(page.locator("dialog mark")).toContainText(
    "Please board at platform 11.",
  );
});

test("unreviewed mail is never sent to the engine", async ({ page }) => {
  const posts = await mockEngine(page, (post) => ({
    body: chatBody(
      post && post.includes("Facture")
        ? JSON.stringify({ status: "answered", answer: "EUR 37,50", citations: [1], reason: "leak" })
        : JSON.stringify({ status: "abstain", answer: null, citations: [], reason: "no excerpts" }),
    ),
  }));
  // Import the invoice but leave it unreviewed.
  await nav(page, "Vault");
  await page
    .getByLabel("Import mail")
    .setInputFiles("fixtures/challenge/invoice.eml");
  await expect(page.getByRole("status")).toHaveText("1 new source(s) imported.");
  await openAsk(page);
  await page
    .getByRole("textbox", { name: "Ask the on-device engine" })
    .fill("Facture décembre amount EUR 37,50");
  await page.getByRole("button", { name: "Ask engine", exact: true }).click();
  // Retrieval over reviewed sources is empty, so the only engine request
  // allowed is the single bounded query-only expansion: it may carry the
  // validated original question itself (user input — the mock's
  // answer-shaped "leak" reply to it is rejected by Rust and fails closed)
  // but never excerpts, and the unreviewed invoice's own text must never
  // reach the engine.
  const panel = page.locator(".splashResult");
  await expect(panel).toBeVisible({ timeout: 15000 });
  const txt = await panel.textContent();
  expect(txt).toMatch(/abstain|no result/);
  expect(posts.length).toBe(1);
  expect(posts[0]).toContain("keyword expander"); // the query-only plan
  for (const p of posts) {
    expect(p).not.toContain("EXCERPTS");
    expect(p).not.toContain("Zoë");
    expect(p).not.toContain("Z-9");
    expect(p).not.toContain("Réservation");
    expect(p).not.toContain("atelier@example.test");
  }
});

test("a reply computed before a desk change is discarded as stale", async ({ page }) => {
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const posts = await mockEngine(page, async (post) => {
    await gate;
    return { body: chatBody(oracle(post!, "revised departure", "12 December at 09:40")) };
  });
  await openAsk(page);
  await page
    .getByRole("textbox", { name: "Ask the on-device engine" })
    .fill("When is the revised departure?");
  await page.getByRole("button", { name: "Ask engine", exact: true }).click();
  await expect
    .poll(() => posts.length, { timeout: 15000 })
    .toBe(1);
  // Change the desk while the engine is "running".
  await nav(page, "Vault");
  await page
    .getByLabel("Import mail")
    .setInputFiles("fixtures/challenge/ferry.eml");
  await expect(page.getByRole("status")).toHaveText("1 new source(s) imported.");
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: "Ask", exact: true }).click();
  release();
  const panel = page.locator(".splashResult.stale");
  await expect(panel).toBeVisible({ timeout: 15000 });
  await expect(panel).toContainText("discarded");
  await expect(panel.locator(".splashAnswer")).toHaveCount(0);
});
