#!/usr/bin/env node
// One-time, non-destructive bootstrap for the desk_browser MCP server.
//
//   node scripts/mcp-bootstrap.mjs
//
// What it does (all outside tracked files; ~/.vibe config is never touched):
//  1. Provisions the locked chrome-devtools-mcp (version read from this
//     checkout's package-lock.json) into a shared per-machine cache
//     $HOME/.cache/vestrum/mcp — one copy, not one per worktree.
//  2. Installs a launcher at $HOME/.cache/vestrum/mcp/bin/desk-browser (a copy
//     of scripts/mcp-desk-browser.sh) so the server also starts when Vibe is
//     launched from outside any checkout (`vibe --workdir ...` from elsewhere).
//  3. For every git worktree of this repo (including the primary checkout)
//     that has no node_modules/.bin/chrome-devtools-mcp, creates that
//     gitignored symlink pointing at the shared cache entry, so the existing
//     project config keeps working in current active/candidate worktrees
//     without duplicating assets.
//
// Safe to re-run; existing correct entries are left alone.

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, cpSync, chmodSync, symlinkSync, readFileSync, lstatSync } from "node:fs";
import path from "node:path";
import process from "node:process";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const CACHE = process.env.VESTRUM_MCP_CACHE ?? path.join(process.env.HOME, ".cache", "vestrum", "mcp");
const PKG = "chrome-devtools-mcp";

// node must be resolvable even under a minimal PATH.
if (!spawnSync("node", ["--version"], { encoding: "utf8", stdio: "ignore" }).status === 0) {
  for (const d of [
    "/opt/homebrew/opt/node@24/bin",
    "/opt/homebrew/opt/node/bin",
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/opt/local/bin",
    path.join(process.env.HOME, ".local/bin"),
  ]) {
    if (existsSync(path.join(d, "node"))) {
      process.env.PATH = d + ":" + process.env.PATH;
      break;
    }
  }
}

const lock = JSON.parse(readFileSync(path.join(ROOT, "package-lock.json"), "utf8"));
const locked = lock.packages?.["node_modules/" + PKG]?.version;
if (!locked) {
  console.error(`mcp-bootstrap: no locked ${PKG} in ${ROOT}/package-lock.json`);
  process.exit(1);
}

const cacheBin = path.join(CACHE, "node_modules", ".bin", PKG);
const report = { root: ROOT, cache: CACHE, locked, provisionedCache: false, launcher: null, worktrees: [] };

// 1) Shared cache with the locked version.
let versionOk = false;
if (existsSync(cacheBin)) {
  const got = spawnSync(cacheBin, ["--version"], { encoding: "utf8" });
  versionOk = got.status === 0 && got.stdout.trim().split("\n").pop() === locked;
}
if (!versionOk) {
  mkdirSync(CACHE, { recursive: true });
  const pkgJson = path.join(CACHE, "package.json");
  const wanted = { name: "vestrum-mcp-cache", private: true, dependencies: { [PKG]: locked } };
  if (!existsSync(pkgJson) || JSON.parse(readFileSync(pkgJson, "utf8")).dependencies?.[PKG] !== locked) {
    // writeFileSync via fs to keep imports minimal
    const { writeFileSync } = await import("node:fs");
    writeFileSync(pkgJson, JSON.stringify(wanted, null, 2) + "\n");
  }
  const res = spawnSync("npm", ["install", "--prefix", CACHE, "--no-audit", "--no-fund", "--ignore-scripts", "--no-save"], { encoding: "utf8" });
  if (res.status !== 0 || !existsSync(cacheBin)) {
    console.error("mcp-bootstrap: provisioning failed\n" + (res.stderr || ""));
    process.exit(1);
  }
  const got = spawnSync(cacheBin, ["--version"], { encoding: "utf8" });
  if (got.status !== 0 || got.stdout.trim().split("\n").pop() !== locked) {
    console.error(`mcp-bootstrap: cache version mismatch (want ${locked})`);
    process.exit(1);
  }
  report.provisionedCache = true;
}

// 2) Shared launcher (copy of the committed wrapper; its ROOT is the cache, so
// it resolves the cache's node_modules).
const launcher = path.join(CACHE, "bin", "desk-browser");
mkdirSync(path.dirname(launcher), { recursive: true });
cpSync(path.join(ROOT, "scripts", "mcp-desk-browser.sh"), launcher);
chmodSync(launcher, 0o755);
report.launcher = launcher;

// 3) Per-worktree .bin symlinks (gitignored) for checkouts that lack the binary.
const list = spawnSync("git", ["-C", ROOT, "worktree", "list", "--porcelain"], { encoding: "utf8" });
if (list.status !== 0) {
  console.error("mcp-bootstrap: git worktree list failed\n" + list.stderr);
  process.exit(1);
}
const paths = [];
for (const line of list.stdout.split("\n")) {
  if (line.startsWith("worktree ")) paths.push(line.slice("worktree ".length));
}
for (const wt of paths) {
  const bin = path.join(wt, "node_modules", ".bin", PKG);
  if (existsSync(bin)) {
    report.worktrees.push({ worktree: wt, action: "present" });
    continue;
  }
  mkdirSync(path.dirname(bin), { recursive: true });
  symlinkSync(cacheBin, bin);
  report.worktrees.push({ worktree: wt, action: "symlinked", target: cacheBin });
}

console.log(JSON.stringify(report, null, 2));
