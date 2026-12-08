// Native-host engine pin tests: a mocked `window.vestrumAndroid` (as the
// Android debug shell injects) delivers a pinned LiteRT-LM identity, and a
// mocked loopback engine serves exactly that id plus its provenance digest.
// The Rust core must pin every check to the host-supplied identity — the
// compile-time Mac default no longer matches — while the transport policy
// (loopback-only, bounded, redirect-denied) is unchanged. Runs fully offline.
import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";
import { nav, waitLanding } from "./nav";

const MAC_MODEL = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";
const PIN_SHA =
  "662dd1c3d844081ccfaaac8ee26daf477788f08aedbc7588d52465296064de64";
const PIN_MODEL = `litertlm/LFM3-1.7B_mixed_int4_ekv4096.litertlm@sha256:${PIN_SHA}`;
// Clean display name the UI shows for the pinned model (raw id/hash stay hidden).
const PIN_NAME = "LFM3-1.7B-int4";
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

/// Install a fake native host before any page script runs.
async function installNativeHost(
  page: Page,
  opts: { identity: string; state: string; models: string },
) {
  await page.addInitScript(
    (o) => {
      (window as unknown as Record<string, unknown>).vestrumAndroid = {
        log: () => {},
        engineIdentity: () => o.identity,
        engineState: () => o.state,
        listModels: () => o.models,
        selectModel: (name: string) =>
          JSON.stringify({ started: true, name }),
        pickModelFolder: () => {},
      };
    },
    opts,
  );
}

function modelsBody(model: string, sha256?: string) {
  return JSON.stringify({
    object: "list",
    data: [{ id: model, object: "model", ...(sha256 ? { sha256 } : {}) }],
  });
}
function chatBody(content: string | null, model = PIN_MODEL, finish = "stop") {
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

async function mockEngine(
  page: Page,
  chat: (postData: string | null) => { status?: number; body: string },
  models: { status?: number; body: string } = {
    status: 200,
    body: modelsBody(PIN_MODEL, PIN_SHA),
  },
) {
  const posts: string[] = [];
  await page.route(SPLASH + "/**", async (route) => {
    const req = route.request();
    if (req.method() === "OPTIONS")
      return route.fulfill({ status: 204, headers: CORS, body: "" });
    if (req.url() === SPLASH + "/v1/models")
      return route.fulfill({
        status: models.status ?? 200,
        contentType: "application/json",
        headers: CORS,
        body: models.body,
      });
    if (req.url() === SPLASH + "/v1/chat/completions") {
      const post = req.postData();
      posts.push(post ?? "");
      const r = chat(post);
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
  await waitLanding(page);
  await page.evaluate(() => document.fonts.ready);
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: "Ask", exact: true }).click();
  await expect(page.getByText(/On-device model/)).toBeVisible();
}

const HOST_STATE = JSON.stringify({
  state: "ready",
  file: "LFM3-1.7B_mixed_int4_ekv4096.litertlm",
  bytes: 1441693696,
  sha256: PIN_SHA,
  model: PIN_MODEL,
});
const HOST_MODELS = JSON.stringify([
  {
    name: "LFM3-1.7B_mixed_int4_ekv4096.litertlm",
    display: "LFM3-1.7B-int4",
    size: 1441693696,
    pinned: true,
    active: false,
  },
]);

test.beforeEach(async ({ page }) => {
  await installNativeHost(page, {
    identity: JSON.stringify({ model: PIN_MODEL, sha256: PIN_SHA }),
    state: HOST_STATE,
    models: HOST_MODELS,
  });
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await page.evaluate(() => document.fonts.ready);
});

test("native pin: status, ask and citation all use the host-pinned litertlm identity", async ({
  page,
}) => {
  const posts = await mockEngine(page, (post) => ({
    body: chatBody(oracle(post!, "12 December at 09:40")),
  }));
  await openAsk(page);
  await expect(page.locator(".splashStatus")).toContainText(
    "Ready · " + PIN_NAME,
  );
  await page
    .getByRole("textbox", { name: "Ask the on-device engine" })
    .fill("When is the revised departure?");
  await page.getByRole("button", { name: "Ask engine", exact: true }).click();
  const panel = page.locator(".splashResult.answered");
  await expect(panel).toBeVisible({ timeout: 15000 });
  await expect(panel.locator(".splashAnswer")).toHaveText("“12 December at 09:40”");
  expect(JSON.parse(posts[0]).model).toBe(PIN_MODEL);
  await panel.locator(".reqCite").first().click();
  await expect(page.locator("dialog mark")).toContainText(
    "Your revised departure is 12 December at 09:40.",
  );
});

test("native pin: a models listing without the pinned digest is not accepted", async ({
  page,
}) => {
  await mockEngine(
    page,
    (post) => ({ body: chatBody(oracle(post!, "12 December at 09:40")) }),
    { status: 200, body: modelsBody(PIN_MODEL) }, // no sha256 field
  );
  await openAsk(page);
  await expect(page.locator(".splashStatus")).toContainText("Unavailable");
  await expect(page.locator(".splashStatus")).not.toContainText("Ready");
});

test("native pin: replies naming the old Mac default model are rejected", async ({
  page,
}) => {
  await mockEngine(page, (post) => ({
    body: chatBody(oracle(post!, "12 December at 09:40"), MAC_MODEL),
  }));
  await openAsk(page);
  await page
    .getByRole("textbox", { name: "Ask the on-device engine" })
    .fill("When is the revised departure?");
  await page.getByRole("button", { name: "Ask engine", exact: true }).click();
  const panel = page.locator(".splashResult.rejected");
  await expect(panel).toBeVisible({ timeout: 15000 });
  await expect(panel).toContainText("different model");
});

test("native pin: the model picker renders in the inference sheet as a clean toggle", async ({
  page,
}) => {
  await mockEngine(page, (post) => ({
    body: chatBody(oracle(post!, "12 December at 09:40")),
  }));
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await page.getByRole("button", { name: /On phone/ }).first().click();
  const modal = page.locator("dialog").filter({ hasText: "Inference settings" });
  await expect(modal).toBeVisible();
  await expect(modal.getByRole("heading", { name: "On-device model" })).toBeVisible();
  // Clean model name only: no raw file name, no hash anywhere in the sheet.
  const radio = modal.getByRole("radio", { name: /LFM3-1.7B-int4/ });
  await expect(radio).toBeVisible();
  await expect(radio).toContainText("verified");
  const modalText = (await modal.textContent()) ?? "";
  expect(modalText).not.toContain(".litertlm");
  expect(modalText).not.toContain(PIN_SHA.slice(0, 12));
  expect(modalText).not.toContain("sha256");
  await modal.getByRole("button", { name: "Choose model folder" }).click();
  // The (mocked) host accepted the folder pick; selecting the radio reloads the pin.
  await radio.click();
  await expect(modal.locator(".splashStatus").first()).toContainText("Ready");
});
