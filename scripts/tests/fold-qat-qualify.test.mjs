// Standalone tests for scripts/fold-qat-qualify.mjs.
//
// Run with: node --test scripts/tests/
//
// The suite runs the script's `--self-test` mode as a child process: pure
// helper checks plus a replay of the synthetic fixtures through the real
// Rust core WASM (when built). No adb is ever invoked, no device is needed,
// and no demo/vault fixture is read.

import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { readFileSync } from 'node:fs';
import path from 'node:path';

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
const SCRIPT = path.join(ROOT, 'scripts/fold-qat-qualify.mjs');

function selfTest() {
  const res = spawnSync(process.execPath, [SCRIPT, '--self-test'], { encoding: 'utf8' });
  return { status: res.status, out: (res.stdout || '') + (res.stderr || '') };
}

test('self-test exits 0 and covers the qualification checks', () => {
  const { status, out } = selfTest();
  assert.equal(status, 0, out);
  for (const line of [
    'devices: single usb ok',
    'devices: emulator only refused',
    'nonce format',
    'restore airplane off',
    'restore wifi on',
    'never uninstalls',
    'manifest pin LFM3-1.7B-QAD-Q4_0.gguf',
    'self-test: OK',
  ]) {
    assert.ok(out.includes(line), `missing self-test line: ${line}\n${out}`);
  }
  // the WASM replay lines are present whenever the core was built
  if (out.includes('wasm nonce answered')) {
    for (const line of ['wasm citation opens', 'wasm abstain', 'wasm conflict ambiguous']) {
      assert.ok(out.includes(line), `missing ${line}\n${out}`);
    }
  }
});

test('script pins match PinnedManifest.kt exactly', () => {
  const src = readFileSync(SCRIPT, 'utf8');
  const kt = readFileSync(
    path.join(ROOT, 'android/app/src/main/java/org/vestrum/desk/engine/PinnedManifest.kt'),
    'utf8',
  );
  const names = [...src.matchAll(/name: "(LFM3-[^"]+)"/g)].map((m) => m[1]);
  assert.ok(names.length >= 2, 'expected at least the two qualification engines');
  for (const name of names) {
    assert.ok(kt.includes(`"${name}"`), `engine ${name} is not in PinnedManifest.kt`);
  }
  // every sha256 in the script must appear in the manifest
  for (const m of src.matchAll(/sha256: "([0-9a-f]{64})"/g)) {
    assert.ok(kt.includes(m[1]), `sha256 ${m[1]} not pinned in PinnedManifest.kt`);
  }
});

test('script never uninstalls and always restores radios in a finally block', () => {
  const src = readFileSync(SCRIPT, 'utf8');
  const codeOnly = src.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/[^\n]*/g, '');
  assert.ok(!/\buninstall\b/.test(codeOnly), 'script must not contain an uninstall call');
  assert.ok(/airplane-mode", "disable/.test(codeOnly) && /finally\s*{[\s\S]*?radios\.restore/.test(codeOnly), 'finally block must restore airplane mode');
  assert.ok(/svc", "wifi", "enable/.test(codeOnly), 'restore must re-enable Wi-Fi');
  assert.ok(/\["install", "-r"/.test(codeOnly), 'install must be in-place (-r)');
  // no device serials hardcoded
  assert.ok(!/SM-F9\d{3}/.test(codeOnly), 'no handset serial may be hardcoded');
  // synthetic fixtures only: the script must not read the bundled demo vault
  assert.ok(!/clinton|demo\//.test(codeOnly), 'script must not reference the demo vault');
});
