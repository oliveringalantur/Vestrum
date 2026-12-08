// Unit tests for the pure SSE stream handling (src/splashStream.ts): the
// single-decode TextDecoder path (multi-byte UTF-8 split across chunks) and
// the fail-closed completion-envelope assembly (model / finish_reason come
// only from what the server stream reported). No network, no browser, no
// worker — Run with: node --test scripts/tests/
import { test } from "node:test";
import assert from "node:assert/strict";

const { createSseParser, createStreamAccumulator, extractStreamingAnswer } = await import(
  "../../src/splashStream.ts"
);

const enc = new TextEncoder();

function chunkEvents(body, splits) {
  // Feed `body` to the parser in the given byte-length pieces.
  const bytes = enc.encode(body);
  const events = [];
  const parser = createSseParser((p) => events.push(p));
  let off = 0;
  for (const n of splits) {
    parser.push(bytes.slice(off, off + n));
    off += n;
  }
  if (off < bytes.length) parser.push(bytes.slice(off));
  parser.flush();
  return { events, text: parser.text };
}

test("each chunk is decoded exactly once; SSE data lines arrive per event", () => {
  const body = 'data: {"a":1}\n\ndata: {"b":2}\n\ndata: [DONE]\n\n';
  const { events, text } = chunkEvents(body, [7, 5, 100]);
  assert.deepEqual(events, ['{"a":1}', '{"b":2}', "[DONE]"]);
  assert.equal(text, body);
});

test("multi-byte UTF-8 split across chunk boundaries survives (no double decode)", () => {
  // "café 🎉" contains a 2-byte é and a 4-byte emoji; split mid-sequence.
  const payload = JSON.stringify({ t: "café 🎉 — Zoë" });
  const body = "data: " + payload + "\n\n";
  const bytes = enc.encode(body);
  // Split inside the é (0xC3 0xA9) and inside the emoji (4-byte sequence).
  const eIdx = bytes.indexOf(0xc3); // first byte of é
  const splits = [eIdx + 1, 3, bytes.length - eIdx - 4, 2, 1]; // ends mid-emoji too
  const { events, text } = chunkEvents(body, splits);
  assert.equal(text, body);
  assert.equal(events.length, 1);
  assert.deepEqual(JSON.parse(events[0]), { t: "café 🎉 — Zoë" });
  // The old double-decode bug produced U+FFFD replacement chars here.
  assert.ok(!events[0].includes("�"), "no replacement characters");
  assert.ok(!text.includes("�"), "raw text intact");
});

test("decoder tail is flushed once and a trailing unterminated data line is emitted", () => {
  const body = 'data: {"x":1}\n\ndata: {"tail":true}'; // no trailing newline
  const { events, text } = chunkEvents(body, [4, 9, 40]);
  assert.deepEqual(events, ['{"x":1}', '{"tail":true}']);
  assert.equal(text, body);
});

test("CRLF line endings are handled", () => {
  const { events } = chunkEvents('data: a\r\n\r\ndata: b\r\n\r\n', [6, 20]);
  assert.deepEqual(events, ["a", "b"]);
});

test("accumulator records the server-reported model and finish_reason verbatim", () => {
  const acc = createStreamAccumulator();
  acc.note({
    id: "c",
    object: "chat.completion.chunk",
    model: "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL",
    choices: [{ index: 0, delta: { content: '{"status":' }, finish_reason: null }],
  });
  acc.note({
    model: "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL",
    choices: [{ index: 0, delta: { content: '"answered"}' }, finish_reason: null }],
  });
  acc.note({
    model: "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL",
    choices: [{ index: 0, delta: {}, finish_reason: "stop" }],
  });
  assert.equal(acc.content, '{"status":"answered"}');
  assert.equal(acc.reportedModel, "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL");
  assert.equal(acc.modelConflict, false);
  assert.equal(acc.finishReason, "stop");
  const env = JSON.parse(acc.envelope(123));
  assert.equal(env.model, "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL");
  assert.equal(env.choices[0].finish_reason, "stop");
  assert.equal(env.choices[0].message.content, '{"status":"answered"}');
  assert.equal(env.created, 123);
});

test("envelope never fabricates the model from the request (wrong model passes through)", () => {
  const acc = createStreamAccumulator();
  acc.note({ model: "some/other-model:evil", choices: [{ delta: { content: "x" }, finish_reason: "stop" }] });
  const env = JSON.parse(acc.envelope(0));
  assert.equal(env.model, "some/other-model:evil"); // passed through; Rust splashCommit rejects it
  assert.equal(env.choices[0].finish_reason, "stop");
});

test("envelope fails closed: no model -> null, conflicting models -> empty", () => {
  const none = createStreamAccumulator();
  none.note({ choices: [{ delta: { content: "hi" }, finish_reason: "stop" }] });
  assert.equal(JSON.parse(none.envelope(0)).model, null);

  const conflict = createStreamAccumulator();
  conflict.note({ model: "a/model", choices: [{ delta: { content: "h" } }] });
  conflict.note({ model: "b/model", choices: [{ delta: { content: "i" } }] });
  assert.equal(conflict.modelConflict, true);
  assert.equal(conflict.reportedModel, "");
  assert.equal(JSON.parse(conflict.envelope(0)).model, "");
});

test("envelope never defaults finish_reason: absent -> null, length -> passthrough", () => {
  const absent = createStreamAccumulator();
  absent.note({ model: "m", choices: [{ delta: { content: "partial" } }] });
  absent.note({ model: "m", choices: [{ delta: {}, finish_reason: null }] });
  const env = JSON.parse(absent.envelope(0));
  assert.equal(env.choices[0].finish_reason, null); // Rust rejects (no clean stop)

  const length = createStreamAccumulator();
  length.note({ model: "m", choices: [{ delta: { content: "partial" }, finish_reason: null }] });
  length.note({ model: "m", choices: [{ delta: {}, finish_reason: "length" }] });
  const env2 = JSON.parse(length.envelope(0));
  assert.equal(env2.choices[0].finish_reason, "length"); // truncation passes through; Rust rejects
});

test("non-JSON / malformed events are ignored by the accumulator", () => {
  const acc = createStreamAccumulator();
  acc.note("not an object");
  acc.note(null);
  acc.note({ choices: "nope" });
  assert.equal(acc.content, "");
  assert.equal(acc.reportedModel, null);
  assert.equal(acc.finishReason, null);
});

test("extractStreamingAnswer reveals prose progressively without exposing JSON or <think>", () => {
  assert.equal(extractStreamingAnswer(""), null);
  assert.equal(extractStreamingAnswer('{"status":"answered"'), null);
  assert.equal(extractStreamingAnswer('{"status":"abstain","answer":null,"citations":[]}'), null);
  assert.equal(extractStreamingAnswer("<think>internal reasoning..."), null);
  assert.equal(
    extractStreamingAnswer('<think>ok</think>{"status":"answered","answer":"Hello\\n\\"world\\""'),
    'Hello\n"world"',
  );
  // Partial escape at chunk boundary is held cleanly rather than emitting stray backslashes.
  assert.equal(
    extractStreamingAnswer('{"status":"answered","answer":"Line one\\'),
    "Line one",
  );
  assert.equal(
    extractStreamingAnswer('{"status":"answered","answer":"Caf\\u00e9","citations":[1]}'),
    "Café",
  );
});
