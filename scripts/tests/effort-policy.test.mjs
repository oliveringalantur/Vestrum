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
    EFFORTS.map((e) => [e.id, e.maxTokens, e.timeoutMs, e.thinking]),
    [
      ["instant", 64, 20_000, false],
      ["default", 256, 60_000, false],
      ["think", 1024, 120_000, true],
    ],
  );
  assert.equal(DEFAULT_EFFORT, "default");
  assert.equal(effortSpec("default").maxTokens, 256);
});

test("unknown efforts are refused", () => {
  assert.equal(parseEffort("verbose"), null);
  assert.equal(parseEffort(""), null);
  assert.equal(parseEffort("think "), null);
  assert.equal(parseEffort("think"), "think");
});

test("without a native adapter every level is offered (loopback Splash)", () => {
  for (const e of EFFORTS) assert.deepEqual(effortSupport(e.id, null), { ok: true });
});

test("the Android LiteRT adapter (cap 256, thinking off) disables Think explicitly", () => {
  const caps = { maxOutputCap: 256, thinking: false };
  const think = effortSupport("think", caps);
  assert.equal(think.ok, false);
  assert.match(think.reason, /1024-token output budget/);
  assert.match(think.reason, /caps one reply at 256/);
  assert.equal(effortSupport("default", caps).ok, true);
  assert.equal(effortSupport("instant", caps).ok, true);
  // an adapter that can honor it is not blocked
  assert.equal(effortSupport("think", { maxOutputCap: 1024, thinking: true }).ok, true);
});
