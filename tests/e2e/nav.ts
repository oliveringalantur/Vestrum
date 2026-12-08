// Shared navigation helpers for the chat-first shell: the only top-bar
// controls are the top-left "Chat" menu switcher (opens the drawer) and the
// tier selector, so workspace pages are reached through the drawer's tabs.
import { expect, type Page } from "@playwright/test";

export const DRAWER_BTN = "Open chat history and workspaces";
export const DRAWER = { name: "Chat history and workspaces" };

export async function waitLanding(page: Page) {
  await expect(
    page.getByRole("heading", { name: "Vestrum (Latin)", exact: true }),
  ).toBeVisible();
}

export async function openDrawer(page: Page) {
  if (await page.getByRole("dialog", DRAWER).count()) return; // already open
  await page.getByRole("button", { name: DRAWER_BTN }).click();
  await expect(page.getByRole("dialog", DRAWER)).toBeVisible();
}

export async function closeDrawer(page: Page) {
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog", DRAWER)).toHaveCount(0);
}

/** Open the drawer and pick a workspace tab. */
export async function nav(page: Page, name: string) {
  await openDrawer(page);
  await page.getByRole("dialog", DRAWER).getByRole("button", { name, exact: true }).click();
  await expect(page.getByRole("dialog", DRAWER)).toHaveCount(0);
}
