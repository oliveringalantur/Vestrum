// Manifest integrity for the model qualification suite.
// manifest.json commits a SHA-256 for every suite input (cases, corpus, src,
// scripts, docs). The runner and verifier refuse to run on a mismatch, so a
// silently edited case or scorer cannot produce a "passing" run.
import { createHash } from "node:crypto";
import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";

export const MANIFEST_VERSION = "model-qual-manifest/1.0";
export const SUITE_VERSION = "model-qual-suite/1.0";
export const SUITE_SEED = 20261206;

const EXCLUDED_DIRS = new Set(["results", "node_modules", ".git", "__pycache__"]);
const EXCLUDED_FILES = new Set(["manifest.json"]);

export function sha256File(absPath) {
  return createHash("sha256").update(readFileSync(absPath)).digest("hex");
}

export function listSuiteFiles(rootDir) {
  const out = [];
  const walk = (dir) => {
    for (const entry of readdirSync(dir).sort()) {
      if (EXCLUDED_DIRS.has(entry)) continue;
      const abs = path.join(dir, entry);
      const st = statSync(abs);
      if (st.isDirectory()) walk(abs);
      else if (!EXCLUDED_FILES.has(entry)) out.push(path.relative(rootDir, abs));
    }
  };
  walk(rootDir);
  return out.sort();
}

export function buildManifest(rootDir) {
  const files = {};
  for (const rel of listSuiteFiles(rootDir)) files[rel] = sha256File(path.join(rootDir, rel));
  return {
    manifest: MANIFEST_VERSION,
    suite: SUITE_VERSION,
    seed: SUITE_SEED,
    files,
  };
}

// Returns { ok, mismatches: [{file, expected, actual}], missing: [...] }
export function checkManifest(rootDir) {
  const manifestPath = path.join(rootDir, "manifest.json");
  let manifest;
  try {
    manifest = JSON.parse(readFileSync(manifestPath, "utf8"));
  } catch (err) {
    return { ok: false, mismatches: [], missing: [], error: `unreadable manifest.json: ${err.message}` };
  }
  const mismatches = [];
  const missing = [];
  for (const [rel, expected] of Object.entries(manifest.files ?? {})) {
    const abs = path.join(rootDir, rel);
    let actual;
    try {
      actual = sha256File(abs);
    } catch {
      missing.push(rel);
      continue;
    }
    if (actual !== expected) mismatches.push({ file: rel, expected, actual });
  }
  const extra = listSuiteFiles(rootDir).filter((f) => !(f in (manifest.files ?? {})));
  return { ok: mismatches.length === 0 && missing.length === 0 && extra.length === 0, mismatches, missing, extra };
}
