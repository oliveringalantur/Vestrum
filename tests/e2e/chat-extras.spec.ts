// Everyday-flow extras on the chat landing and Knowledge library, fully offline with a
// mocked loopback engine and the synthetic fixture pack only:
// starter prompt chips on the empty thread, one-tap Copy/Retry on verified turns,
// per-thread delete in the chat history drawer, and the instant client-side source
// filter (Sources and Awaiting review).
import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";
import { nav, openDrawer, waitLanding } from "./nav";

const MODEL = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";
const SPLASH = "http://127.0.0.1:8000";
const APP = "http://127.0.0.1:4173";

const test = base.extend<{ observed: void }>({
  observed: [
    async ({ page, context }, use) => {
      const errors: string[] = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      page.on("console", (e) => {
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

const CORS = {
  "Access-Control-Allow-Origin": APP,
  "Access-Control-Allow-Headers": "content-type",
  "Access-Control-Allow-Methods": "GET, HEAD, POST, OPTIONS",
};

const ANSWER = "Your revised departure is 12 December at 09:40.";

function modelsBody(model = MODEL) {
  return JSON.stringify({ object: "list", data: [{ id: model, object: "model" }] });
}
function chatBody(content: string, model = MODEL) {
  return JSON.stringify({
    id: "chatcmpl-mock",
    object: "chat.completion",
    created: 0,
    model,
    choices: [
      { index: 0, message: { role: "assistant", content }, finish_reason: "stop" },
    ],
    usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 },
  });
}

/** Oracle: cite the excerpt that actually contains the answer. */
function oracle(postData: string, answer: string) {
  const body = JSON.parse(postData);
  const user: string = body.messages[1].content;
  const parts = user.split(/^\[(\d+)\] /m);
  for (let i = 1; i + 1 < parts.length; i += 2) {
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

function sseStream(chunks: { content?: string; finish?: string | null }[]) {
  let out = "";
  for (const c of chunks)
    out +=
      "data: " +
      JSON.stringify({
        id: "c",
        object: "chat.completion.chunk",
        created: 0,
        model: MODEL,
        choices: [
          {
            index: 0,
            delta: c.content !== undefined ? { content: c.content } : {},
            finish_reason: c.finish ?? null,
          },
        ],
      }) +
      "\n\n";
  return out + "data: [DONE]\n\n";
}

/** Mock loopback engine; answers the query-only expansion plan with search terms and every
 * ask with the oracle. Returns the posted bodies. */
async function mockEngine(page: Page) {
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
      const post = req.postData() ?? "";
      posts.push(post);
      const body = JSON.parse(post);
      const content = post.includes("keyword expander")
        ? JSON.stringify({
            terms: ["departure", "rail", "chur", "platform", "booking", "revised"],
          })
        : oracle(post, ANSWER);
      if (body.stream === true) {
        const parts = [content.slice(0, 30), content.slice(30, 70), content.slice(70)];
        return route.fulfill({
          status: 200,
          contentType: "text/event-stream",
          headers: CORS,
          body: sseStream([
            ...parts.map((p) => ({ content: p, finish: null as string | null })),
            { content: undefined, finish: "stop" },
          ]),
        });
      }
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        headers: CORS,
        body: chatBody(content),
      });
    }
    return route.fulfill({ status: 404, contentType: "application/json", body: '{"error":{"message":"not found"}}' });
  });
  return posts;
}

async function send(page: Page, text: string) {
  await page.getByRole("textbox", { name: "Message Vestrum" }).fill(text);
  await page.getByRole("button", { name: "Send message" }).click();
}

test.beforeEach(async ({ page }) => {
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await page.evaluate(() => document.fonts.ready);
});

test("empty landing shows three subtle starter chips above the composer; tapping one sends it and hides them", async ({
  page,
}) => {
  await mockEngine(page);
  const chips = page.locator(".starterChips");
  await expect(chips).toBeVisible();
  for (const label of [
    "What's most important in my vault?",
    "Summarize my recent messages",
    "Any open requests?",
  ])
    await expect(
      chips.getByRole("button", { name: label, exact: true }),
    ).toBeVisible();
  // Geometry (runs at 1280x800 and 390x844): chips sit above the composer,
  // the dictionary entry stays the hero above the chips, no horizontal overflow.
  const chipsBox = (await chips.boundingBox())!;
  const composerBox = (await page.locator(".composer").boundingBox())!;
  expect(chipsBox.y + chipsBox.height).toBeLessThanOrEqual(composerBox.y + 1);
  const head = (
    await page
      .getByRole("heading", { name: "Vestrum (Latin)", exact: true })
      .boundingBox()
  )!;
  expect(head.y).toBeLessThan(chipsBox.y);
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
  ).toBe(true);
  // Tapping a chip sends it immediately through the normal send path.
  await chips
    .getByRole("button", { name: "Summarize my recent messages", exact: true })
    .click();
  await expect(page.locator(".chatTurns .userTurn")).toHaveText(
    "Summarize my recent messages",
  );
  // Chips disappear completely once the thread has a turn.
  await expect(chips).toHaveCount(0);
  await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
  await expect(page.locator(".verifiedAnswer")).toContainText("12 December at 09:40");
});

test("a verified answer turn offers Copy (clipboard + Copied feedback) and Retry (re-runs at current effort)", async ({
  page,
  context,
}) => {
  await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: APP });
  const posts = await mockEngine(page);
  await send(page, "When is the revised departure?");
  const turn = page.locator(".turn.phase-verified");
  await expect(turn).toBeVisible({ timeout: 15000 });
  const copyBtn = page.getByRole("button", { name: "Copy answer" });
  const retryBtn = page.getByRole("button", { name: "Retry answer" });
  await expect(copyBtn).toBeVisible();
  await expect(retryBtn).toBeVisible();
  // Copy puts the verified answer text on the clipboard and flashes "Copied".
  await expect(copyBtn).toHaveText("Copy");
  await copyBtn.click();
  await expect(copyBtn).toHaveText("Copied", { timeout: 3000 });
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(ANSWER);
  // "Copied" fades back after ~1.5s.
  await expect(copyBtn).toHaveText("Copy", { timeout: 4000 });
  // Retry re-runs the same question as a fresh turn at the thread's effort.
  const before = posts.length;
  await retryBtn.click();
  await expect(page.locator(".turn.phase-verified")).toHaveCount(2, { timeout: 15000 });
  expect(posts.length).toBe(before + 1);
  const asks = posts.map((p) => JSON.parse(p).messages[1].content);
  expect(asks[asks.length - 1]).toContain("QUESTION: When is the revised departure?");
  // Both turns show the same question, cleanly appended (vault untouched).
  const qs = page.locator(".chatTurns .userTurn");
  await expect(qs).toHaveCount(2);
  await expect(qs.first()).toHaveText("When is the revised departure?");
  await expect(qs.nth(1)).toHaveText("When is the revised departure?");
});

