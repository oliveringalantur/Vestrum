// Manifest integrity: the runner refuses tampered/missing/unlisted inputs.
import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, mkdirSync, writeFileSync, rmSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { buildManifest, checkManifest } from "../src/manifest.mjs";

function makeSuite() {
  const dir = mkdtempSync(path.join(tmpdir(), "model-qual-manifest-"));
  mkdirSync(path.join(dir, "cases", "dev"), { recursive: true });
  mkdirSync(path.join(dir, "results"), { recursive: true });
  writeFileSync(path.join(dir, "cases", "dev", "a.json"), "{\"cases\": []}\n");
  writeFileSync(path.join(dir, "src.mjs"), "export const x = 1;\n");
  writeFileSync(path.join(dir, "results", "out.json"), "ignored\n"); // results/ excluded
  return dir;
}

test("build then check passes on a clean tree", () => {
  const dir = makeSuite();
  try {
    const m = buildManifest(dir);
    writeFileSync(path.join(dir, "manifest.json"), JSON.stringify(m));
    const res = checkManifest(dir);
    assert.equal(res.ok, true, JSON.stringify(res));
    assert.ok(!("results/out.json" in m.files), "results/ must be excluded");
    assert.ok(!("manifest.json" in m.files), "manifest must not hash itself");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("tampered file is detected", () => {
  const dir = makeSuite();
  try {
    writeFileSync(path.join(dir, "manifest.json"), JSON.stringify(buildManifest(dir)));
    writeFileSync(path.join(dir, "src.mjs"), "export const x = 2; // tampered\n");
    const res = checkManifest(dir);
    assert.equal(res.ok, false);
    assert.equal(res.mismatches.length, 1);
    assert.equal(res.mismatches[0].file, "src.mjs");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("missing and unlisted files are detected", () => {
  const dir = makeSuite();
  try {
    writeFileSync(path.join(dir, "manifest.json"), JSON.stringify(buildManifest(dir)));
    rmSync(path.join(dir, "src.mjs"));
    writeFileSync(path.join(dir, "cases", "dev", "sneaky.json"), "{}");
    const res = checkManifest(dir);
    assert.equal(res.ok, false);
    assert.deepEqual(res.missing, ["src.mjs"]);
    assert.deepEqual(res.extra, [path.join("cases", "dev", "sneaky.json")]);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("the committed suite manifest currently verifies", () => {
  const suiteDir = path.resolve(path.dirname(new URL(import.meta.url).pathname), "..");
  const res = checkManifest(suiteDir);
  assert.equal(res.ok, true, JSON.stringify(res, null, 2));
  const manifest = JSON.parse(readFileSync(path.join(suiteDir, "manifest.json"), "utf8"));
  assert.ok(Object.keys(manifest.files).length >= 20, "manifest should cover the suite inputs");
});
