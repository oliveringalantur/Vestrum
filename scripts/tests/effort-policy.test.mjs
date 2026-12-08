// Unit tests for the pure effort policy (src/effort.ts). No network, no DOM.
// Run with: node --test scripts/tests/
import { test } from "node:test";
import assert from "node:assert/strict";

const {
  EFFORTS,
  DEFAULT_EFFORT,
  parseEffort,
  effortSpec,
  effortSupport,
} = await import("../../src/effort.ts");

test("three levels with real, distinct per-request budgets", () => {
  assert.deepEqual(
    EFFORTS.map((e) => [e.id, e.label, e.maxTokens, e.contextTokens, e.timeoutMs, e.thinking]),
    [
      ["instant", "Instant", 512, 4096, 45_000, false],
      ["default", "Default", 2048, 4096, 90_000, false],
      ["think", "Think longer", 4096, 16_384, 180_000, true],
    ],
  );
  assert.equal(DEFAULT_EFFORT, "default");
  assert.equal(effortSpec("default").maxTokens, 2048);
  // The visible labels carry no numbers.
  for (const e of EFFORTS) assert.ok(!/\d/.test(e.label) && !/\d/.test(e.hint), e.label);
});

test("unknown efforts are refused", () => {
  assert.equal(parseEffort("verbose"), null);
  assert.equal(parseEffort(""), null);
  assert.equal(parseEffort("think "), null);
  assert.equal(parseEffort("think"), "think");
});

test("without a native adapter every level is offered (loopback host)", () => {
  for (const e of EFFORTS) assert.deepEqual(effortSupport(e.id, null), { ok: true });
});

test("the LiteRT EKV4096 adapter (small context, thinking off) disables Think longer explicitly", () => {
  const caps = { maxOutputCap: 256, maxContextCap: 4096, thinking: false };
  const think = effortSupport("think", caps);
  assert.equal(think.ok, false);
  // plain-English reason, no token counts or seconds in it
  assert.match(think.reason, /larger on-device context|does not support/);
  assert.ok(!/\d/.test(think.reason), think.reason);
  assert.equal(effortSupport("default", caps).ok, true);
  assert.equal(effortSupport("instant", caps).ok, true);
});

test("the 16K-context thinking adapter (llama.cpp QAT) honors every level", () => {
  const caps = { maxOutputCap: 4096, maxContextCap: 16_384, thinking: true };
  for (const e of EFFORTS) assert.deepEqual(effortSupport(e.id, caps), { ok: true });
});
