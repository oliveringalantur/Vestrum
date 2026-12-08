// Concise handoff smoke gate for the workforce/chat-landing and
// workforce/qat-reader candidates (see HANDOFF-ACCEPTANCE.md). Runs against
// any build of this branch; everything is synthetic — these runs navigate to
// /?fixture=sample (the fixtures/mail boot) and import fixtures/challenge;
// the bundled public archive is never loaded or read in tests. The loopback
// watcher fails the test on any non-loopback request or HTTP >= 400.
//
// Covered checks:
//   citation   — a chat citation resolves through Desk::resolve and opens the
//                original with the validated highlight (mark text)
//   privacy    — CSP connect-src is loopback-only; watchLoopback across all
//                tests; no page errors
//   keyboard   — Enter sends, Shift+Enter keeps a newline, Escape closes the
//                reader; drawer/mic controls (when the candidate adds them)
//                must be keyboard-operable and fail safe on denial
//   streaming  — engine request is bounded and streamed ("stream":true) with a
//                verified-only reveal: the raw SSE text is never rendered, the
//                commit envelope carries the server-reported model/finish_reason,
//                and real first-event vs verified timing is reported;
//   boundary     an oversized engine response is refused, never rendered
//   effort     — deterministic engine params (temperature 0, seed 42,
//                max_tokens 2048, thinking disabled) are pinned in the request
//   eligibility— an engine naming a non-pinned model is not accepted and no
//                completion request is made
//   delete     — removing a source removes its passages/search hits and the
//                reader actions stay fail-closed (no resurrection)
import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback, SPLASH_ORIGIN } from "./loopback";
import { expectChatLanding, seedSyntheticFiles } from "./landing";
import { nav } from "./nav";

const MODEL = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";
const APP = "http://127.0.0.1:4173";
const CORS = {
  "Access-Control-Allow-Origin": APP,
  "Access-Control-Allow-Headers": "content-type",
  "Access-Control-Allow-Methods": "GET, HEAD, POST, OPTIONS",
};

const test = base.extend<{ observed: void }>({
  observed: [
    async ({ page, context }, use) => {
      const errors: string[] = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      page.on("console", (e) => {
        // Expected noise from the (possibly absent) loopback engine.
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
      expect(bad).toEqual([]); // privacy: loopback only, no >=400, no redirects
      expect(redirected).toEqual([]);
    },
    { auto: true },
  ],
});

async function mockEngine(
  page: Page,
  models: string,
  chat: (post: string | null, call: number) => string | Promise<string>,
  opts: { stream?: boolean } = {},
): Promise<string[]> {
  const posts: string[] = [];
  await page.route(SPLASH_ORIGIN + "/**", async (route) => {
    const req = route.request();
    if (req.method() === "OPTIONS")
      return route.fulfill({ status: 204, headers: CORS, body: "" });
    if (req.url() === SPLASH_ORIGIN + "/v1/models")
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        headers: CORS,
        body: models,
      });
    if (req.url() === SPLASH_ORIGIN + "/v1/chat/completions") {
      const post = req.postData();
      posts.push(post ?? "");
      const content = await chat(post, posts.length);
      // opts.stream: answer a stream:true request with a real SSE stream
      // (model named in every chunk, finish_reason only on the last one).
      if (opts.stream && post && JSON.parse(post).stream === true) {
        const parts = [content.slice(0, 40), content.slice(40)];
        let body = "";
        for (const p of parts)
          body +=
            "data: " +
            JSON.stringify({
              id: "c",
              object: "chat.completion.chunk",
              created: 0,
              model: MODEL,
              choices: [{ index: 0, delta: { content: p }, finish_reason: null }],
            }) +
            "\n\n";
        body +=
          "data: " +
          JSON.stringify({
            id: "c",
            object: "chat.completion.chunk",
            created: 0,
            model: MODEL,
            choices: [{ index: 0, delta: {}, finish_reason: "stop" }],
          }) +
          "\n\ndata: [DONE]\n\n";
        return route.fulfill({
          status: 200,
          contentType: "text/event-stream",
          headers: CORS,
          body,
        });
      }
      return route.fulfill({
        status: 200,
        contentType: "application/json",
        headers: CORS,
        body: content,
      });
    }
    return route.fulfill({ status: 404, contentType: "application/json", body: "{}" });
  });
  return posts;
}

const modelsBody = (model = MODEL) =>
  JSON.stringify({ object: "list", data: [{ id: model, object: "model" }] });
