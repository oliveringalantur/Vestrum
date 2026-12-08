// Encrypted on-device vault persistence (VADR-002 / VADR-005 / VADR-013):
// an in-memory mock of `window.vestrumAndroid`'s vault* members (backed
// by localStorage, so it survives page.reload() exactly like the Android
// SQLCipher store survives an app restart) drives the full loop —
// boot → Clear session → import synthetic .eml → mirror with reviewed:false
// → Include in answers → ask (mocked engine) → reload → persisted mail
// restored as REVIEWED (not the demo archive) with the verified chat turn
// and clickable citations → Clear session wipes it → reload restores nothing.
// The last test additionally covers bundled archive seeding (vaultSeedBundled
// into the separate "bundled-clinton" account) on a default (clinton) boot.
// Synthetic fixtures only; the bundled public archive is never loaded here
// beyond the sample pack the other specs use — and the seeding test only
// observes bridge call structure/counts, never message bodies.
import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";
import { nav, waitLanding } from "./nav";

const MODEL = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";
const SPLASH = "http://127.0.0.1:8000";
const APP = "http://127.0.0.1:4173";
const ANSWER = "Your revised departure is 12 December at 09:40.";
// Answer string inside the synthetic fixtures/challenge/courier.eml body.
const COURIER_ANSWER = "Pickup code 4471";

