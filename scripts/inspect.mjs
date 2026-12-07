import { chromium } from "@playwright/test";
import { mkdir, writeFile } from "node:fs/promises";
const dest = "artifacts/inspection";
await mkdir(dest, { recursive: true });
const browser = await chromium.launch();
const report = [];
try {
  for (const [view, w, h] of [
    ["desktop", 1280, 800],
    ["mobile", 390, 844],
  ]) {
    const page = await browser.newPage({ viewport: { width: w, height: h } });
    const errors = [],
      requests = [],
      consoleErrors = [];
    page.on("pageerror", (e) => errors.push(String(e)));
    page.on("console", (e) => {
      if (e.type() === "error") consoleErrors.push(e.text());
    });
    page.on("request", (r) =>
      requests.push({ method: r.method(), url: r.url() }),
    );
    await page.goto("http://127.0.0.1:4173");
    await page.getByRole("heading", { name: "The Alpine passage" }).waitFor();
    await page.evaluate(() => document.fonts.ready);
    await page.screenshot({ path: dest + "/" + view + ".png" });
    await page
      .getByRole("button", { name: "What changed?", exact: true })
      .click();
    await page
      .getByRole("button", { name: /09:40 Read supporting passage/ })
      .click();
    await page.locator("mark").waitFor();
    await page.screenshot({ path: dest + "/" + view + "-evidence.png" });
    const metrics = await page.evaluate(() => ({
      viewport: innerWidth,
      scrollWidth: document.documentElement.scrollWidth,
      renderedFonts: document.fonts.check("16px Spectral"),
      citation: document.querySelector("mark").textContent,
    }));
    metrics.wasmRequests = requests.filter((r) =>
      r.url.endsWith(".wasm"),
    ).length;
    report.push({ view, metrics, errors, consoleErrors, requests });
    await page.close();
  }
} finally {
  await browser.close();
  await writeFile(dest + "/runtime.json", JSON.stringify(report, null, 2));
}
console.log(
  JSON.stringify(
    report.map(({ view, metrics, errors, consoleErrors }) => ({
      view,
      metrics,
      errors,
      consoleErrors,
    })),
    null,
    2,
  ),
);