const chatBody = (content: string, model = MODEL) =>
  JSON.stringify({
    id: "chatcmpl-smoke",
    object: "chat.completion",
    created: 0,
    model,
    choices: [{ index: 0, message: { role: "assistant", content }, finish_reason: "stop" }],
    usage: { prompt_tokens: 1, completion_tokens: 1, total_tokens: 2 },
  });
const ABSTAIN = JSON.stringify({ status: "abstain", answer: null, citations: [], reason: "smoke-abstain" });

// Deterministically take the loopback engine down for this page (the resident
// engine may be live on this Mac): the chat then uses its reviewed-passage
// fallback, which is what these tests exercise.
async function killEngine(page: Page) {
  await page.route(SPLASH_ORIGIN + "/**", (route) => route.abort());
}

async function backToChat(page: Page) {
  // Navigate (never reload: a reload would re-boot the desk). The drawer has
  // a "Chat" tab now, but on a workspace page with the drawer closed the top
  // "Chat" back control (main.tsx .backToChat) is the visible one.
  const back = page.getByRole("button", { name: "Chat", exact: true });
  if (await back.count()) await back.first().click();
  await expect(
    page.getByRole("region", { name: "Conversation" }),
  ).toBeVisible();
}

async function sendChat(page: Page, question: string) {
  const box = page.getByRole("textbox", { name: "Message Vestrum" });
  await box.fill(question);
  await page.keyboard.press("Enter");
}

test("landing, CSP privacy boundary and composer keyboard", async ({ page }) => {
  await page.goto("/?fixture=sample");
  await expectChatLanding(page);
  // Privacy: the shipped CSP allows exactly 'self' + the fixed loopback
  // engine; nothing else may be contacted from the page.
  const csp = await page.evaluate(
    () =>
      document
        .querySelector('meta[http-equiv="Content-Security-Policy"]')
        ?.getAttribute("content") ?? "",
  );
  expect(csp).toContain("connect-src 'self' http://127.0.0.1:8000");
  expect(csp).toContain("object-src 'none'");
  expect(csp).toContain("form-action 'none'");
  expect(csp).not.toMatch(/connect-src[^;]*https?:\/\/(?!127\.0\.0\.1:8000)/);
  // Composer keyboard contract: Shift+Enter keeps a newline, Enter sends.
  const box = page.getByRole("textbox", { name: "Message Vestrum" });
  await box.click();
  await page.keyboard.press("Shift+Enter");
  expect(await box.inputValue()).toBe("\n");
  await box.fill("");
});

test("citation from chat resolves and opens the original with the validated highlight", async ({
  page,
}) => {
  await killEngine(page); // engine down: chat falls back to reviewed passages
  await page.goto("/?fixture=sample");
  await expectChatLanding(page);
  await seedSyntheticFiles(page);
  await backToChat(page);
  // Citations from the fallback render and open via Desk::resolve.
  await sendChat(page, "revised departure 09:40");
  const cite = page.locator(".chatTurns .reqCite").first();
  await expect(cite).toBeVisible({ timeout: 15000 });
  await cite.click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await expect(page.locator("dialog mark")).toContainText(
    "Your revised departure is 12 December at 09:40.",
  );
  // qat-reader surface: the original keeps its explicit actions.
  await expect(page.getByRole("button", { name: "Original EML" })).toBeVisible();
  await expect(
    page.getByRole("button", { name: /Exclude from answers|Include in answers/ }),
  ).toBeVisible();
  await expect(page.getByRole("button", { name: "Remove source" })).toBeVisible();
  // Keyboard: Escape closes the reader.
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog")).toHaveCount(0);
});

