import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";

// Requests mode (Knowledge → Requests): the correspondence audit over
// reviewed mail. DOM/text assertions only — no screenshots, so the protected
// pixel baselines are untouched. All imported mail is synthetic
// (experiments/correspondence-delivery/e2e/*.eml).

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

test.beforeEach(async ({ page }) => {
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

const E2E = "experiments/correspondence-delivery/e2e/";
const ASK_TEXT = "Could you confirm which berth is assigned to slip 12?";
const REPLY_TEXT = "Yes, slip 12 is assigned to berth B-12 in the west basin.";

async function clearSession(page: Page) {
  await nav(page, "Vault");
  await page.getByRole("button", { name: "Clear session" }).click();
  await page.getByRole("button", { name: "Confirm clear session" }).click();
  await expect(page.getByText(/0 sources in memory/)).toBeVisible();
}

async function importMail(page: Page, file: string) {
  await nav(page, "Vault");
  await page.getByLabel("Import mail").setInputFiles(E2E + file);
  await expect(page.getByRole("status")).toHaveText(
    "1 new source(s) imported.",
  );
}

async function includeSource(page: Page, subject: RegExp) {
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: /Awaiting review/ }).click();
  await page.getByRole("button", { name: subject }).click();
  await page.getByRole("button", { name: "Include in answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await page.getByRole("button", { name: "Show reviewed sources" }).click();
}

async function openRequests(page: Page) {
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: "Requests", exact: true }).click();
}

test("requests mode lists open requests, flips to answered on a reviewed reply, and citations open exact highlights", async ({
  page,
}) => {
  await clearSession(page);
  await importMail(page, "ask.eml");
  await importMail(page, "unreviewed.eml");
  // Unreviewed mail is imported but not reviewed: none of its requests (nor
  // the unreviewed asker's) may be listed.
  await openRequests(page);
  await expect(page.getByText("No requests among reviewed sources.")).toBeVisible();
  await expect(page.getByText(/depot gate code/)).toHaveCount(0);
  await expect(page.getByText(/which berth/)).toHaveCount(0);
  // Include the asker: its request shows as Open with a Request citation.
  await includeSource(page, /Dec Berth enquiry$/);
  await expect(page.getByText(/Open · 1/)).toBeVisible();
  const row = page.locator(".requestRow").first();
  await expect(row.locator(".excerptText")).toHaveText(`“${ASK_TEXT}”`);
  await expect(row.locator(".chip")).toHaveText("Open");
  await expect(row.locator("small").last()).toContainText(
    "no reply among reviewed messages",
  );
  // The unreviewed depot question is still not listed.
  await expect(page.getByText(/depot gate code/)).toHaveCount(0);
  // The Request citation opens the original with the exact sentence marked.
  await page.getByRole("button", { name: /^Request Read the request/ }).click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await expect(page.locator("mark")).toHaveText(ASK_TEXT);
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog")).toHaveCount(0);
  // Import and include the reply: the item flips to Answered with a Reply
  // citation that opens the exact reply sentence.
  await importMail(page, "reply.eml");
  await includeSource(page, /Re: Berth enquiry$/);
  await expect(page.getByText(/Answered · 1/)).toBeVisible();
  await expect(page.getByText(/Open · 1/)).toHaveCount(0);
  const answered = page.locator(".requestRow").first();
  await expect(answered.locator(".chip")).toHaveText("Answered");
  await page.getByRole("button", { name: /^Reply Read the reply/ }).click();
  await expect(page.locator("mark")).toHaveText(REPLY_TEXT);
  // Excluding the reply source removes its answer: the item is Open again and
  // the reply sentence is gone from the list.
  await page.getByRole("button", { name: "Exclude from answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await expect(page.getByText(/Open · 1/)).toBeVisible();
  await expect(page.getByText(/Answered · 1/)).toHaveCount(0);
  await expect(page.getByRole("button", { name: /^Reply Read the reply/ })).toHaveCount(0);
  await expect(page.getByText(/west basin/)).toHaveCount(0);
});

// Deterministic fail-closed coverage for audit citations: the shim below is
// test-environment only (page.addInitScript) — it wraps window.Worker so the
// test can hold "audit" *responses*, keeping the rendered Requests report
// stale while the reply source is excluded. Clicking the stale Reply citation
// then resolves its locator against the now-excluded source in the worker,
// which must fail closed (error alert, no reader).
type Shim = {
  __heldCount: () => number;
  __releaseHeld: () => void;
};

async function installAuditHold(page: Page) {
  await page.addInitScript(() => {
    const Native = window.Worker;
    const held: { deliver: () => void }[] = [];
    const w = window as unknown as Record<string, unknown> & {
      __holdOps: Set<string>;
    };
    w.__holdOps = new Set(["audit"]);
    w.__heldCount = () => held.length;
    w.__releaseHeld = () => {
      for (const h of held.splice(0)) h.deliver();
    };
    window.Worker = class extends Native {
      constructor(url: string | URL, options?: WorkerOptions) {
        super(url, options);
        const self = this;
        const requests = new Map<number, { op?: string }>();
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
const settle = (page: Page) =>
  page.evaluate(() => new Promise((r) => setTimeout(r, 50)));

test("excluding the reply source makes its audit citation fail closed", async ({
  page,
}) => {
  await installAuditHold(page);
  await page.reload();
  await expect(
    page.getByRole("heading", { name: "The Alpine passage" }),
  ).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
  await clearSession(page);
  await importMail(page, "ask.eml");
  await importMail(page, "reply.eml");
  await includeSource(page, /Dec Berth enquiry$/);
  await includeSource(page, /Re: Berth enquiry$/);
  await openRequests(page);
  // The audit response is held, then released: the answered item renders.
  await waitHeld(page, 1);
  await releaseHeld(page);
  await expect(page.getByText(/Answered · 1/)).toBeVisible();
  // The Reply citation resolves normally while the source is reviewed.
  await page.getByRole("button", { name: /^Reply Read the reply/ }).click();
  await expect(page.locator("mark")).toHaveText(REPLY_TEXT);
  // Exclude the reply source from the reader. The audit refetch is held, so
  // the stale answered row (with its Reply button) is still rendered.
  await page.getByRole("button", { name: "Exclude from answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await waitHeld(page, 1);
  // Clicking the stale Reply citation now resolves against the excluded
  // source in the worker: fail closed — error alert, no reader.
  await page.getByRole("button", { name: /^Reply Read the reply/ }).click();
  await expect(page.getByRole("alert")).toContainText("excluded");
  await expect(page.locator("dialog")).toHaveCount(0);
  await settle(page);
  await expect(page.locator("dialog")).toHaveCount(0);
  // Releasing the held audit report flips the item to Open.
  await releaseHeld(page);
  await expect(page.getByText(/Open · 1/)).toBeVisible();
  await expect(page.getByRole("button", { name: /^Reply Read the reply/ })).toHaveCount(0);
});
