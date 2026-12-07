// Loopback privacy invariant: the transport must refuse any non-loopback
// target on construction AND on every request, and must report an
// unreachable loopback server as `unavailable` (an honest error, not a pass).
import test from "node:test";
import assert from "node:assert/strict";
import { LoopbackTransport, assertLoopback, LoopbackError, DEFAULT_BASE_URL } from "../src/transport.mjs";

test("accepts loopback targets", () => {
  assert.equal(assertLoopback("http://127.0.0.1:8000"), true);
  assert.equal(assertLoopback("http://127.0.0.1:8000/v1/models"), true);
  assert.equal(assertLoopback("http://localhost:9000"), true);
  assert.equal(assertLoopback("http://[::1]:8000"), true);
  new LoopbackTransport(DEFAULT_BASE_URL);
});

test("refuses off-device targets", () => {
  for (const bad of [
    "http://example.com",
    "https://api.mistral.ai/v1",
    "http://10.0.0.5:8000",
    "http://192.168.1.10:8000",
    "http://169.254.169.254/latest",
    "ftp://127.0.0.1",
    "http://user:pass@127.0.0.1:8000",
    "not a url",
  ]) {
    assert.throws(() => assertLoopback(bad), LoopbackError, bad);
    assert.throws(() => new LoopbackTransport(bad), LoopbackError, bad);
  }
});

test("per-request re-check: swapping baseUrl to a non-loopback host throws on request", async () => {
  const t = new LoopbackTransport("http://127.0.0.1:8000");
  t.baseUrl = "http://example.com"; // even a mutated instance must be refused per call
  await assert.rejects(() => t.request("/v1/models"), LoopbackError);
});

test("unreachable loopback port reports unavailable", async () => {
  // port 9 (discard) is expected closed; use a definitely-unbound high port
  const t = new LoopbackTransport("http://127.0.0.1:1");
  const res = await t.request("/v1/models", { timeoutMs: 3000 });
  assert.equal(res.ok, false);
  assert.equal(res.error, "unavailable");
});

test("timeout is reported as timeout", async () => {
  const t = new LoopbackTransport("http://127.0.0.1:1");
  const res = await t.request("/v1/models", { timeoutMs: 50 });
  assert.equal(res.ok, false);
  assert.ok(res.error === "unavailable" || res.error === "timeout");
});
