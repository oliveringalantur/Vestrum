// Deterministic unit tests for the pure Splash transport policy
// (src/splashPolicy.ts). No network, no browser.
// Run with: node --test scripts/tests/
import { test } from "node:test";
import assert from "node:assert/strict";

const policy = await import("../../src/splashPolicy.ts");
const {
  SPLASH_BASE,
  APP_ORIGINS,
  MODEL_ID,
  STATUS_PATH,
  CHAT_PATH,
  splashHostAllowed,
  isLoopbackHttpUrl,
  splashUrl,
  MAX_REQUEST_BYTES,
  MAX_RESPONSE_BYTES,
  REQUEST_TIMEOUT_MS,
} = policy;

test("exact model id and fixed loopback base", () => {
  assert.equal(MODEL_ID, "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL");
  assert.equal(SPLASH_BASE, "http://127.0.0.1:8000");
  assert.deepEqual([...APP_ORIGINS].sort(), [
    "http://127.0.0.1:4173",
    "http://127.0.0.1:5173",
  ]);
});

test("only the two loopback app origins may use the engine", () => {
  assert.equal(splashHostAllowed("http://127.0.0.1:4173"), true);
  assert.equal(splashHostAllowed("http://127.0.0.1:5173"), true);
  assert.equal(splashHostAllowed("https://127.0.0.1:4173"), false);
  assert.equal(splashHostAllowed("http://localhost:4173"), false);
  assert.equal(splashHostAllowed("https://evil.example.com"), false);
  assert.equal(splashHostAllowed("http://192.168.1.10:4173"), false);
  assert.equal(splashHostAllowed(""), false);
});

test("splashUrl only ever builds the fixed loopback target", () => {
  assert.equal(splashUrl(STATUS_PATH).toString(), "http://127.0.0.1:8000/v1/models");
  assert.equal(splashUrl(CHAT_PATH).toString(), "http://127.0.0.1:8000/v1/chat/completions");
  for (const bad of ["", "v1/models", "/../etc", "//evil.example.com/x", "/a/../b"]) {
    assert.throws(() => splashUrl(bad), /Invalid Splash path|fixed loopback/);
  }
  // The base is fixed, so these paths cannot escape to another host.
  assert.equal(splashUrl("/v1/models?x=1").hostname, "127.0.0.1");
  assert.equal(splashUrl("/v1/models?x=1").port, "8000");
  assert.equal(splashUrl("/v1/models?x=1").protocol, "http:");
});

test("loopback detection for request assertions", () => {
  assert.equal(isLoopbackHttpUrl("http://127.0.0.1:4173/"), true);
  assert.equal(isLoopbackHttpUrl("http://127.0.0.1:8000/v1/models"), true);
  assert.equal(isLoopbackHttpUrl("http://[::1]:8000/"), true);
  assert.equal(isLoopbackHttpUrl("http://localhost:5173/"), true);
  assert.equal(isLoopbackHttpUrl("https://127.0.0.1:8000/"), false);
  assert.equal(isLoopbackHttpUrl("http://10.0.0.5:8000/"), false);
  assert.equal(isLoopbackHttpUrl("https://api.example.com/"), false);
  assert.equal(isLoopbackHttpUrl("not a url"), false);
});

test("transport bounds are bounded", () => {
  assert.ok(MAX_REQUEST_BYTES <= 128 * 1024);
  assert.ok(MAX_RESPONSE_BYTES <= 512 * 1024);
  assert.ok(REQUEST_TIMEOUT_MS >= 10000 && REQUEST_TIMEOUT_MS <= 120000);
});
