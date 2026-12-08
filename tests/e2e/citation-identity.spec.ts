import { test as base, expect } from "@playwright/test";
import { watchLoopback } from "./loopback";
import { nav, waitLanding } from "./nav";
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
  await page.goto("/?fixture=sample");
  await waitLanding(page);
  await nav(page, "Intelligence");
  await expect(
    page.getByRole("heading", { name: "The Alpine passage" }),
  ).toBeVisible();
  await page.evaluate(() => document.fonts.ready);
});
test("answer citations and priors show source identity badges and still open the reader", async ({
  page,
}) => {
  await page
    .getByRole("button", { name: "What changed?", exact: true })
    .click();
  const buttons = page.locator(".answer .citation, .answer .prior");
  await expect(buttons.first()).toBeVisible();
  const badges = page.locator(".answer .citation .srcId, .answer .prior .srcId");
  const count = await buttons.count();
  expect(count).toBeGreaterThan(0);
  // every citation and prior button carries exactly one badge
  expect(await badges.count()).toBe(count);
  const seen = new Set<string>();
  for (let i = 0; i < count; i++) {
    const badge = badges.nth(i);
    const short = (await badge.textContent())!.trim();
    // (a) the badge is the first 12 hex chars of the source hash
    expect(short).toMatch(/^[0-9a-f]{12}$/);
    // (b) the badge equals the first 12 chars of its title (full 64-char hash)
    const title = await badge.getAttribute("title");
    expect(title).toMatch(/^[0-9a-f]{64}$/);
    expect(title!.slice(0, 12)).toBe(short);
    // the owning button's accessible name carries the same source identity
    await expect(buttons.nth(i)).toHaveAccessibleName(new RegExp(short));
    seen.add(short);
  }
  // (c) the sample file has several sources behind the answer
  expect(seen.size).toBeGreaterThanOrEqual(2);
  // (d) opening a citation still resolves the locator and highlights the
  // supporting sentence in the original reader
  await page
    .getByRole("button", { name: /09:40 Read supporting passage/ })
    .click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await expect(page.locator("mark")).toHaveText(
    "Your revised departure is 12 December at 09:40.",
  );
});
