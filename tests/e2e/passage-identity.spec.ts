import { test as base, expect, type Page } from "@playwright/test";
import { watchLoopback } from "./loopback";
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
async function passageSearch(page: Page, query: string) {
  await nav(page, "Knowledge");
  await page.getByRole("button", { name: "Passages", exact: true }).click();
  const input = page.getByRole("textbox", { name: "Search passages" });
  await input.fill(query);
  return input;
}
test("passage results carry source identity badges matching the answer citations and still open the reader", async ({
  page,
}) => {
  // The source badges shown on the Intelligence answer citations/priors are
  // the reference identities for the same sources.
  await page
    .getByRole("button", { name: "What changed?", exact: true })
    .click();
  const answerBadges = page.locator(
    ".answer .citation .srcId, .answer .prior .srcId",
  );
  await expect(answerBadges.first()).toBeVisible();
  const answerSources = new Set(
    await answerBadges.evaluateAll((els) =>
      els.map((e) => (e as HTMLElement).getAttribute("title") ?? ""),
    ),
  );
  // the sample file is backed by more than one source
  expect(answerSources.size).toBeGreaterThanOrEqual(2);

  // "ALP-204" is the booking reference carried by both rail sources.
  await passageSearch(page, "ALP-204");
  const rows = page.locator(".excerpt");
  await expect(rows.first()).toBeVisible();
  const count = await rows.count();
  expect(count).toBeGreaterThanOrEqual(2);
  const badges = page.locator(".excerpt .srcId");
  // every passage result row carries exactly one badge
  expect(await badges.count()).toBe(count);
  const passageSources = new Set<string>();
  for (let i = 0; i < count; i++) {
    const row = rows.nth(i);
    expect(await row.locator(".srcId").count()).toBe(1);
    const badge = badges.nth(i);
    const short = (await badge.textContent())!.trim();
    // (a) the badge is the first 12 hex chars of the source hash
    expect(short).toMatch(/^[0-9a-f]{12}$/);
    // (b) the badge equals the first 12 chars of its title (full 64-char hash)
    const title = await badge.getAttribute("title");
    expect(title).toMatch(/^[0-9a-f]{64}$/);
    expect(title!.startsWith(short)).toBe(true);
    // the row's accessible name carries the same source identity
    await expect(row).toHaveAccessibleName(new RegExp(short));
    passageSources.add(title!);
  }
  // (c) cross-view consistency: at least one passage badge is the very
  // citation badge (full source hash) shown for the same source in the
  // Intelligence answer
  expect([...passageSources].some((t) => answerSources.has(t))).toBe(true);

  // (d) opening a result still resolves the locator and highlights the
  // passage in the original reader
  const first = rows.first();
  const excerpt = ((await first.locator(".excerptText").textContent()) ?? "")
    .replace(/[“”]/g, "")
    .trim();
  await first.click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await expect(page.locator("mark")).toContainText(excerpt);
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog")).toHaveCount(0);
  await expect(rows.first()).toBeVisible();
});
