import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";
import { bootDesk, openIntelligence } from "./landing";

// Deterministic delayed-worker coverage for citation resolution: the shim
// below is test-environment only (page.addInitScript) — it wraps
// window.Worker so the test can hold "resolve" *responses* and deliver them
// later, simulating a worker reply that lands after the user excluded or
// removed the source, navigated away, or opened something else. An obsolete
// response must never reopen or replace the current reader. No product debug
// switch is involved and all data is the built-in synthetic sample.

const test = base.extend<{ observed: void }>({
  observed: [
    async ({ page, context }, use) => {
      const errors: string[] = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      page.on("console", (e) => {
        if (e.type() === "error") errors.push(e.text());
      });
      const bad = watchLoopback(context);
      await use();
      expect(errors).toEqual([]);
      expect(bad).toEqual([]);
    },
    { auto: true },
  ],
});

type Shim = {
  __heldCount: () => number;
  __releaseHeld: () => void;
};

async function installResolveDelay(page: Page) {
  await page.addInitScript(() => {
    const Native = window.Worker;
    const held: { deliver: () => void }[] = [];
    const w = window as unknown as Record<string, unknown> & {
      __holdOps: Set<string>;
    };
    w.__holdOps = new Set(["resolve"]);
    w.__heldCount = () => held.length;
    w.__releaseHeld = () => {
      for (const h of held.splice(0)) h.deliver();
    };
    window.Worker = class extends Native {
      constructor(url: string | URL, options?: WorkerOptions) {
        super(url, options);
        const self = this;
        const requests = new Map<number, { op?: string }>();
        // Registered before the app assigns worker.onmessage, so this
        // listener is the single delivery point for worker results: it
        // blocks the native handler dispatch and replays it manually,
        // holding "resolve" responses until the test releases them.
        this.addEventListener("message", (ev: MessageEvent) => {
          ev.stopImmediatePropagation();
          const id = (ev.data as { id?: number } | null)?.id;
          const req = typeof id === "number" ? requests.get(id) : undefined;
          const deliver = () => {
            const fn = self.onmessage;
            if (typeof fn === "function") fn.call(self, ev);
          };
          if (req?.op && w.__holdOps.has(req.op)) {
            held.push({ deliver });
          } else deliver();
        });
        const post = this.postMessage.bind(this);
        this.postMessage = ((message: unknown, ...rest: unknown[]) => {
          const id = (message as { id?: number } | null)?.id;
          if (typeof id === "number")
            requests.set(id, message as { op?: string });
          return Reflect.apply(post, this, [message, ...rest]);
        }) as typeof Worker.prototype.postMessage;
      }
    } as unknown as typeof Worker;
  });
}

const heldCount = (page: Page) =>
  page.evaluate(() => (window as unknown as Shim).__heldCount());
const releaseHeld = (page: Page) =>
  page.evaluate(() => (window as unknown as Shim).__releaseHeld());
const waitHeld = (page: Page, n: number) =>
  expect
    .poll(() => heldCount(page), { timeout: 8000 })
    .toBeGreaterThanOrEqual(n);
// The shim delivers synchronously inside releaseHeld; this lets the promise
// chain and React state flush before absence assertions run.
const settle = (page: Page) =>
  page.evaluate(() => new Promise((r) => setTimeout(r, 50)));

test.beforeEach(async ({ page }) => {
  await installResolveDelay(page);
  await bootDesk(page);
});

const nav = (p: Page, n: string) =>
  p
    .getByRole("navigation")
    .getByRole("button", { name: n, exact: true })
    .click();

const REVISED = "Your revised departure is 12 December at 09:40.";
const EARLIER = "Departure: 12 December at 08:15";

async function askWhatChanged(page: Page) {
  await page
    .getByRole("button", { name: "What changed?", exact: true })
    .click();
  await expect(
    page.getByRole("button", { name: /09:40 Read supporting passage/ }),
  ).toBeVisible();
}

