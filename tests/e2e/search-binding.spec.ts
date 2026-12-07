import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";

// Second-cycle regression: search results must render only when bound to the
// exact active query, the current desk generation and a still-reviewed
// source. The shim below is test-environment only (page.addInitScript): it
// wraps window.Worker so the test can hold worker *responses* for the
// "passages"/"search" ops and deliver them later, deterministically
// simulating delayed worker result delivery. No product debug switch is
// involved and all data is the built-in synthetic sample.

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

async function installDeliveryDelay(page: Page) {
  await page.addInitScript(() => {
    const Native = window.Worker;
    const held: { deliver: () => void }[] = [];

    const w = window as unknown as Record<string, unknown> & {
      __holdOps: Set<string>;
    };
    w.__holdOps = new Set(["passages", "search"]);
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
        // holding selected ops until the test releases them.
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

test.beforeEach(async ({ page }) => {
  await installDeliveryDelay(page);
  await page.goto("/");
  await expect(
    page.getByRole("heading", { name: "The Alpine passage" }),
  ).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
});

const nav = (p: Page, n: string) =>
  p
    .getByRole("navigation")
    .getByRole("button", { name: n, exact: true })
    .click();

const REVISED = "Your revised departure is 12 December at 09:40.";

test("a delayed passage reply never paints under a newer query", async ({
  page,
}) => {
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: "Passages", exact: true }).click();
  const box = page.getByRole("textbox", { name: /passages/i });
  await box.fill("09:40");
  await waitHeld(page, 1);
  await releaseHeld(page);
  await expect(
    page.locator(".excerpt", { hasText: REVISED }).first(),
  ).toBeVisible();
  // A later query is issued while its worker reply is still held back.
  await box.fill("baggage");
  await waitHeld(page, 1);
  // The previous query's excerpts must not remain visible during the delay.
  await expect(page.locator(".excerpt")).toHaveCount(0);
  await expect(page.getByRole("status")).toHaveText("Searching passages…");
  await releaseHeld(page);
  await expect(
    page.locator(".excerpt", { hasText: "baggage" }).first(),
  ).toBeVisible();
  await expect(page.locator(".excerpt", { hasText: REVISED })).toHaveCount(0);
});

test("review exclusion drops excerpts at once, across mode switches", async ({
  page,
}) => {
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: "Passages", exact: true }).click();
  const box = page.getByRole("textbox", { name: /passages/i });
  await box.fill("09:40");
  await waitHeld(page, 1);
  await releaseHeld(page);
  const excerpt = page.locator(".excerpt", { hasText: REVISED }).first();
  await expect(excerpt).toBeVisible();
  await excerpt.click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Exclude from answers" }).click();
  await expect(dialog).toHaveCount(0);
  // The exclusion refreshed the desk and the re-run reply is held: the
  // excluded snippet must already be gone, not after the reply arrives.
  await waitHeld(page, 1);
  await expect(page.locator(".excerpt")).toHaveCount(0);
  await releaseHeld(page);
  await expect(page.locator(".excerpt")).toHaveCount(0);
  await expect(page.getByText("No matching passages.")).toBeVisible();
  // Switching review mode must not resurrect the excluded snippet.
  await page.getByRole("button", { name: "Awaiting review (1)" }).click();
  await expect(
    page.getByRole("button", { name: /A new departure for Chur/ }),
  ).toBeVisible();
  await page.getByRole("button", { name: "Show reviewed sources" }).click();
  await waitHeld(page, 1);
  await expect(page.locator(".excerpt")).toHaveCount(0);
  await releaseHeld(page);
  await expect(page.locator(".excerpt")).toHaveCount(0);
  // Switching to source search must not list the excluded source either.
  await page.getByRole("button", { name: "Sources", exact: true }).click();
  await expect(page.locator(".excerpt")).toHaveCount(0);
  const srcBox = page.getByRole("textbox", { name: "Search reviewed sources" });
  await srcBox.fill("departure");
  await waitHeld(page, 1);
  await releaseHeld(page);
  await expect(
    page.getByRole("button", { name: /A new departure for Chur/ }),
  ).toHaveCount(0);
  await expect(
    page.getByRole("button", { name: /Your Alpine passage is booked/ }),
  ).toBeVisible();
});

test("source search hits drop at the desk boundary on exclusion", async ({
  page,
}) => {
  await nav(page, "Knowledge");
  const srcBox = page.getByRole("textbox", { name: "Search reviewed sources" });
  await srcBox.fill("new departure");
  await waitHeld(page, 1);
  await releaseHeld(page);
  const row = page.getByRole("button", { name: /A new departure for Chur/ });
  await expect(row).toBeVisible();
  await row.click();
  const dialog = page.getByRole("dialog");
  await dialog.getByRole("button", { name: "Exclude from answers" }).click();
  await expect(dialog).toHaveCount(0);
  // The search re-run after exclusion is held; the stale hit must be gone.
  await waitHeld(page, 1);
  await expect(
    page.getByRole("button", { name: /A new departure for Chur/ }),
  ).toHaveCount(0);
  await releaseHeld(page);
  await expect(
    page.getByRole("button", { name: /A new departure for Chur/ }),
  ).toHaveCount(0);
});
