// Adapter tests against a mock loopback server (127.0.0.1, ephemeral port —
// still loopback, so the privacy invariant holds in tests too). Covers:
// wrong-model, unavailable, empty, malformed, HTTP error, and a good reply
// with latency/usage capture. Plus parseEnvelope unit checks.
import test from "node:test";
import assert from "node:assert/strict";
import http from "node:http";
import { SplashAdapter, PINNED_MODEL, parseEnvelope, DEFAULT_DECODING } from "../src/adapter.mjs";

async function withServer(handler, fn) {
  const server = http.createServer(handler);
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const baseUrl = `http://127.0.0.1:${server.address().port}`;
  try {
    return await fn(baseUrl);
  } finally {
    server.close();
  }
}

function completion(content, extra = {}) {
  return {
    id: "x",
    object: "chat.completion",
    model: PINNED_MODEL,
    choices: [{ index: 0, message: { role: "assistant", content }, finish_reason: content === null ? "stop" : "stop" }],
    usage: { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 },
    metrics: { request_latency: { ttft_ms: 12.5, wall_ms: 34.5, stream_tokens_per_second: 100 } },
    ...extra,
  };
}

test("checkModel ok when pinned model is served", async () => {
  await withServer(
    (req, res) => {
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify({ object: "list", data: [{ id: PINNED_MODEL }] }));
    },
    async (baseUrl) => {
      const a = new SplashAdapter({ baseUrl });
      const c = await a.checkModel();
      assert.equal(c.status, "ok");
      assert.deepEqual(c.models, [PINNED_MODEL]);
    },
  );
});

test("checkModel reports wrong_model when pinned id is absent", async () => {
  await withServer(
    (req, res) => {
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify({ object: "list", data: [{ id: "someone/else:Q8" }] }));
    },
    async (baseUrl) => {
      const a = new SplashAdapter({ baseUrl });
      const c = await a.checkModel();
      assert.equal(c.status, "wrong_model");
    },
  );
});

test("checkModel reports unavailable on closed port", async () => {
  const a = new SplashAdapter({ baseUrl: "http://127.0.0.1:1", timeoutMs: 2000 });
  const c = await a.checkModel();
  assert.equal(c.status, "unavailable");
});

test("complete parses a good envelope and captures latency + usage", async () => {
  const payload = completion(JSON.stringify({ model: PINNED_MODEL, answer_kind: "value", values: ["18:40"], citations: [] }));
  await withServer(
    (req, res) => {
      let body = "";
      req.on("data", (c) => (body += c));
      req.on("end", () => {
        const parsed = JSON.parse(body);
        assert.equal(parsed.model, PINNED_MODEL, "request must carry the pinned model");
        assert.equal(parsed.temperature, DEFAULT_DECODING.temperature);
        assert.equal(parsed.seed, DEFAULT_DECODING.seed);
        assert.equal(parsed.enable_thinking, false);
        res.setHeader("Content-Type", "application/json");
        res.end(JSON.stringify(payload));
      });
    },
    async (baseUrl) => {
      const a = new SplashAdapter({ baseUrl });
      const r = await a.complete([{ role: "user", content: "hi" }]);
      assert.equal(r.ok, true);
      assert.equal(r.envelope.answer_kind, "value");
      assert.equal(r.latency.ttft_ms, 12.5);
      assert.equal(r.latency.wall_ms, 34.5);
      assert.equal(r.usage.prompt_tokens, 10);
      assert.ok(r.latency.client_ms >= 0);
    },
  );
});

test("empty completion is an honest empty_reply error", async () => {
  await withServer(
    (req, res) => {
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify(completion("   ")));
    },
    async (baseUrl) => {
      const a = new SplashAdapter({ baseUrl });
      const r = await a.complete([{ role: "user", content: "hi" }]);
      assert.equal(r.ok, false);
      assert.equal(r.error, "empty_reply");
    },
  );
});

test("null content is an honest empty_reply error", async () => {
  await withServer(
    (req, res) => {
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify(completion(null)));
    },
    async (baseUrl) => {
      const a = new SplashAdapter({ baseUrl });
      const r = await a.complete([{ role: "user", content: "hi" }]);
      assert.equal(r.ok, false);
      assert.equal(r.error, "empty_reply");
    },
  );
});

test("malformed (non-JSON) completion is an honest malformed_reply error", async () => {
  await withServer(
    (req, res) => {
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify(completion("I cannot answer that way, sorry.")));
    },
    async (baseUrl) => {
      const a = new SplashAdapter({ baseUrl });
      const r = await a.complete([{ role: "user", content: "hi" }]);
      assert.equal(r.ok, false);
      assert.equal(r.error, "malformed_reply");
      assert.equal(r.raw, "I cannot answer that way, sorry.");
    },
  );
});

test("HTTP 500 is an honest http_500 error", async () => {
  await withServer(
    (req, res) => {
      res.statusCode = 500;
      res.setHeader("Content-Type", "application/json");
      res.end(JSON.stringify({ error: { message: "boom" } }));
    },
    async (baseUrl) => {
      const a = new SplashAdapter({ baseUrl });
      const r = await a.complete([{ role: "user", content: "hi" }]);
      assert.equal(r.ok, false);
      assert.equal(r.error, "http_500");
    },
  );
});

test("parseEnvelope tolerates fences/prose but never fabricates", () => {
  const good = JSON.stringify({ model: PINNED_MODEL, answer_kind: "abstain", values: [], citations: [] });
  assert.equal(parseEnvelope(good).obj.answer_kind, "abstain");
  assert.equal(parseEnvelope("```json\n" + good + "\n```").extracted, true);
  assert.equal(parseEnvelope("Sure! Here you go: " + good + " hope that helps").extracted, true);
  assert.equal(parseEnvelope("no json here"), null);
  assert.equal(parseEnvelope("[1,2,3]"), null);
  assert.equal(parseEnvelope(null), null);
});
