#!/usr/bin/env node
// Verify manifest integrity. Exit 1 on any mismatch/missing/extra file.
import path from "node:path";
import { fileURLToPath } from "node:url";
import { checkManifest } from "./src/manifest.mjs";

import { readFileSync } from "node:fs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)));
const result = checkManifest(root);
if (!result.ok) {
  console.error("MANIFEST MISMATCH — refusing to run:");
  if (result.error) console.error(`  ${result.error}`);
  for (const m of result.mismatches ?? []) console.error(`  tampered: ${m.file} (expected ${m.expected}, got ${m.actual})`);
  for (const f of result.missing ?? []) console.error(`  missing:  ${f}`);
  for (const f of result.extra ?? []) console.error(`  unlisted: ${f}`);
  process.exit(1);
}
const count = Object.keys(JSON.parse(readFileSync(path.join(root, "manifest.json"), "utf8")).files).length;
console.log(`manifest OK: ${count} suite input hashes match manifest.json`);