test("mic and drawer controls (chat-landing candidate) are keyboard-safe and fail closed without a device-only bridge", async ({
  page,
  context,
}) => {
  await killEngine(page); // keep the send below on the deterministic fallback
  await page.goto("/?fixture=sample");
  await expectChatLanding(page);
  const mic = page.getByRole("button", { name: /mic|dictate|voice|record/i });
  const micCount = await mic.count();
  test.skip(micCount === 0, "no mic control at this base commit");
  // No verified on-device dictation bridge in a plain browser host: tapping
  // mic must not throw, must show the explicit unsupported disclosure, and
  // nothing may be recorded or sent — even with the mic permission granted
  // (the browser Web Speech API is never used; it would ship audio to the
  // vendor cloud).
  await context.grantPermissions(["microphone"], { origin: APP });
  await mic.click();
  const note = page.locator(".composer .composerNote");
  await expect(note).toContainText(/Device-only speech-to-text is not available on this host/);
  await expect(note).toContainText(/nothing was recorded or sent/i);
  await expect(mic).toHaveAttribute("aria-pressed", "false");
  // The composer still sends.
  await sendChat(page, "hello vault");
  await expect(page.locator(".chatTurns .userTurn").first()).toHaveText("hello vault");
  // Drawer (if the candidate renders one): Enter opens, Escape closes, focus
  // returns to the trigger.
  const drawerTrigger = page.getByRole("button", { name: /drawer|menu|workspaces/i });
  test.skip((await drawerTrigger.count()) === 0, "no drawer at this base commit");
  await drawerTrigger.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("dialog").first()).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog")).toHaveCount(0);
  await expect(drawerTrigger).toBeFocused();
});

test("streaming boundary and effort: bounded streaming request, verified-only reveal, oversized reply refused", async ({
  page,
}) => {
  let oversized = false;
  const posts = await mockEngine(
    page,
    modelsBody(),
    () =>
      oversized
        ? chatBody("x".repeat(300 * 1024)) // > MAX_RESPONSE_BYTES (256 KiB)
        : ABSTAIN, // bare reply content; the mock wraps it in SSE chunks
    { stream: true },
  );
  await page.goto("/?fixture=sample");
  await expectChatLanding(page);
  await seedSyntheticFiles(page);
  await backToChat(page);
  await sendChat(page, "When is the revised departure?");
  // Rust verifies the assembled stream envelope and substitutes its own
  // abstain reason (core/src/splash.rs), so this text proves a verified
  // commit round-trip over a real SSE transport.
  await expect(page.locator(".chatTurns article").last()).toContainText(
    "The excerpts do not establish an answer.",
    { timeout: 20000 },
  );
  // Effort + streaming boundary: exactly one bounded, streaming,
  // deterministic, thinking-disabled request naming the pinned model.
  expect(posts.length).toBe(1);
  const body = JSON.parse(posts[0]);
  expect(body.model).toBe(MODEL);
  expect(body.stream).toBe(true);
  expect(body.temperature).toBe(0);
  expect(body.seed).toBe(42);
  expect(body.max_tokens).toBe(2048);
  expect(body.chat_template_kwargs).toEqual({ enable_thinking: false });
  expect(new TextEncoder().encode(posts[0]).length).toBeLessThanOrEqual(64 * 1024);
  // The turn reports the real transport timing (first SSE event vs verified)
  // through data attributes on the article — never as telemetry text in the
  // bubble — and never rendered the raw streamed JSON.
  const turn = page.locator(".chatTurns article").last();
  expect(await turn.getAttribute("data-transport")).toBe("stream");
  const firstEventMs = Number(await turn.getAttribute("data-first-event-ms"));
  const verifiedMs = Number(await turn.getAttribute("data-verified-ms"));
  expect(Number.isFinite(firstEventMs)).toBe(true);
  expect(firstEventMs).toBeLessThanOrEqual(verifiedMs);
  await expect(turn.locator(".turnMeta")).toHaveCount(0);
  expect((await turn.textContent()) ?? "").not.toMatch(/first event|verified \d+ ms|transport stream/);
  await expect(page.locator(".streamed")).toHaveCount(0);
  // An oversized engine response is refused and surfaced as an error turn,
  // never rendered as content.
  oversized = true;
  await sendChat(page, "When is the revised departure again?");
  await expect(page.locator(".chatTurns article").last()).toContainText(
    "exceeded the size bound",
    { timeout: 20000 },
  );
  expect(posts.length).toBe(2);
});

test("eligibility: an engine naming a non-pinned model is rejected and no completion is posted", async ({
  page,
}) => {
  const posts = await mockEngine(
    page,
    modelsBody("some/other-model:whatever"),
    () => chatBody(ABSTAIN),
  );
  await page.goto("/?fixture=sample");
  await expectChatLanding(page);
  await seedSyntheticFiles(page);
  await backToChat(page);
  await sendChat(page, "When is the revised departure?");
  // Engine identity not accepted: the chat degrades to local passages and
  // never POSTs a completion.
  await expect(page.locator(".chatTurns article").last()).toContainText(
    "engine is unavailable",
    { timeout: 20000 },
  );
  // The fallback turn is labelled in the DOM (data-fallback) and with a
  // human-friendly caption — no developer telemetry in the bubble.
  const fallbackTurn = page.locator(".chatTurns article").last();
  expect(await fallbackTurn.getAttribute("data-fallback")).toBe("true");
  await expect(fallbackTurn.locator(".turnMeta")).toContainText(
    "On-device model unavailable — showing matching excerpts",
  );
  expect(posts.length).toBe(0);
});

