// Chat landing acceptance (docs/CHAT-INTERACTION.md): the landing
// dictionary, the drawer, the tier selector that can never transmit, the
// waiting prefill, real transport streaming vs verified reveal, cancel and
// thread isolation, effort budgets on the wire, attachment disclosures,
// device-only dictation states and vault-bound history. Fully offline with a
// mocked loopback engine; synthetic fixture pack only.
import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";
import { closeDrawer, nav, openDrawer, waitLanding } from "./nav";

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
      // The mocked engine's intentional "streaming is not supported" refusal
      // (HTTP 500 on the loopback engine) is the Android-adapter behavior
      // under test, not an app egress problem; everything else stays guarded.
      const bad = watchLoopback(context).filter(
        (b) => !/^500 http:\/\/127\.0\.0\.1:8000\/v1\/chat\/completions$/.test(b),
      );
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
const ANSWER = "Your revised departure is 12 December at 09:40.";

type EngineOpts = {
  stream?: boolean;
  hold?: Promise<void>; // gate the reply until released
  /** Custom SSE body for a stream:true request (post body, oracle content). */
  sse?: (post: string, content: string) => string;
};

/** Build an SSE body from chunk specs (model named per chunk, finish_reason
 * only where given). */
function sseStream(chunks: { model?: string; content?: string; finish?: string | null }[]) {
  let out = "";
  for (const c of chunks)
    out +=
      "data: " +
      JSON.stringify({
        id: "c",
        object: "chat.completion.chunk",
        created: 0,
        ...(c.model !== undefined ? { model: c.model } : {}),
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

/** Mock loopback engine. Returns the array of posted bodies. */
async function mockEngine(page: Page, opts: EngineOpts = {}) {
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
      const content = oracle(post, ANSWER);
      if (body.stream === true && opts.stream !== false) {
        if (opts.hold) await opts.hold;
        const out =
          opts.sse?.(post, content) ??
          (() => {
            const parts = [content.slice(0, 30), content.slice(30, 70), content.slice(70)];
            return sseStream([
              ...parts.map((p) => ({ model: MODEL, content: p, finish: null as string | null })),
              { model: MODEL, content: undefined, finish: "stop" },
            ]);
          })();
        return route.fulfill({
          status: 200,
          contentType: "text/event-stream",
          headers: CORS,
          body: out,
        });
      }
      if (body.stream === true && opts.stream === false)
        return route.fulfill({
          status: 500,
          contentType: "application/json",
          headers: CORS,
          body: JSON.stringify({ error: { message: "engine error: streaming is not supported" } }),
        });
      if (opts.hold) await opts.hold;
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
  await page.goto("/");
  await waitLanding(page);
  await page.evaluate(() => document.fonts.ready);
});

test("landing shows the centered dictionary entry and only the two top-bar controls", async ({
  page,
}) => {
  await expect(page.getByRole("heading", { name: "Vestrum (Latin)" })).toBeVisible();
  await expect(page.locator(".entry.landing")).toContainText("of you");
  await expect(page.locator(".entry.landing")).toContainText("belonging to you");
  await expect(
    page.getByRole("button", { name: "Open chat history and workspaces" }),
  ).toBeVisible();
  await expect(page.getByRole("button", { name: "Local" })).toBeVisible();
  // no legacy brand/nav row
  await expect(page.getByRole("navigation")).toHaveCount(0);
  // composer at the bottom, above the (zero-height) IME, 44px targets
  const box = page.getByRole("textbox", { name: "Message Vestrum" });
  await expect(box).toBeVisible();
  const sizes = await page.evaluate(() => {
    const r = document.querySelector(".drawerBtn")!.getBoundingClientRect();
    const c = document.querySelector(".composer")!.getBoundingClientRect();
    return { btn: [r.width, r.height], composerBottom: c.bottom, vh: innerHeight };
  });
  expect(sizes.btn[0]).toBeGreaterThanOrEqual(44);
  expect(sizes.btn[1]).toBeGreaterThanOrEqual(44);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  expect(sizes.composerBottom).toBeLessThanOrEqual(sizes.vh);
});

test("top-left trigger is a chatbot menu switcher (sidebar glyph + Chat + chevron, zero feather)", async ({
  page,
}) => {
  const btn = page.getByRole("button", { name: "Open chat history and workspaces" });
  await expect(btn).toBeVisible();
  await expect(btn).toHaveAttribute("aria-haspopup", "dialog");
  await expect(btn).toHaveAttribute("aria-expanded", "false");
  const box = (await btn.boundingBox())!;
  expect(box.width).toBeGreaterThanOrEqual(44);
  expect(box.height).toBeGreaterThanOrEqual(44);
  const glyph = await btn.evaluate((el) => ({
    svgs: el.querySelectorAll("svg").length,
    html: el.innerHTML,
    text: (el.textContent ?? "").trim(),
  }));
  // "Chat" label plus exactly the PanelLeft + ChevronDown glyphs
  expect(glyph.text).toContain("Chat");
  expect(glyph.svgs).toBe(2);
  expect(glyph.html).toContain("M9 3v18"); // lucide PanelLeft divider
  // zero Feather icon anywhere in the topbar (lucide feather strokes)
  const topbar = await page.locator(".topbar").innerHTML();
  for (const featherStroke of ["M14.086 18.412", "M16 8 2 22", "M17.488 15H9"])
    expect(topbar).not.toContain(featherStroke);
  // clicking the trigger opens the left-hand drawer with history + workspaces
  await btn.click();
  const drawer = page.getByRole("dialog", { name: "Chat history and workspaces" });
  await expect(drawer).toBeVisible();
  await expect(btn).toHaveAttribute("aria-expanded", "true");
  const d = (await drawer.boundingBox())!;
  expect(d.x).toBeLessThanOrEqual(1); // flush left
  await expect(drawer.getByRole("button", { name: "Vault", exact: true })).toBeVisible();
  await expect(drawer.getByRole("button", { name: /Return to chat/ })).toBeVisible();
  await closeDrawer(page);
  await expect(btn).toHaveAttribute("aria-expanded", "false");
});

test("composer rides above the real IME exactly once (native container shrink and visualViewport-only shrink)", async ({
  page,
}) => {
  const original = page.viewportSize()!;
  const composerBox = () =>
    page.evaluate(() => {
      const c = document.querySelector(".composer")!.getBoundingClientRect();
      const cs = getComputedStyle(document.documentElement);
      return {
        ime: cs.getPropertyValue("--ime").trim(),
        vvh: cs.getPropertyValue("--vvh").trim(),
        bottom: c.bottom,
        vh: innerHeight,
      };
    });
  // Case A — Android native WindowInsets (MainActivity.java): the WebView
  // container itself shrinks, so innerHeight == vv.height and --ime must stay
  // 0px (no double offset); the composer stays pinned to the visible bottom.
  await page.setViewportSize({ width: original.width, height: original.height - 300 });
  await page.waitForTimeout(120);
  const native = await composerBox();
  expect(native.ime).toBe("0px");
  expect(native.bottom).toBeLessThanOrEqual(native.vh);
  expect(native.bottom).toBeGreaterThan(native.vh - 30); // 10px margin + safe area
  await page.setViewportSize(original);
  await page.waitForTimeout(120);
  // Case B — mobile browser: only visualViewport shrinks (URL bar / IME in
  // Chrome), innerHeight stays. --ime carries the occlusion exactly once.
  await page.addInitScript(() => {
    const real = window.visualViewport!;
    let override: number | null = null;
    Object.defineProperty(window, "visualViewport", {
      configurable: true,
      value: {
        get width() { return real.width; },
        get height() { return override ?? real.height; },
        get offsetLeft() { return real.offsetLeft; },
        get offsetTop() { return 0; },
        get pageLeft() { return real.pageLeft; },
        get pageTop() { return real.pageTop; },
        get scale() { return real.scale; },
        addEventListener: real.addEventListener.bind(real),
        removeEventListener: real.removeEventListener.bind(real),
        dispatchEvent: real.dispatchEvent.bind(real),
      },
    });
    (window as unknown as { __shrinkVv: (px: number) => void }).__shrinkVv = (px: number) => {
      // Capture the current real height lazily: on mobile emulation the
      // init-time visual viewport is not the final layout viewport yet.
      override = real.height - px;
      real.dispatchEvent(new Event("resize"));
    };
  });
  await page.goto("/");
  await waitLanding(page);
  await page.evaluate(() => (window as unknown as { __shrinkVv: (px: number) => void }).__shrinkVv(300));
  await page.waitForTimeout(120);
  const shrunk = await composerBox();
  expect(shrunk.ime).toBe("300px");
  expect(shrunk.vvh).toBe(shrunk.vh - 300 + "px");
  // pinned to the bottom of the *visible* viewport, offset exactly once
  // (not 2 x 300px): 300px IME + 10px margin above the layout-viewport bottom
  const visibleBottom = shrunk.vh - 300;
  expect(shrunk.bottom).toBeLessThanOrEqual(visibleBottom);
  expect(shrunk.bottom).toBeGreaterThan(visibleBottom - 30);
});

test("drawer opens from the left, traps focus, and every close path keeps the draft", async ({
  page,
}) => {
  test.setTimeout(60000);
  await page.getByRole("textbox", { name: "Message Vestrum" }).fill("draft stays");
  await openDrawer(page);
  const drawer = page.getByRole("dialog", { name: "Chat history and workspaces" });
  // tabs on top, new chat + threads, return at the bottom right
  await expect(drawer.getByRole("button", { name: "Vault", exact: true })).toBeVisible();
  await expect(drawer.getByRole("button", { name: "Knowledge", exact: true })).toBeVisible();
  await expect(drawer.getByRole("button", { name: "Life", exact: true })).toBeVisible();
  await expect(drawer.locator("button.newChat")).toBeVisible();
  const ret = drawer.getByRole("button", { name: /Return to chat/ });
  await expect(ret).toBeVisible();
  const retBox = (await ret.boundingBox())!;
  const drawerBox = (await drawer.boundingBox())!;
  // bottom right: the return control's right edge sits at the drawer's right edge
  expect(retBox.x + retBox.width).toBeGreaterThan(drawerBox.x + drawerBox.width - 60);
  expect(retBox.y + retBox.height).toBeGreaterThan(drawerBox.y + drawerBox.height - 80);
  // focus is inside the drawer
  expect(
    await page.evaluate(() => document.activeElement?.closest(".drawer") !== null),
  ).toBe(true);
  // Escape closes and the draft survives
  await closeDrawer(page);
  await expect(page.getByRole("textbox", { name: "Message Vestrum" })).toHaveValue("draft stays");
  // backdrop closes too (click a point right of the drawer panel)
  await openDrawer(page);
  const vw = await page.evaluate(() => innerWidth);
  await page.locator(".backdrop").click({ position: { x: vw - 40, y: 120 } });
  await expect(page.getByRole("dialog", { name: "Chat history and workspaces" })).toHaveCount(0);
  await expect(page.getByRole("textbox", { name: "Message Vestrum" })).toHaveValue("draft stays");
  // return control closes
  await openDrawer(page);
  await page.getByRole("button", { name: /Return to chat/ }).click();
  await expect(page.getByRole("dialog", { name: "Chat history and workspaces" })).toHaveCount(0);
  // a workspace tab is one action away and back
  await nav(page, "Vault");
  await expect(page.getByRole("heading", { name: "Your private vault" })).toBeVisible();
  await page.getByRole("button", { name: "Chat", exact: true }).click();
  await waitLanding(page);
  await expect(page.getByRole("textbox", { name: "Message Vestrum" })).toHaveValue("draft stays");
});

test("an unavailable tier explains itself at the control and transmits nothing", async ({
  page,
  context,
}) => {
  const posts: string[] = [];
  context.on("request", (r) => {
    if (r.url().startsWith(SPLASH)) posts.push(r.method() + " " + r.url());
  });
  await page.getByRole("button", { name: "Local" }).click();
  const sheet = page.getByRole("dialog", { name: "Inference settings" });
  await expect(sheet.getByText("Other BYOK")).toBeVisible();
  await expect(sheet.getByText("EU cloud")).toBeVisible();
  await expect(sheet.getByText("Home")).toBeVisible();
  await sheet.getByRole("button", { name: /EU cloud/ }).click();
  await expect(sheet.getByRole("status")).toContainText(/Nothing was sent/);
  await expect(sheet.getByRole("status")).toContainText(/engine stays Local/);
  // the top-bar selector still shows Local
  await page.keyboard.press("Escape");
  await expect(page.getByRole("button", { name: "Local" })).toBeVisible();
  expect(posts.filter((p) => p.startsWith("POST"))).toEqual([]);
});

test("send shows the prefill entry, then a verified cited answer with transport timing", async ({
  page,
}) => {
  // Guard the verification boundary: raw (unverified) streamed JSON must
  // never appear in the assistant bubble, even transiently.
  await page.addInitScript(() => {
    const w = window as unknown as Record<string, unknown>;
    w.__rawJsonRendered = false;
    const mo = new MutationObserver(() => {
      for (const el of document.querySelectorAll(".assistantTurn"))
        if (/\{"status"\s*:/.test(el.textContent ?? "")) w.__rawJsonRendered = true;
    });
    mo.observe(document, {
      childList: true,
      subtree: true,
      characterData: true,
    });
  });
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const posts = await mockEngine(page, { hold: gate });
  await page.goto("/");
  await waitLanding(page);
  await send(page, "When is the revised departure?");
  // waiting state: the second dictionary entry in the assistant turn
  await expect(page.getByText("Vestrum est …")).toBeVisible();
  await expect(page.getByText("It is for you to …")).toBeVisible();
  await expect(page.getByText("It is up to you to …")).toBeVisible();
  await expect(page.getByRole("button", { name: "Stop this reply" })).toBeVisible();
  release();
  const turn = page.locator(".turn.phase-verified");
  await expect(turn).toBeVisible({ timeout: 15000 });
  await expect(turn.locator(".verifiedAnswer")).toHaveText("“" + ANSWER + "”");
  await expect(turn.locator(".turnMeta")).toContainText("transport stream · verified reveal");
  await expect(turn.locator(".turnMeta")).toContainText(/first event \d+ ms · verified \d+ ms/);
  // Honest transport timing: first SSE event no later than the verified ms.
  const meta = (await turn.locator(".turnMeta").textContent())!;
  const m = meta.match(/first event (\d+) ms · verified (\d+) ms/);
  expect(m).toBeTruthy();
  expect(Number(m![1])).toBeLessThanOrEqual(Number(m![2]));
  // The prefill was replaced in place by the verified answer, and the raw
  // streamed JSON was never rendered at any point.
  await expect(page.getByText("Vestrum est …")).toHaveCount(0);
  await expect(page.locator(".streamed")).toHaveCount(0);
  expect(
    await page.evaluate(() => (window as unknown as Record<string, unknown>).__rawJsonRendered),
  ).toBe(false);
  // the request carried the default effort budget
  const body = JSON.parse(posts[0]);
  expect(body.stream).toBe(true);
  expect(body.max_tokens).toBe(256);
  // citation opens the original with the validated highlight
  await turn.locator(".reqCite").first().click();
  await expect(page.locator("dialog mark")).toContainText(ANSWER);
});

test("an SSE stream naming a wrong model is rejected by Rust, never shown as an answer", async ({
  page,
}) => {
  const posts = await mockEngine(page, {
    sse: (_post, content) =>
      sseStream([
        { model: "some/other-model:evil", content: content.slice(0, 30), finish: null },
        { model: "some/other-model:evil", content: content.slice(30), finish: "stop" },
      ]),
  });
  await send(page, "When is the revised departure?");
  // The browser passes the server-reported model through verbatim; Rust
  // splashCommit fails closed on it.
  const turn = page.locator(".turn.phase-error");
  await expect(turn).toBeVisible({ timeout: 15000 });
  await expect(turn).toContainText("Engine reply rejected");
  await expect(turn).toContainText("different model");
  await expect(page.locator(".verifiedAnswer")).toHaveCount(0);
  await expect(page.locator(".reqCite")).toHaveCount(0);
  await expect(page.locator(".streamed")).toHaveCount(0);
  expect(posts.length).toBe(1); // the commit still ran — Rust did the rejecting
});

test("an SSE stream that never reports a finish_reason is rejected as truncated", async ({
  page,
}) => {
  await mockEngine(page, {
    sse: (_post, content) => sseStream([{ model: MODEL, content, finish: null }]),
  });
  await send(page, "When is the revised departure?");
  const turn = page.locator(".turn.phase-error");
  await expect(turn).toBeVisible({ timeout: 15000 });
  await expect(turn).toContainText(/no clean stop|truncated/i);
  await expect(page.locator(".verifiedAnswer")).toHaveCount(0);
});

test("an SSE stream ending with finish_reason \"length\" is rejected as truncated", async ({
  page,
}) => {
  await mockEngine(page, {
    sse: (_post, content) =>
      sseStream([
        { model: MODEL, content: content.slice(0, 30), finish: null },
        { model: MODEL, content: content.slice(30), finish: "length" },
      ]),
  });
  await send(page, "When is the revised departure?");
  const turn = page.locator(".turn.phase-error");
  await expect(turn).toBeVisible({ timeout: 15000 });
  await expect(turn).toContainText(/no clean stop|truncated/i);
  await expect(page.locator(".verifiedAnswer")).toHaveCount(0);
});

test("an engine without transport streaming is labelled a single verified reply", async ({
  page,
}) => {
  await mockEngine(page, { stream: false });
  await send(page, "When is the revised departure?");
  const turn = page.locator(".turn.phase-verified");
  await expect(turn).toBeVisible({ timeout: 15000 });
  await expect(turn.locator(".verifiedAnswer")).toHaveText("“" + ANSWER + "”");
  await expect(turn.locator(".turnMeta")).toContainText("single request · verified reveal");
  await expect(turn.locator(".turnMeta")).not.toContainText("first event");
});

test("stop cancels the turn and a late completion cannot repaint it", async ({ page }) => {
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => (release = r));
  await mockEngine(page, { hold: gate });
  await send(page, "When is the revised departure?");
  await expect(page.getByText("Vestrum est …")).toBeVisible();
  await page.getByRole("button", { name: "Stop this reply" }).click();
  release();
  await page.waitForTimeout(600);
  await expect(page.locator(".turn.phase-cancelled")).toHaveCount(1);
  await expect(page.locator(".verifiedAnswer")).toHaveCount(0);
  await expect(page.locator(".reqCite")).toHaveCount(0);
});

test("two threads keep separate drafts and answers never cross threads", async ({
  page,
}) => {
  let release: () => void = () => {};
  const gate = new Promise<void>((r) => (release = r));
  const posts = await mockEngine(page, { hold: gate });
  // thread A: send and hold the engine reply
  await send(page, "When is the revised departure?");
  await expect(page.getByText("Vestrum est …")).toBeVisible();
  // switch to a new thread B with its own draft
  await openDrawer(page);
  await page.locator("button.newChat").click();
  await expect(page.getByRole("heading", { name: "Vestrum (Latin)" })).toBeVisible();
  await page.getByRole("textbox", { name: "Message Vestrum" }).fill("Which platform do I need?");
  // release A's engine reply only after B has been sent (B answers at once
  // because its own request is not held — the hold applies per mock call)
  release();
  await page.getByRole("button", { name: "Send message" }).click();
  await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
  // B shows its own question only
  const turnsB = await page.locator(".turn .userTurn").allTextContents();
  expect(turnsB).toEqual(["Which platform do I need?"]);
  // back to A: its answer appears in A, not in B
  await openDrawer(page);
  await page.locator(".threadItem").first().click();
  await expect(page.locator(".turn .userTurn")).toHaveText("When is the revised departure?");
  await expect(page.locator(".turn.phase-verified .verifiedAnswer")).toHaveText("“" + ANSWER + "”");
  expect(posts.length).toBe(2);
});

test("effort levels put their real budgets on the wire", async ({ page }) => {
  const posts = await mockEngine(page);
  const effortBtn = page.getByRole("button", { name: /Effort:/ });
  for (const [label, tokens, thinking] of [
    ["Instant", 64, false],
    ["Default", 256, false],
    ["Think", 1024, true],
  ] as const) {
    await effortBtn.click();
    await page.getByRole("menuitemradio", { name: new RegExp(label) }).click();
    await send(page, "When is the revised departure?");
    await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
    const body = JSON.parse(posts[posts.length - 1]);
    expect(body.max_tokens).toBe(tokens);
    expect(body.chat_template_kwargs.enable_thinking).toBe(thinking);
    // new chat for the next round
    await openDrawer(page);
    await page.locator("button.newChat").click();
  }
});

test("the Android adapter cap disables Think explicitly at the control", async ({ page }) => {
  await page.addInitScript(() => {
    (window as unknown as Record<string, unknown>).vestrumAndroid = {
      log: () => {},
      engineIdentity: () => "",
      engineState: () =>
        JSON.stringify({ state: "ready", model: "litertlm/x@sha256:y", maxOutputCap: 256, thinking: false }),
      listModels: () => "[]",
      selectModel: () => "{}",
      pickModelFolder: () => {},
    };
  });
  await page.goto("/");
  await waitLanding(page);
  await page.getByRole("button", { name: /Effort:/ }).click();
  const think = page.getByRole("menuitemradio", { name: /Think/ });
  await expect(think).toBeDisabled();
  await expect(page.getByText(/caps one reply at 256 tokens/)).toBeVisible();
  // default still selectable
  await page.getByRole("menuitemradio", { name: /Default/ }).click();
  await expect(page.getByRole("button", { name: /Effort: Default/ })).toBeVisible();
});

test("plus menu imports permitted mail and discloses unsupported files", async ({
  page,
}) => {
  const note = page.locator(".composer .composerNote");
  await page.getByRole("button", { name: /Attach/ }).click();
  await page.locator('input[aria-label="Choose mail files"]').setInputFiles("fixtures/challenge/invoice.eml");
  await expect(note).toContainText(/Imported invoice\.eml/);
  await expect(note).toContainText(/waiting for review/);
  await page.getByRole("button", { name: /Attach/ }).click();
  await page.locator('input[aria-label="Choose photos"]').setInputFiles({
    name: "photo.jpg",
    mimeType: "image/jpeg",
    buffer: Buffer.from([0xff, 0xd8, 0xff, 0xd9]),
  });
  await expect(note).toContainText(/can’t become evidence in this phase/);
  await expect(note).toContainText(/not sent anywhere/);
});

test("mic never touches the browser Web Speech API; without a device-only bridge it discloses unsupported", async ({
  page,
}) => {
  // Poison the cloud-backed Web Speech API: if the app constructs it, the
  // flag flips and the test fails (Chromium would ship mic audio to Google).
  await page.addInitScript(() => {
    const w = window as unknown as Record<string, unknown>;
    w.__speechApiUsed = false;
    class Poison {
      constructor() {
        w.__speechApiUsed = true;
      }
      start() {}
      stop() {}
    }
    w.SpeechRecognition = Poison;
    w.webkitSpeechRecognition = Poison;
  });
  await page.goto("/");
  await waitLanding(page);
  const mic = page.getByRole("button", { name: "Dictate (device-only speech-to-text)" });
  await mic.click();
  const note = page.locator(".composer .composerNote");
  await expect(note).toContainText(/Device-only speech-to-text is not available on this host/);
  await expect(note).toContainText(/nothing was recorded or sent/i);
  await expect(mic).toHaveAttribute("aria-pressed", "false");
  expect(
    await page.evaluate(() => (window as unknown as Record<string, unknown>).__speechApiUsed),
  ).toBe(false);
});

test("device-only dictation appends to the live draft and stop uses the native bridge", async ({
  page,
}) => {
  await page.addInitScript(() => {
    const w = window as unknown as Record<string, unknown>;
    let state = "none";
    w.__releaseDictation = () => {
      state = "result";
    };
    w.__stopped = false;
    w.vestrumAndroid = {
      log: () => {},
      startDictation: () => {
        state = "listening";
        return JSON.stringify({ started: true });
      },
      speechState: () =>
        JSON.stringify(
          state === "result"
            ? { state: "result", text: "dictated words" }
            : state === "listening"
              ? { state: "listening" }
              : { state: "none" },
        ),
      stopDictation: () => {
        w.__stopped = true;
        state = "none";
      },
    };
  });
  await page.goto("/");
  await waitLanding(page);
  const box = page.getByRole("textbox", { name: "Message Vestrum" });
  await box.fill("hello");
  const mic = page.getByRole("button", { name: "Dictate (device-only speech-to-text)" });
  await mic.click();
  await expect(page.getByRole("button", { name: "Stop dictation" })).toHaveAttribute(
    "aria-pressed",
    "true",
  );
  // Type while dictation is running: the dictated text must be APPENDED to
  // the live draft (no stale-closure clobber of what was typed meanwhile).
  await box.pressSequentially(" typing", { delay: 10 });
  await page.evaluate(
    () => (window as unknown as { __releaseDictation: () => void }).__releaseDictation(),
  );
  await expect(box).toHaveValue("hello typing dictated words", { timeout: 8000 });
  // Stop routes through the native bridge (stopDictation), not the browser.
  await page.getByRole("button", { name: "Dictate (device-only speech-to-text)" }).click();
  await page.getByRole("button", { name: "Stop dictation" }).click();
  await expect(page.getByRole("button", { name: "Dictate (device-only speech-to-text)" })).toHaveAttribute(
    "aria-pressed",
    "false",
  );
  expect(await page.evaluate(() => (window as unknown as Record<string, unknown>).__stopped)).toBe(true);
});

test("history is bound to the owning vault", async ({ page }) => {
  await mockEngine(page);
  await send(page, "When is the revised departure?");
  await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
  await openDrawer(page);
  await expect(page.locator(".threadItem", { hasText: /When is the revised departure/ })).toBeVisible();
  // replace the vault: clear session
  await nav(page, "Vault");
  await page.getByRole("button", { name: "Clear session" }).click();
  await page.getByRole("button", { name: "Confirm clear session" }).click();
  await expect(page.getByText(/0 sources in memory/)).toBeVisible();
  await page.getByRole("button", { name: "Chat", exact: true }).click();
  await waitLanding(page);
  // the old thread is gone with the vault that owned it
  await openDrawer(page);
  await expect(page.locator(".threadItem")).toHaveCount(0);
});
