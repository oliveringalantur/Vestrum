import { expect, type Page } from "@playwright/test";

// Landing helpers for the chat-first shell after the chat-landing slice: the
// only top-bar controls are the top-left "Chat" menu switcher and the tier selector.
// Synthetic browser runs navigate to `/?fixture=sample`, which boots the desk
// with the synthetic fixture pack (fixtures/mail), so the desk starts with the
// reviewed Alpine fixture files already present. The named public archive
// (clinton.json) is never loaded or read in these runs.
// Navigation helpers live in ./nav (drawer-based).

import { nav, waitLanding } from "./nav";

export async function expectChatLanding(page: Page) {
  await waitLanding(page);
  await page.evaluate(() => document.fonts.ready);
}

// The synthetic fixtures boot via ?fixture=sample; nothing to import.
export async function seedSyntheticFiles(_page: Page) {
  await expect(_page.getByRole("heading", { name: "Vestrum (Latin)", exact: true })).toBeVisible();
}

// Reach the Intelligence desk (featured file, "What changed?") through the
// drawer, exactly as a user reaches it.
export async function openIntelligence(page: Page) {
  await nav(page, "Intelligence");
  await expect(
    page.getByRole("heading", { name: "The Alpine passage" }),
  ).toBeVisible();
}

// Full routine boot: chat landing open, Intelligence desk open.
export async function bootDesk(page: Page) {
  await page.goto("/?fixture=sample");
  await expectChatLanding(page);
  await openIntelligence(page);
}