test("draft survives navigation and a late engine reply never repaints a changed thread", async ({
  page,
}) => {
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const posts = await mockEngine(page, modelsBody(), async () => {
    await gate;
    return chatBody(ABSTAIN);
  });
  await page.goto("/?fixture=sample");
  await expectChatLanding(page);
  await seedSyntheticFiles(page);
  await backToChat(page);
  // Draft preservation: navigating away and back keeps the composed text.
  const box = page.getByRole("textbox", { name: "Message Vestrum" });
  await box.fill("draft thought");
  await nav(page, "Knowledge");
  await backToChat(page);
  await expect(box).toHaveValue("draft thought");
  // Streaming boundary (thread safety): the engine reply is held; the desk
  // changes while it is in flight; the late reply must not repaint.
  await sendChat(page, "When is the revised departure?");
  await expect.poll(() => posts.length, { timeout: 15000 }).toBe(1);
  await nav(page, "Vault");
  await page.getByLabel("Import mail").setInputFiles("fixtures/challenge/ferry.eml");
  await expect(page.getByRole("status")).toHaveText("1 new source(s) imported.");
  release();
  await backToChat(page);
  // The late reply is stale (the desk changed mid-flight): it must never
  // repaint an answer or citation — only the explicit discarded notice.
  await expect(page.locator(".turn.phase-error")).toContainText("discarded", { timeout: 15000 });
  await expect(page.locator(".verifiedAnswer")).toHaveCount(0);
  await expect(page.locator(".reqCite")).toHaveCount(0);
  await expect(
    page.getByText("The excerpts do not establish an answer."),
  ).toHaveCount(0);
  await expect(page.locator(".chatTurns .userTurn").first()).toHaveText(
    "When is the revised departure?",
  );
});

test("delete-source regression: removal retires its search hits and passages immediately", async ({
  page,
}) => {
  await page.goto("/?fixture=sample");
  await expectChatLanding(page);
  await seedSyntheticFiles(page);
  // Import + include the synthetic invoice, then remove it again.
  await nav(page, "Vault");
  await page.getByLabel("Import mail").setInputFiles("fixtures/challenge/invoice.eml");
  await expect(page.getByRole("status")).toHaveText("1 new source(s) imported.");
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: /Awaiting review \(1\)/ }).click();
  await page.getByRole("button", { name: /Facture pour décembre/ }).click();
  await page.getByRole("button", { name: "Include in answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await page.getByRole("button", { name: "Show reviewed sources" }).click();
  // Its passage is searchable and opens with the highlight before removal.
  await page.getByRole("button", { name: "Passages", exact: true }).click();
  await page.getByRole("textbox", { name: /passages/i }).fill("EUR 37,50");
  const excerpt = page.locator(".excerpt", { hasText: "37,50" }).first();
  await expect(excerpt).toBeVisible({ timeout: 15000 });
  await excerpt.click();
  await expect(page.locator("dialog mark")).toContainText("EUR 37,50");
  await page.keyboard.press("Escape");
  // Remove the source through the reader.
  const row = page.getByRole("button", { name: /Facture pour décembre/ });
  await page.getByRole("button", { name: "Sources", exact: true }).click();
  await row.click();
  await page.getByRole("button", { name: "Remove source" }).click();
  await page.getByRole("button", { name: "Confirm removal" }).click();
  await expect(row).toHaveCount(0);
  // No regression: its passages and search hits are gone at once.
  await page.getByRole("button", { name: "Passages", exact: true }).click();
  await page.getByRole("textbox", { name: /passages/i }).fill("EUR 37,50");
  await expect(page.getByText("No matching passages.")).toBeVisible();
  await page.getByRole("button", { name: "Sources", exact: true }).click();
  await page.getByRole("textbox", { name: "Search reviewed sources" }).fill("Zoë");
  await expect(page.getByText("No matching sources.")).toBeVisible();
  // The synthetic sample desk itself is untouched by the removal.
  await nav(page, "Life");
  await expect(
    page.getByRole("button", { name: /The Alpine passage/ }),
  ).toBeVisible();
});
