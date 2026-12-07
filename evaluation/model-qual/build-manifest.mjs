#!/usr/bin/env node
// Rebuild manifest.json (SHA-256 over every suite input except results/).
import { writeFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { buildManifest } from "./src/manifest.mjs";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)));
const manifest = buildManifest(root);
writeFileSync(path.join(root, "manifest.json"), JSON.stringify(manifest, null, 1) + "\n");
console.log(`manifest.json written: ${Object.keys(manifest.files).length} files hashed`);