test("chat history drawer deletes a thread; deleting the active one switches cleanly", async ({
  page,
}) => {
  await mockEngine(page);
  await send(page, "When is the revised departure?");
  await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
  await openDrawer(page);
  const drawer = page.getByRole("dialog", { name: "Chat history and workspaces" });
  await expect(drawer.locator(".threadRow")).toHaveCount(1);
  await expect(
    drawer.locator(".threadItem", { hasText: /When is the revised departure/ }),
  ).toBeVisible();
  await expect(
    drawer.getByRole("button", { name: "Delete conversation" }),
  ).toBeVisible();
  // Delete the only (active) thread: a fresh empty landing thread takes over.
  await drawer.getByRole("button", { name: "Delete conversation" }).click();
  await expect(drawer.locator(".threadRow")).toHaveCount(0);
  await expect(
    page.getByRole("heading", { name: "Vestrum (Latin)", exact: true }),
  ).toBeVisible();
  await expect(page.getByRole("textbox", { name: "Message Vestrum" })).toBeVisible();
  // Two titled threads: deleting the active one switches to the remaining thread.
  await send(page, "When is the revised departure?");
  await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
  await openDrawer(page);
  await page.locator("button.newChat").click();
  await send(page, "Which platform do I need?");
  await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
  await openDrawer(page);
  await expect(drawer.locator(".threadRow")).toHaveCount(2);
  await drawer
    .locator(".threadRow", { hasText: /Which platform do I need/ })
    .getByRole("button", { name: "Delete conversation" })
    .click();
  // Deleting the active thread closes the drawer back onto Chat and the remaining
  // thread is active and rendered — never a blank chat.
  await expect(
    page.getByRole("dialog", { name: "Chat history and workspaces" }),
  ).toHaveCount(0);
  await expect(page.locator(".chatTurns .userTurn")).toHaveCount(1);
  await expect(page.locator(".chatTurns .userTurn")).toHaveText(
    "When is the revised departure?",
  );
  // No horizontal overflow of the drawer rows at 390px (handset project).
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
  ).toBe(true);
});

test("Knowledge sources list filters instantly by subject or sender with a count and clear button", async ({
  page,
}) => {
  await nav(page, "Knowledge");
  const filter = page.getByRole("textbox", { name: "Filter sources" });
  await expect(filter).toBeVisible();
  await expect(filter).toHaveAttribute("placeholder", "Filter by subject or sender…");
  // 6 reviewed sample sources, unfiltered.
  await expect(page.locator(".library .sourceRow")).toHaveCount(6);
  await expect(page.locator(".filterCount")).toHaveCount(0);
  // Instant local filter by subject.
  await filter.fill("chur");
  await expect(page.locator(".filterCount")).toHaveText("Showing 2 of 6");
  await expect(page.locator(".library .sourceRow")).toHaveCount(2);
  // By sender address, case-insensitive.
  await filter.fill("ALPINE");
  await expect(page.locator(".filterCount")).toHaveText("Showing 2 of 6");
  // Clear button restores the full list and hides the count.
  await page.getByRole("button", { name: "Clear filter" }).click();
  await expect(page.locator(".library .sourceRow")).toHaveCount(6);
  await expect(page.locator(".filterCount")).toHaveCount(0);
  // No match shows the empty state, still counted.
  await filter.fill("zzz-no-such-thing");
  await expect(page.locator(".filterCount")).toHaveText("Showing 0 of 6");
  await expect(page.getByText("No matching sources.")).toBeVisible();
  // Awaiting-review list filters seamlessly too.
  await nav(page, "Vault");
  await page.getByLabel("Import mail").setInputFiles("fixtures/challenge/invoice.eml");
  await expect(page.getByRole("status")).toHaveText("1 new source(s) imported.");
  await nav(page, "Knowledge");
  await filter.fill("");
  await page.getByRole("button", { name: /Awaiting review \(1\)/ }).click();
  await expect(page.locator(".library .sourceRow")).toHaveCount(1);
  await filter.fill("facture");
  await expect(page.locator(".filterCount")).toHaveText("Showing 1 of 1");
  await expect(page.getByRole("button", { name: /Facture pour décembre/ })).toBeVisible();
  await filter.fill("atelier");
  await expect(page.locator(".filterCount")).toHaveText("Showing 1 of 1");
  await page.getByRole("button", { name: "Clear filter" }).click();
  await expect(page.locator(".library .sourceRow")).toHaveCount(1);
  expect(
    await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth),
  ).toBe(true);
});
