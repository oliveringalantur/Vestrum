// Confirm a live model can read a synthetic app screenshot. The nonce exists only in
// the image during inference. Neither the file name nor the prompt reveals its value.
import { chromium } from "@playwright/test";
import { randomBytes } from "node:crypto";
import { mkdir, writeFile } from "node:fs/promises";
import { spawnSync } from "node:child_process";
const dir = "artifacts/vibe-smoke";
await mkdir(dir, { recursive: true });
const browser = await chromium.launch();
const proof = randomBytes(4).toString("hex").toUpperCase();
try {
  const page = await browser.newPage({
    viewport: { width: 1280, height: 800 },
  });
  await page.goto("http://127.0.0.1:4173");
  await page.getByText("Sample correspondence", { exact: true }).waitFor();
  await page.evaluate(async (token) => {
    await document.fonts.ready;
    const canvas = document.createElement("canvas");
    canvas.width = 460;
    canvas.height = 70;
    canvas.style.cssText = "position:fixed;bottom:15px;right:15px;z-index:10";
    const ctx = canvas.getContext("2d");
    ctx.fillStyle = "white";
    ctx.fillRect(0, 0, 460, 70);
    ctx.fillStyle = "#201824";
    ctx.font = "32px monospace";
    ctx.fillText("Plate " + token, 24, 46);
    document.body.append(canvas);
  }, proof);
  await page.screenshot({ path: dir + "/plate.png" });
} finally {
  await browser.close();
}
const run = spawnSync(
  "vibe",
  [
    "--trust",
    "--model",
    "mistral-large-4-0",
    "--max-turns",
    "4",
    "--max-price",
    "1",
    "--time-limit",
    "100",
    "--enabled-tools",
    "read_file",
    "-p",
    "Use read_file on artifacts/vibe-smoke/plate.png. Inspect the pixels. Return only the eight hexadecimal characters printed after Plate in the bottom-right of the screenshot.",
  ],
  { encoding: "utf8", timeout: 120000 },
);
const matched = run.status === 0 && run.stdout.toUpperCase().includes(proof);
const report = {
  model: "mistral-large-4-0",
  matched,
  exit: run.status,
  response: run.stdout.trim().slice(-800),
  diagnostic: run.stderr.trim().slice(-700),
};
await writeFile(dir + "/result.json", JSON.stringify(report, null, 2));
console.log(JSON.stringify(report, null, 2));
if (!matched) process.exitCode = 1;