test("a delayed citation response never opens the reader after navigation", async ({
  page,
}) => {
  await askWhatChanged(page);
  await page
    .getByRole("button", { name: /09:40 Read supporting passage/ })
    .click();
  await waitHeld(page, 1);
  // Navigation happens while the citation is still being resolved.
  await nav(page, "Knowledge");
  await releaseHeld(page);
  await settle(page);
  await expect(page.locator("dialog")).toHaveCount(0);
  await page.waitForTimeout(150);
  expect(await page.locator("dialog").count()).toBe(0);
  // The guard only drops obsolete responses: a fresh click still opens.
  // Reaching Intelligence via Life -> file tile re-selects the file (which
  // clears the previous answer), so the question is asked again.
  await openIntelligence(page);
  await askWhatChanged(page);
  await page
    .getByRole("button", { name: /09:40 Read supporting passage/ })
    .click();
  await waitHeld(page, 1);
  await releaseHeld(page);
  await expect(page.locator("mark")).toHaveText(REVISED);
});

test("a delayed citation response never replaces a browsing reader", async ({
  page,
}) => {
  await askWhatChanged(page);
  await page
    .getByRole("button", { name: /09:40 Read supporting passage/ })
    .click();
  await waitHeld(page, 1);
  // Ordinary source browsing (read, no locator) opens its own reader while
  // the citation response is still held back.
  const row = page.locator("aside .sourceRow").first();
  const subject = await row.locator("b").textContent();
  await row.click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await expect(page.locator("mark")).toHaveCount(0);
  await releaseHeld(page);
  await settle(page);
  // The obsolete citation response must not replace the current reader.
  await expect(page.locator("dialog")).toHaveCount(1);
  await expect(page.locator("mark")).toHaveCount(0);
  await expect(page.getByRole("dialog").locator("h2")).toHaveText(
    subject ?? "",
  );
  await page.waitForTimeout(150);
  expect(await page.locator("dialog").count()).toBe(1);
  expect(await page.locator("mark").count()).toBe(0);
});

test("excluding the source while a citation resolves never reopens the reader", async ({
  page,
}) => {
  await askWhatChanged(page);
  await page
    .getByRole("button", { name: /09:40 Read supporting passage/ })
    .click();
  await waitHeld(page, 1);
  // Exclude the cited source through ordinary browsing while its citation
  // response is still held back.
  await nav(page, "Knowledge");
  await page
    .getByRole("button", { name: /A new departure for Chur/ })
    .first()
    .click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.getByRole("button", { name: "Exclude from answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await releaseHeld(page);
  await settle(page);
  await expect(page.locator("dialog")).toHaveCount(0);
  await page.waitForTimeout(150);
  expect(await page.locator("dialog").count()).toBe(0);
  // The exclusion is live: the source now waits for review again.
  await page.getByRole("button", { name: "Awaiting review (1)" }).click();
  await expect(
    page.getByRole("button", { name: /A new departure for Chur/ }),
  ).toBeVisible();
});

test("removing the source while a citation resolves never reopens the reader", async ({
  page,
}) => {
  await askWhatChanged(page);
  await page
    .getByRole("button", { name: /09:40 Read supporting passage/ })
    .click();
  await waitHeld(page, 1);
  // Remove the cited source through ordinary browsing while its citation
  // response is still held back.
  await nav(page, "Knowledge");
  const row = page.getByRole("button", { name: /A new departure for Chur/ });
  await row.first().click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.getByRole("button", { name: "Remove source" }).click();
  await page.getByRole("button", { name: "Confirm removal" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await releaseHeld(page);
  await settle(page);
  await expect(page.locator("dialog")).toHaveCount(0);
  await page.waitForTimeout(150);
  expect(await page.locator("dialog").count()).toBe(0);
  await expect(row).toHaveCount(0);
});

test("only the latest citation click may open the reader", async ({ page }) => {
  await askWhatChanged(page);
  // Two citations are clicked while both resolve responses are held back;
  // releasing them delivers the older response first.
  await page
    .getByRole("button", { name: /09:40 Read supporting passage/ })
    .click();
  await page
    .getByRole("button", { name: /Earlier · 12 December at 08:15/ })
    .click();
  await waitHeld(page, 2);
  await releaseHeld(page);
  // The obsolete 09:40 response is dropped; the reader shows the earlier
  // value from the second click, exactly once.
  await expect(page.locator("dialog")).toHaveCount(1);
  await expect(page.locator("mark")).toHaveCount(1);
  await expect(page.locator("mark")).toHaveText(EARLIER);
});
