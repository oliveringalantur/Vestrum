// Bundles the production web build (dist/) into the Android APK assets.
// Run `npm run build` first; `npm run android:apk` does both in order.
import { cpSync, existsSync, mkdirSync, readdirSync, rmSync, statSync } from "node:fs";
import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";

const src = "dist";
const dest = "android/app/src/main/assets/www";

if (!existsSync(`${src}/index.html`) || !existsSync(`${src}/sw.js`))
  throw new Error("dist/ is missing; run `npm run build` first.");

rmSync(dest, { recursive: true, force: true });
mkdirSync(dest, { recursive: true });
cpSync(src, dest, { recursive: true });

function walk(dir) {
  const out = [];
  for (const item of readdirSync(dir, { withFileTypes: true })) {
    const p = `${dir}/${item.name}`;
    if (item.isDirectory()) out.push(...walk(p));
    else out.push(p);
  }
  return out;
}
const files = walk(dest).sort();
let bytes = 0;
const digest = createHash("sha256");
for (const f of files) {
  bytes += statSync(f).size;
  digest.update(f.slice(dest.length)).update(await readFile(f));
}
console.log(
  `Android assets: ${files.length} files, ${(bytes / 1048576).toFixed(2)} MiB, content sha256 ${digest.digest("hex").slice(0, 16)}… -> ${dest}`,
);
