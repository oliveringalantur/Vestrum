import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";
import { readFile } from "node:fs/promises";
import { nav, waitLanding } from "./nav";
const test = base.extend<{ observed: void }>({
  observed: [
    async ({ page, context }, use) => {
      const errors: string[] = [];
      page.on("pageerror", (e) => errors.push(String(e)));
      page.on("console", (e) => {
        // Expected network noise from the (possibly absent) loopback engine
        // probe; everything else must stay silent.
        if (
          e.type() === "error" &&
          !/Failed to load resource|net::ERR/.test(e.text())
        )
          errors.push(e.text());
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
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await nav(page, "Intelligence");
  await expect(
    page.getByRole("heading", { name: "The Alpine passage" }),
  ).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
});

test("the desk and cited change render with no overflow", async ({ page }) => {
  await expect(page).toHaveScreenshot("desk.png");
  expect(
    await page.evaluate(
      () => document.documentElement.scrollWidth <= innerWidth,
    ),
  ).toBe(true);
  await page
    .getByRole("button", { name: "What changed?", exact: true })
    .click();
  await page
    .getByRole("button", { name: /09:40 Read supporting passage/ })
    .click();
  await expect(page.locator("mark")).toHaveText(
    "Your revised departure is 12 December at 09:40.",
  );
  await expect(page.getByRole("dialog")).toHaveScreenshot("source.png");
  await page.keyboard.press("Escape");
  await page
    .getByRole("button", { name: /Earlier · 12 December at 08:15/ })
    .click();
  await expect(page.locator("mark")).toHaveText(
    "Departure: 12 December at 08:15",
  );
});
test("all four tiers, offline answers, safe abstention and file selection", async ({
  page,
  context,
}) => {
  await page.getByRole("button", { name: "On phone", exact: true }).click();
  await expect(
    page.getByText("Unavailable · No disclosure gateway"),
  ).toBeVisible();
  await page.keyboard.press("Escape");
  await page.evaluate(async () => {
    await navigator.serviceWorker.ready;
    if (!navigator.serviceWorker.controller)
      await new Promise<void>((resolve) =>
        navigator.serviceWorker.addEventListener(
          "controllerchange",
          () => resolve(),
          { once: true },
        ),
      );
  });
  await context.setOffline(true);
  await page.reload();
  await waitLanding(page);
  await nav(page, "Intelligence");
  await expect(
    page.getByRole("heading", { name: "The Alpine passage" }),
  ).toBeVisible();
  await page
    .getByRole("textbox", { name: "Question" })
    .fill("What is the weather?");
  await page.getByRole("button", { name: "Ask question", exact: true }).click();
  await expect(
    page.getByText("I couldn’t establish that from this file.", {
      exact: false,
    }),
  ).toBeVisible();
  await nav(page, "Life");
  await page.getByRole("button", { name: /A room in Chur/ }).click();
  await page.getByRole("button", { name: "When can I check in?" }).click();
  await expect(page.getByRole("button", { name: /From 15:00/ })).toBeVisible();
});
test("search, import review, duplicate and delete rebuild through the UI", async ({
  page,
}) => {
  await nav(page, "Vault");
  await page
    .getByLabel("Import mail")
    .setInputFiles("fixtures/challenge/invoice.eml");
  await expect(page.getByRole("status")).toHaveText(
    "1 new source(s) imported.",
  );
  await page
    .getByLabel("Import mail")
    .setInputFiles("fixtures/challenge/invoice.eml");
  await expect(page.getByRole("status")).toHaveText(
    "0 new source(s) imported.",
  );
  await nav(page, "Knowledge");
  await page
    .getByRole("textbox", { name: "Search reviewed sources" })
    .fill("Zoë");
  await expect(page.getByText("No matching sources.")).toBeVisible();
  await page.getByRole("button", { name: "Awaiting review (1)" }).click();
  await page.getByRole("button", { name: /Facture pour décembre/ }).click();
  await page.getByRole("button", { name: "Include in answers" }).click();
  await page.getByRole("button", { name: "Show reviewed sources" }).click();
  const invoice = page.getByRole("button", { name: /Facture pour décembre/ });
  await invoice.click();
  await page.getByRole("button", { name: "Remove source" }).click();
  await page.getByRole("button", { name: "Confirm removal" }).click();
  await expect(invoice).toHaveCount(0);
});
test("encrypted export and atomic restore reject wrong key and damaged ciphertext", async ({
  page,
}) => {
  await nav(page, "Vault");
  const password = page.getByLabel("Vault passphrase");
  await password.fill("fictional-passphrase-122");
  const dl = page.waitForEvent("download");
  await page.getByRole("button", { name: "Save encrypted file" }).click();
  const bytes = await readFile((await (await dl).path())!);
  expect(bytes.subarray(0, 8).toString()).toBe("VESTRUM1");
  expect(bytes.includes(Buffer.from("Alpine"))).toBe(false);
  await page.getByRole("button", { name: "Clear session" }).click();
  await page.getByRole("button", { name: "Confirm clear session" }).click();
  await expect(page.getByText(/0 sources in memory/)).toBeVisible();
  const upload = async (data: Buffer) =>
    page.getByLabel("Open encrypted vault").setInputFiles({
      name: "sample.vault",
      mimeType: "application/octet-stream",
      buffer: data,
    });
  await upload(bytes);
  await password.fill("wrong-passphrase");
  const unlock = page.getByRole("button", { name: "Unlock and replace" });
  await unlock.click();
  await expect(page.getByRole("status")).toContainText("Could not unlock");
  await password.fill("fictional-passphrase-122");
  const damaged = Buffer.from(bytes);
  damaged[damaged.length - 1] ^= 1;
  await upload(damaged);
  await unlock.click();
  await expect(page.getByRole("status")).toContainText("Could not unlock");
  await expect(page.getByText(/0 sources in memory/)).toBeVisible();
  await upload(bytes);
  await unlock.click();
  await expect(page.getByText(/6 sources in memory/)).toBeVisible();
  await nav(page, "Intelligence");
  await page.getByRole("button", { name: "Which platform do I need?" }).click();
  await expect(
    page.getByRole("button", { name: "11 Read supporting passage" }),
  ).toBeVisible();
});
