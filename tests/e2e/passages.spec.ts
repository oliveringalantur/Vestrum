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
test("exact passage search returns a labelled excerpt and highlights it in the original", async ({
  page,
}) => {
  const input = await passageSearch(page, "Engineering work");
  const row = page.locator(".excerpt").first();
  await expect(row).toBeVisible();
  await expect(row.locator("small")).toContainText("A new departure for Chur");
  await expect(row.locator(".excerptText")).toContainText(
    "Engineering work has changed your morning service.",
  );
  await expect(page.getByText("Excerpts", { exact: true })).toBeVisible();
  await expect(page.getByText(/read it in the original message/)).toBeVisible();
  await row.click();
  await expect(page.locator("mark")).toContainText(
    "Engineering work has changed your morning service.",
  );
  await page.keyboard.press("Escape");
  // clearing the query drops the results instead of leaving them stale
  await input.fill("");
  await expect(page.getByText("No matching passages.")).toHaveCount(0);
  await expect(page.locator(".excerpt")).toHaveCount(0);
  await expect(page.getByText("Enter words from a message.")).toBeVisible();
});
test("abstention routes to an editable, selected passage query", async ({
  page,
}) => {
  await page
    .getByRole("textbox", { name: "Question" })
    .fill("What is the weather?");
  await page.getByRole("button", { name: "Ask question", exact: true }).click();
  await expect(page.getByText(/establish that from this file/)).toBeVisible();
  await page
    .getByRole("button", { name: /Search passages for this question/ })
    .click();
  const input = page.getByRole("textbox", { name: "Search passages" });
  await expect(input).toHaveValue("What is the weather?");
  await expect(input).toBeFocused();
  await expect
    .poll(() =>
      input.evaluate((el) => {
        const box = el as HTMLInputElement;
        return (
          box.selectionStart === 0 && box.selectionEnd === box.value.length
        );
      }),
    )
    .toBe(true);
  await page.keyboard.type("Engineering work");
  await expect(input).toHaveValue("Engineering work");
  await expect(page.locator(".excerpt").first()).toBeVisible();
});
test("excluding the source clears its passage results", async ({ page }) => {
  await passageSearch(page, "Engineering work");
  const row = page.locator(".excerpt").first();
  await expect(row).toBeVisible();
  await row.click();
  await page.getByRole("button", { name: "Exclude from answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await expect(page.getByText("No matching passages.")).toBeVisible();
  await expect(page.locator(".excerpt")).toHaveCount(0);
});
test("a passage locator resolves in the browser and survives an exclude/include round trip", async ({
  page,
}) => {
  await passageSearch(page, "Engineering work");
  const row = page.locator(".excerpt").first();
  await expect(row).toBeVisible();
  // The normal passage-click path resolves the versioned locator in the
  // worker and highlights the validated span in the original.
  await row.click();
  await expect(page.getByRole("dialog")).toBeVisible();
  await expect(page.locator("mark")).toContainText(
    "Engineering work has changed your morning service.",
  );
  // Excluding the source makes its locator fail closed, so the excerpt
  // disappears with the refreshed desk.
  await page.getByRole("button", { name: "Exclude from answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await expect(page.getByText("No matching passages.")).toBeVisible();
  // Deliberate review re-includes the source; the same passage resolves again.
  await page.getByRole("button", { name: "Awaiting review (1)" }).click();
  await page.getByRole("button", { name: /A new departure for Chur/ }).click();
  await page.getByRole("button", { name: "Include in answers" }).click();
  await expect(page.locator("dialog")).toHaveCount(0);
  await page.getByRole("button", { name: "Show reviewed sources" }).click();
  await expect(row).toBeVisible();
  await row.click();
  await expect(page.locator("mark")).toContainText(
    "Engineering work has changed your morning service.",
  );
});