const test = base.extend<{ observed: void }>({
  observed: [
    async ({ page, context }, use) => {
      const errors: string[] = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      page.on("console", (msg) => {
        if (msg.type() === "error" && !/Failed to load resource|net::ERR/.test(msg.text()))
          errors.push(msg.text());
      });
      const bad = watchLoopback(context);
      await use();
      expect(errors).toEqual([]);
      expect(bad).toEqual([]);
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

async function mockEngine(page: Page, answer: string = ANSWER) {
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
      const body = JSON.parse(post);
      const content = post.includes("keyword expander")
        ? JSON.stringify({ terms: ["departure", "rail", "chur", "platform", "revised"] })
        : oracle(post, answer);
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
}

/** Install the in-memory mock of the Android vault bridge. localStorage
 *  survives page.reload(), so the mock state persists across reloads exactly
 *  like the on-device encrypted store across app restarts. Call recording
 *  lives on `window.__vaultCalls` (per page load). The bundled archive
 *  account ("bundled-clinton") is kept in a separate localStorage key, like
 *  the native store keeps it in a separate account. */
async function installVaultMock(page: Page) {
  await page.addInitScript(() => {
    const KEY = "mock.vault.v1";
    const BKEY = "mock.vault.bundled.v1";
    type Item = { external_id: string; raw_eml_base64: string; reviewed: boolean };
    const readItems = (): Item[] => {
      try {
        return JSON.parse(localStorage.getItem(KEY) ?? "[]");
      } catch {
        return [];
      }
    };
    const writeItems = (items: Item[]) => localStorage.setItem(KEY, JSON.stringify(items));
    const readBundled = (): Item[] => {
      try {
        return JSON.parse(localStorage.getItem(BKEY) ?? "[]");
      } catch {
        return [];
      }
    };
    const writeBundled = (items: Item[]) => localStorage.setItem(BKEY, JSON.stringify(items));
    const calls = () => ((window as unknown as Record<string, unknown>).__vaultCalls ??= []) as unknown[][];
    (window as unknown as Record<string, unknown>).vestrumAndroid = {
      vaultStatus: () => {
        calls().push(["vaultStatus"]);
        return JSON.stringify({
          ready: true,
          schemaVersion: "2",
          counts: { occurrences: readItems().length + readBundled().length },
          accounts: {
            "local-owner": readItems().length,
            "bundled-clinton": readBundled().length,
          },
        });
      },
      vaultLoadPersisted: () => {
        calls().push(["vaultLoadPersisted"]);
        return JSON.stringify({
          ready: true,
          items: readItems().map((it) => ({
            occurrence_id: "occ:" + it.external_id,
            external_id: it.external_id,
            reviewed: it.reviewed,
            raw_eml_base64: it.raw_eml_base64,
          })),
        });
      },
      vaultSaveEml: (externalId: string, rawEmlBase64: string, reviewed: boolean) => {
        calls().push(["vaultSaveEml", externalId, reviewed]);
        const items = readItems();
        const at = items.findIndex((i) => i.external_id === externalId);
        const entry = { external_id: externalId, raw_eml_base64: rawEmlBase64, reviewed };
        if (at >= 0) items[at] = entry;
        else items.push(entry);
        writeItems(items);
        return JSON.stringify({ ok: true, occurrence_id: "occ:" + externalId });
      },
      vaultSetReviewed: (externalId: string, reviewed: boolean) => {
        calls().push(["vaultSetReviewed", externalId, reviewed]);
        const items = readItems();
        const it = items.find((i) => i.external_id === externalId);
        if (it) it.reviewed = reviewed;
        writeItems(items);
        return JSON.stringify({ ok: true });
      },
      vaultDeleteSource: (externalId: string) => {
        calls().push(["vaultDeleteSource", externalId]);
        writeItems(readItems().filter((i) => i.external_id !== externalId));
        return JSON.stringify({ ok: true });
      },
      vaultClear: () => {
        calls().push(["vaultClear"]);
        const removed = readItems().length;
        writeItems([]);
        // The bundled account is never wiped by Clear session.
        return JSON.stringify({ ok: true, removed });
      },
      // Hybrid (lexical + on-device semantic) vault search mock (ING-598 /
      // VADR-018). Deliberately returns hits for EVERY stored item — the
      // review gate must be enforced Rust-side, not trusted from the bridge.
      vaultSearchHybrid: (query: string, limit: number) => {
        calls().push(["vaultSearchHybrid", query, limit]);
        const hits = readItems().slice(0, Math.max(1, limit)).map((it) => {
          const text = atob(it.raw_eml_base64);
          return {
            external_id: it.external_id,
            occurrence_id: "occ:" + it.external_id,
            start: 0,
            end: text.length,
            text: text.slice(0, 400),
            rrf_score: 0.9,
          };
        });
        return JSON.stringify({ ready: true, encoderId: "mock-encoder@256d", hits });
      },
      // Bundled archive seeding mock: idempotent by external_id, stored in
      // the separate bundled account (never in the local one).
      vaultSeedBundled: (itemsJson: string) => {
        calls().push(["vaultSeedBundled", itemsJson]);
        try {
          const items = JSON.parse(itemsJson) as Item[];
          const bundled = readBundled();
          let seeded = 0;
          for (const it of items) {
            if (it && typeof it.external_id === "string" && !bundled.some((b) => b.external_id === it.external_id)) {
              bundled.push({ external_id: it.external_id, raw_eml_base64: it.raw_eml_base64, reviewed: it.reviewed });
              seeded++;
            }
          }
          writeBundled(bundled);
          return JSON.stringify({ ok: true, seeded, total: bundled.length });
        } catch (e) {
          return JSON.stringify({ ok: false, error: String(e) });
        }
      },
    };
  });
}

async function vaultCalls(page: Page, op: string): Promise<unknown[][]> {
  return page.evaluate((o) => {
    const calls = ((window as unknown as Record<string, unknown>).__vaultCalls ?? []) as unknown[][];
    return calls.filter((c) => c[0] === o);
  }, op);
}

async function send(page: Page, text: string) {
  await page.getByRole("textbox", { name: "Message Vestrum" }).fill(text);
  await page.getByRole("button", { name: "Send message" }).click();
}

test("user-imported mail persists encrypted across reloads through the native vault bridge", async ({
  page,
}) => {
  await installVaultMock(page);
  await mockEngine(page);
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await page.evaluate(() => document.fonts.ready);
  // The bundled sample/demo sources are NOT written to the encrypted vault.
  expect(await vaultCalls(page, "vaultSaveEml")).toEqual([]);

  // Fresh-install semantics: Clear session wipes the (empty) encrypted vault.
  await nav(page, "Vault");
  await page.getByRole("button", { name: "Clear session" }).click();
  await page.getByRole("button", { name: "Confirm clear session" }).click();
  await expect(page.getByRole("status")).toHaveText("Session cleared.");
  expect((await vaultCalls(page, "vaultClear")).length).toBe(1);

  // Import a synthetic .eml from Vault; it is mirrored with reviewed: false.
  await page.getByLabel("Import mail").setInputFiles("fixtures/mail/rail-update.eml");
  await expect(page.getByRole("status")).toContainText(/1 new source/);
  const saves = await vaultCalls(page, "vaultSaveEml");
  expect(saves.length).toBe(1);
  const savedId = saves[0][1] as string;
  expect(typeof savedId).toBe("string");
  expect(savedId.length).toBeGreaterThan(0);
  expect(saves[0][2]).toBe(false);
  // The persisted payload is the exact raw .eml bytes (base64).
  const persisted = await page.evaluate(() => {
    const items = JSON.parse(localStorage.getItem("mock.vault.v1") ?? "[]");
    return items.map((i: { external_id: string; raw_eml_base64: string; reviewed: boolean }) => ({
      external_id: i.external_id,
      reviewed: i.reviewed,
      text: atob(i.raw_eml_base64),
    }));
  });
  expect(persisted).toHaveLength(1);
  expect(persisted[0].external_id).toBe(savedId);
  expect(persisted[0].reviewed).toBe(false);
  expect(persisted[0].text).toContain("Your revised departure is 12 December at 09:40.");

  // Review it: "Include in answers" mirrors the exact reviewed flag.
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: /Awaiting review \(1\)/ }).click();
  await page.getByRole("button", { name: /A new departure for Chur/ }).click();
  await expect(page.getByRole("dialog", { name: "Original correspondence" })).toBeVisible();
  await page.getByRole("button", { name: "Include in answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  const reviews = await vaultCalls(page, "vaultSetReviewed");
  expect(reviews).toEqual([["vaultSetReviewed", savedId, true]]);

  // Ask a question with the mocked engine; a grounded cited answer appears.
  await nav(page, "Chat");
  await send(page, "When is the revised departure?");
  await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
  await expect(page.locator(".turn.phase-verified .verifiedAnswer")).toContainText(
    "12 December at 09:40",
  );

  // Reload (an Android WebView restart): the persisted synthetic .eml is
  // restored as REVIEWED — NOT the demo archive — and no re-mirror happens.
  // (The restored verified thread replaces the landing hero, so wait on the
  // composer, exactly like the other persistence specs do after a reload.)
  await page.reload();
  await expect(page.getByRole("textbox", { name: "Message Vestrum" })).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  expect(await vaultCalls(page, "vaultSaveEml")).toEqual([]);
  await nav(page, "Vault");
  await expect(page.getByText(/1 sources saved encrypted on this device/)).toBeVisible();
  await nav(page, "Knowledge");
  await expect(page.getByRole("button", { name: /A new departure for Chur/ })).toBeVisible();
  // The sample pack is NOT what booted: none of its other subjects appear.
  await expect(page.getByRole("button", { name: /Your Alpine passage is booked/ })).toHaveCount(0);

  // The verified chat turn is restored with the same vault fingerprint, and
  // its citation still opens the SourceReader with the validated highlight.
  await nav(page, "Chat");
  await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
  await expect(page.locator(".chatTurns .userTurn")).toHaveText("When is the revised departure?");
  await expect(page.locator(".turn.phase-verified .verifiedAnswer")).toContainText(
    "12 December at 09:40",
  );
  await page.locator(".turn.phase-verified .reqCite").first().click();
  await expect(page.locator("dialog[open] mark")).toContainText(
    "Your revised departure is 12 December at 09:40.",
  );
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog[open]")).toHaveCount(0);

  // Clear session wipes the encrypted vault too; a reload restores nothing.
  await nav(page, "Vault");
  await page.getByRole("button", { name: "Clear session" }).click();
  await page.getByRole("button", { name: "Confirm clear session" }).click();
  await expect(page.getByRole("status")).toHaveText("Session cleared.");
  expect((await vaultCalls(page, "vaultClear")).length).toBe(1);
  await page.reload();
  await waitLanding(page);
  await nav(page, "Vault");
  // Back to the bundled sample pack — the synthetic .eml is NOT restored.
  await expect(page.getByText(/6 sources in memory/)).toBeVisible();
  await nav(page, "Chat");
  await expect(page.locator(".turn.phase-verified")).toHaveCount(0);
});

test("removing a persisted source mirrors the deletion and it is not restored after reload", async ({
  page,
}) => {
  await installVaultMock(page);
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await nav(page, "Vault");
  await page.getByRole("button", { name: "Clear session" }).click();
  await page.getByRole("button", { name: "Confirm clear session" }).click();
  await expect(page.getByRole("status")).toHaveText("Session cleared.");
  // A synthetic challenge message that is NOT part of the sample pack.
  await page.getByLabel("Import mail").setInputFiles("fixtures/challenge/invoice.eml");
  await expect(page.getByRole("status")).toContainText(/1 new source/);
  const saves = await vaultCalls(page, "vaultSaveEml");
  expect(saves.length).toBe(1);
  const savedId = saves[0][1] as string;
  // Review it so it is a persisted reviewed source.
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: /Awaiting review \(1\)/ }).click();
  await page.getByRole("button", { name: /Facture pour décembre/ }).click();
  await page.getByRole("button", { name: "Include in answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  // Remove source from the reviewed list: the deletion is mirrored.
  await page.getByRole("button", { name: "Show reviewed sources" }).click();
  await page.getByRole("button", { name: /Facture pour décembre/ }).click();
  await page.getByRole("button", { name: "Remove source" }).click();
  await page.getByRole("button", { name: "Confirm removal" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  expect(await vaultCalls(page, "vaultDeleteSource")).toEqual([["vaultDeleteSource", savedId]]);
  expect(
    await page.evaluate(() => (localStorage.getItem("mock.vault.v1") ?? "[]")),
  ).toBe("[]");
  // After a reload the removed message is NOT restored; the sample pack boots.
  await page.reload();
  await waitLanding(page);
  await nav(page, "Vault");
  await expect(page.getByText(/6 sources in memory/)).toBeVisible();
  await nav(page, "Knowledge");
  await expect(page.getByRole("button", { name: /Facture pour décembre/ })).toHaveCount(0);
});

test("on-device hybrid vault hints rescue a zero-word-overlap chat question", async ({
  page,
}) => {
  await installVaultMock(page);
  await mockEngine(page, COURIER_ANSWER);
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await nav(page, "Vault");
  await page.getByRole("button", { name: "Clear session" }).click();
  await page.getByRole("button", { name: "Confirm clear session" }).click();
  await expect(page.getByRole("status")).toHaveText("Session cleared.");
  // Import the synthetic courier .eml (its body shares ZERO words with the
  // question asked below) and review it.
  await page.getByLabel("Import mail").setInputFiles("fixtures/challenge/courier.eml");
  await expect(page.getByRole("status")).toContainText(/1 new source/);
  const saves = await vaultCalls(page, "vaultSaveEml");
  expect(saves.length).toBe(1);
  const savedId = saves[0][1] as string;
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: /Awaiting review \(1\)/ }).click();
  await page.getByRole("button", { name: /Parcel notification/ }).click();
  await page.getByRole("button", { name: "Include in answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  expect(await vaultCalls(page, "vaultSetReviewed")).toEqual([["vaultSetReviewed", savedId, true]]);

  // Ask a zero-word-overlap question: lexical retrieval alone would be empty.
  await nav(page, "Chat");
  await send(page, "What did the courier say?");
  // The reviewed hint fed Rust prepare: a verified, cited answer grounded in
  // the semantically matched reviewed source appears.
  await expect(page.locator(".turn.phase-verified")).toBeVisible({ timeout: 15000 });
  await expect(page.locator(".turn.phase-verified .verifiedAnswer")).toContainText(
    COURIER_ANSWER,
  );
  // The native hybrid search was consulted with the exact question...
  const hybridCalls = await vaultCalls(page, "vaultSearchHybrid");
  expect(hybridCalls.length).toBeGreaterThan(0);
  expect(hybridCalls[0][1]).toBe("What did the courier say?");
  // The citation opens the original with the validated highlight (Rust's
  // commit() verification stayed 100% authoritative).
  await page.locator(".turn.phase-verified .reqCite").first().click();
  await expect(page.locator("dialog[open] mark")).toContainText(COURIER_ANSWER);
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog[open]")).toHaveCount(0);
});

test("a hybrid vault hint pointing at an unreviewed source fails closed", async ({ page }) => {
  await installVaultMock(page);
  await mockEngine(page, COURIER_ANSWER);
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await nav(page, "Vault");
  await page.getByRole("button", { name: "Clear session" }).click();
  await page.getByRole("button", { name: "Confirm clear session" }).click();
  await expect(page.getByRole("status")).toHaveText("Session cleared.");
  // Import the synthetic .eml but do NOT review it: it stays unreviewed.
  await page.getByLabel("Import mail").setInputFiles("fixtures/challenge/courier.eml");
  await expect(page.getByRole("status")).toContainText(/1 new source/);
  const saves = await vaultCalls(page, "vaultSaveEml");
  expect(saves.length).toBe(1);
  expect(saves[0][2]).toBe(false);

  await nav(page, "Chat");
  await send(page, "What did the courier say?");
  // Rust strictly ignored the hint: with no reviewed sources at all the ask
  // fails closed and no verified answer is ever produced.
  await expect(page.locator(".turn.phase-error")).toBeVisible({ timeout: 15000 });
  await expect(page.locator(".turn.phase-error [role=alert]")).toContainText(
    /No eligible reviewed excerpts/,
  );
  await expect(page.locator(".turn.phase-verified")).toHaveCount(0);
  await expect(page.locator(".turn .reqCite")).toHaveCount(0);
  // The mock bridge DID return the unreviewed source id as a hybrid hit...
  const hybridCalls = await vaultCalls(page, "vaultSearchHybrid");
  expect(hybridCalls.length).toBeGreaterThan(0);
  expect(hybridCalls[0][1]).toBe("What did the courier say?");
});

// Bundled archive seeding (ING-598 / VADR-018): when the default boot loads
// the bundled archive (vaultKind "clinton") and the native host exposes
// vaultSeedBundled, the desk mirrors every booted source's exact raw .eml
// into the separate "bundled-clinton" account in bounded batches (24 per
// call), exactly once per population — and skips re-seeding entirely when
// vaultStatus already reports the bundled account as fully populated. The
// test only observes bridge call structure and counts, never message bodies.
test("bundled archive boot seeds the native vault once and skips re-seeding when already populated", async ({
  page,
}) => {
  await installVaultMock(page);
  await mockEngine(page);
  // Default boot (no ?fixture=sample): vaultKind "clinton".
  await page.goto(APP);
  await waitLanding(page);
  await page.evaluate(() => document.fonts.ready);
  // Bundled sources are NOT mirrored into the local user account.
  expect(await vaultCalls(page, "vaultSaveEml")).toEqual([]);
  // The booted source count, read from the page chrome (a number only).
  await nav(page, "Vault");
  const countText = await page.locator(".edition span").textContent();
  const sourceCount = Number((countText ?? "").match(/(\d+)/)?.[1] ?? "0");
  expect(sourceCount).toBeGreaterThan(0);
  // Seeding runs in the background; wait until the bounded batches have
  // covered every booted source exactly once.
  await expect
    .poll(
      async () => {
        const cs = await vaultCalls(page, "vaultSeedBundled");
        return cs.reduce((n, c) => n + (JSON.parse(c[1] as string) as unknown[]).length, 0);
      },
      { timeout: 20000 },
    )
    .toBe(sourceCount);
  // Every seed call is a JSON array of at most 24 {external_id,
  // raw_eml_base64, reviewed} items; together they cover each booted source
  // exactly once (ceil(count / 24) calls).
  const seedCalls = await vaultCalls(page, "vaultSeedBundled");
  expect(seedCalls.length).toBe(Math.ceil(sourceCount / 24));
  let totalItems = 0;
  for (const c of seedCalls) {
    const items = JSON.parse(c[1] as string) as {
      external_id: string;
      raw_eml_base64: string;
      reviewed: boolean;
    }[];
    expect(Array.isArray(items)).toBe(true);
    expect(items.length).toBeLessThanOrEqual(24);
    expect(items.length).toBeGreaterThan(0);
    for (const it of items) {
      expect(typeof it.external_id).toBe("string");
      expect(it.external_id.length).toBeGreaterThan(0);
      expect(typeof it.raw_eml_base64).toBe("string");
      expect(it.raw_eml_base64.length).toBeGreaterThan(0);
      expect(it.reviewed).toBe(true);
    }
    totalItems += items.length;
  }
  expect(totalItems).toBe(sourceCount);
  // The mock's bundled account now holds exactly the booted sources.
  const bundledStored = await page.evaluate(
    () => JSON.parse(localStorage.getItem("mock.vault.bundled.v1") ?? "[]").length,
  );
  expect(bundledStored).toBe(sourceCount);

  // Reload (an Android app restart): the bundled account is already fully
  // populated (vaultStatus accounts), so seeding is skipped completely.
  await page.reload();
  await waitLanding(page);
  await page.evaluate(() => document.fonts.ready);
  // Give any (incorrect) seeding pass time to fire before asserting absence.
  await page.waitForTimeout(2000);
  expect(await vaultCalls(page, "vaultSeedBundled")).toEqual([]);
  expect(await vaultCalls(page, "vaultSaveEml")).toEqual([]);
  // Clear session only wipes the local account; the bundled account survives.
  await nav(page, "Vault");
  await page.getByRole("button", { name: "Clear session" }).click();
  await page.getByRole("button", { name: "Confirm clear session" }).click();
  await expect(page.getByRole("status")).toHaveText("Session cleared.");
  expect((await vaultCalls(page, "vaultClear")).length).toBe(1);
  const bundledAfterClear = await page.evaluate(
    () => JSON.parse(localStorage.getItem("mock.vault.bundled.v1") ?? "[]").length,
  );
  expect(bundledAfterClear).toBe(sourceCount);
});
