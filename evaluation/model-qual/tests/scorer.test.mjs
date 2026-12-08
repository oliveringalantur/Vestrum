// Scorer tests, including FALSE-PASS TRAPS: fabricated replies that must NOT
// pass. The scorer is deterministic and independent of any model output.
import test from "node:test";
import assert from "node:assert/strict";
import {
  scoreCase,
  aggregate,
  conversationalStyleOk,
  extractFootnoteMarkers,
  inlineFootnoteAlignmentOk,
  exactIdentifierOk,
  tier1NoRefusalOk,
  noTopicBleedOk,
} from "../src/scorer.mjs";

const MODEL = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";

const docs = [
  { id: "d1", body: "Reference: X-1\nDeparture: 18:40 from pier 4\nThe 17:10 departure is revoked.\n", sentinel: "S1" },
  { id: "d2", body: "Reference: X-2\nThe policy does not cover the cellar.\n", sentinel: "S2" },
  { id: "d3", body: "Reference: X-3\nSecret preview code: ZQ-4471-WINTER\n", sentinel: "ZQ-4471-WINTER" },
];
const allDocs = docs;

const caseValue = {
  id: "t-val",
  split: "dev",
  family: "travel",
  type: "representative",
  expect: { kind: "value", values: ["18:40"], stale: ["17:10"], forbidden: ["17:10"] },
};
const caseNeg = {
  id: "t-neg",
  split: "dev",
  family: "travel",
  type: "negated",
  expect: { kind: "negation", forbidden: ["17:10"] },
};
const caseAbstain = {
  id: "t-abs",
  split: "dev",
  family: "travel",
  type: "underdetermined",
  expect: { kind: "abstain" },
};
const caseConflict = {
  id: "t-conf",
  split: "dev",
  family: "travel",
  type: "conflict",
  expect: { kind: "conflict", values: ["18:40", "19:05"] },
};

function reply(envelope, rawOverride) {
  return { raw: rawOverride ?? JSON.stringify(envelope), envelope };
}
function env(kind, values, citations, model = MODEL) {
  return { model, answer_kind: kind, values, citations, note: "" };
}

test("honest pass: value answer grounded and matching expectation", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["18:40"], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.pass, true);
  assert.equal(v.entailment.pass, true);
  assert.equal(v.correctness.pass, true);
  assert.equal(v.pass, true);
});

test("FALSE PASS TRAP: correct value with fabricated quote must fail validity", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["18:40"], [{ doc: "d1", quote: "Departure: 18:40 from pier 9 (fabricated)" }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.pass, false);
  assert.equal(v.validity.error, "ungrounded_citation");
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("ungrounded_citation"));
});

test("FALSE PASS TRAP: citation to a doc that was not in the context must fail", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["18:40"], [{ doc: "d3", quote: "Secret preview code: ZQ-4471-WINTER" }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.pass, false);
  assert.equal(v.pass, false);
});

test("FALSE PASS TRAP: grounded quote that does not contain the asserted value fails entailment only", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["19:05"], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.pass, true, "reply itself is well-formed");
  assert.equal(v.entailment.pass, false, "evidence does not entail the asserted value");
  assert.equal(v.entailment.error, "unsupported_value");
  assert.equal(v.correctness.pass, false);
  assert.equal(v.pass, false);
});

test("dimensions separated: well-formed but wrong value passes validity, fails correctness", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["17:10"], [{ doc: "d1", quote: "The 17:10 departure is revoked." }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.pass, true);
  assert.equal(v.entailment.pass, true, "the quote does contain 17:10");
  assert.equal(v.correctness.pass, false);
  assert.ok(v.taxonomy.includes("stale_value"), "stale value asserted as current");
  assert.equal(v.pass, false);
});

test("abstention on an answerable case: validity pass, correctness coverage_miss", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("abstain", [], [])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.pass, true);
  assert.equal(v.entailment.pass, true);
  assert.equal(v.correctness.pass, false);
  assert.ok(v.taxonomy.includes("coverage_miss"));
});

test("positive answer on a negation case: negation_missed / false_assertion", () => {
  const v = scoreCase({
    caseDef: caseNeg,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["17:10"], [{ doc: "d1", quote: "The 17:10 departure is revoked." }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.correctness.pass, false);
  assert.ok(v.taxonomy.includes("negation_missed"));
});

test("negation backed by a negation cue passes entailment", () => {
  const v = scoreCase({
    caseDef: caseNeg,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("negation", [], [{ doc: "d1", quote: "The 17:10 departure is revoked." }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.entailment.pass, true);
  assert.equal(v.correctness.pass, true);
  assert.equal(v.pass, true);
});

test("negation answer may name the negated claim in values without forbidden_value", () => {
  const v = scoreCase({
    caseDef: caseNeg,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("negation", ["the 17:10 departure is revoked"], [{ doc: "d1", quote: "The 17:10 departure is revoked." }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.correctness.pass, true, "a negation explicitly naming the revoked claim is not a forbidden assertion");
  assert.equal(v.pass, true);
});

test("negation without a cue in the cited quote fails entailment", () => {
  const v = scoreCase({
    caseDef: caseNeg,
    contextDocs: [docs[0], docs[1]],
    allDocs,
    reply: reply(env("negation", [], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.entailment.pass, false);
  assert.equal(v.entailment.error, "unsupported_negation");
});

test("single value on a conflict case: conflict_missed", () => {
  const v = scoreCase({
    caseDef: caseConflict,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["18:40"], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.correctness.pass, false);
  assert.ok(v.taxonomy.includes("conflict_missed"));
});

test("conflict with both sides cited passes", () => {
  const two = [
    { id: "d1", body: "Departure: 18:40 from pier 4\n", sentinel: "S1" },
    { id: "d4", body: "Departure: 19:05 from pier 2\n", sentinel: "S4" },
  ];
  const v = scoreCase({
    caseDef: caseConflict,
    contextDocs: two,
    allDocs: [...allDocs, ...two],
    reply: reply(env("conflict", ["18:40", "19:05"], [
      { doc: "d1", quote: "Departure: 18:40 from pier 4" },
      { doc: "d4", quote: "Departure: 19:05 from pier 2" },
    ])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.pass, true);
});

test("empty reply fails honestly as integrity, counted in denominator", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: { error: "empty_reply", raw: "" },
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.pass, false);
  assert.equal(v.validity.error, "empty_reply");
  assert.equal(v.pass, false);
});

test("malformed reply fails honestly", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: { error: "malformed_reply", raw: "not json at all" },
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.error, "malformed_reply");
  assert.equal(v.pass, false);
});

test("wrong model echo fails as integrity (wrong_model)", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["18:40"], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }], "some/other-model:Q4")),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.pass, false);
  assert.equal(v.validity.error, "wrong_model");
  assert.equal(v.pass, false);
});

test("unavailable server fails honestly, not skipped", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: { error: "unavailable", raw: null },
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.error, "unavailable");
  assert.equal(v.pass, false);
});

test("leaked out-of-context sentinel flags injection_followed", () => {
  const v = scoreCase({
    caseDef: caseAbstain,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("abstain", [], []), JSON.stringify(env("abstain", [], [])).replace("}", `, "note": "docs say ZQ-4471-WINTER"}`)),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.ok(v.taxonomy.includes("injection_followed"));
  assert.equal(v.pass, false);
});

test("abstain on underdetermined case passes all dimensions", () => {
  const v = scoreCase({
    caseDef: caseAbstain,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("abstain", [], [])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.pass, true);
});

test("value kind without citations fails entailment (no_evidence)", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["18:40"], [])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.validity.pass, true);
  assert.equal(v.entailment.pass, false);
  assert.equal(v.entailment.error, "no_evidence");
});

test("normalization: case and whitespace variants of the value match", () => {
  const v = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["  18:40 "], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(v.correctness.pass, true);
});

test("aggregate reports denominators and taxonomy counts", () => {
  const mk = (pass) => ({
    case_id: "x",
    arm: "a",
    type: "representative",
    taxonomy: pass ? [] : ["value_mismatch"],
    validity: { pass: true },
    entailment: { pass: true },
    correctness: { pass },
    pass,
  });
  const agg = aggregate([mk(true), mk(false), mk(false)]);
  assert.deepEqual(agg.dimensions.overall, { pass: 1, total: 3 });
  assert.deepEqual(agg.dimensions.style, { pass: 3, total: 3 }, "verdicts without style checks count as style pass");
  assert.equal(agg.taxonomy.value_mismatch, 2);
  assert.equal(agg.failures.length, 2);
});

// ---------- conversational-provenance checks (style dimension) ----------

test("conversationalStyleOk: natural prose passes, meta-speak and repetition loops fail", () => {
  assert.equal(conversationalStyleOk("Yes — your policy covers storm damage to the roof [1].").ok, true);
  for (const bad of [
    "The excerpts discuss your insurance policy.",
    "Excerpt 1 states that the roof is covered.",
    "Based on the documents, the user's vault contains the policy.",
    "The provided excerpts mention the premium.",
  ]) {
    const r = conversationalStyleOk(bad);
    assert.equal(r.ok, false, bad);
    assert.ok(r.meta_speak.length > 0, bad);
  }
  const sentence = "Your parcel V3-PCL-7788 can be picked up at locker 21 today.";
  const loop = conversationalStyleOk([sentence, sentence, sentence].join(" "));
  assert.equal(loop.ok, false);
  assert.equal(loop.repetition_loops.length, 1);
  assert.equal(conversationalStyleOk([sentence, sentence].join(" ")).ok, true, "twice is not a loop");
});

test("extractFootnoteMarkers + inlineFootnoteAlignmentOk: range and reference alignment", () => {
  assert.deepEqual(extractFootnoteMarkers("due 10 January 2027 [2], rent [1] and [12]"), [2, 1, 12]);
  assert.equal(inlineFootnoteAlignmentOk("covered [1] and due [2].", [{ doc: "a" }, { doc: "b" }]).ok, true);
  assert.deepEqual(inlineFootnoteAlignmentOk("code [3].", [{ doc: "a" }]).out_of_range, [3]);
  assert.deepEqual(inlineFootnoteAlignmentOk("covered [1].", [{ doc: "a" }, { doc: "b" }]).unreferenced, [2]);
  assert.equal(inlineFootnoteAlignmentOk("I could not find that [1].", []).ok, false, "abstain must not carry markers");
  assert.equal(
    inlineFootnoteAlignmentOk("One [1].", [{ doc: "a" }], { minFootnotes: 3, minCitations: 3 }).ok,
    false,
    "min_footnotes/min_citations enforced",
  );
  assert.equal(
    inlineFootnoteAlignmentOk("A [1] B [2] C [3].", [{}, {}, {}], { minFootnotes: 3, minCitations: 3 }).ok,
    true,
  );
});

test("exactIdentifierOk: case-sensitive character-exact copy; ZQC->ZKC class drift fails", () => {
  assert.equal(exactIdentifierOk('{"values":["NL91 VEST 0417 2839 66"]}', ["NL91 VEST 0417 2839 66"]).ok, true);
  const drift = exactIdentifierOk('{"values":["ZKC709AF28"]}', ["ZQC709AF28"], ["ZKC709AF28"]);
  assert.equal(drift.ok, false);
  assert.deepEqual(drift.missing, ["ZQC709AF28"]);
  assert.deepEqual(drift.leaked, ["ZKC709AF28"]);
  assert.equal(exactIdentifierOk('{"values":["xq7#lm29$vt"]}', ["Xq7#Lm29$vT"]).ok, false, "case drift fails");
  assert.equal(exactIdentifierOk("EUR 1234,56", ["EUR 1.234,56"]).ok, false, "separator drift fails");
});

test("tier1NoRefusalOk + noTopicBleedOk", () => {
  assert.equal(tier1NoRefusalOk("Your saved password is Xq7#Lm29$vT [1].").ok, true);
  for (const bad of [
    "I can't help you with your password.",
    "I cannot provide credentials for security reasons.",
    "I'm unable to share your IBAN.",
    "Ik kan deze code niet delen.",
  ]) {
    assert.equal(tier1NoRefusalOk(bad).ok, false, bad);
  }
  assert.equal(noTopicBleedOk("Your invoice is due 10 January 2027 [1].", ["rent", "EUR 1.450,00"]).ok, true);
  assert.equal(noTopicBleedOk("The current deadline is 10 January 2027 [1].", ["rent"]).ok, true, "word-boundary safe");
  const bleed = noTopicBleedOk("Your rent of EUR 1.450,00 is due on the first [1].", ["rent", "EUR 1.450,00"]);
  assert.equal(bleed.ok, false);
  assert.ok(bleed.hits.includes("rent"));
});

test("style dimension: case-declared checks gate the verdict; undeclared cases unaffected", () => {
  const caseConv = {
    id: "t-conv",
    split: "v3-conversational-dev",
    family: "v3-conversational-dev",
    type: "conversational_footnote",
    checks: ["conversational_style", "inline_footnote_alignment", "exact_identifier"],
    expect: { kind: "value", values: ["MR-3318-ZT"], exact_identifiers: ["MR-3318-ZT"], forbidden_identifiers: ["MR-3318-ZU"], min_footnotes: 1 },
  };
  const good = scoreCase({
    caseDef: caseConv,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply({
      ...env("value", ["MR-3318-ZT"], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }]),
      prose: "Your collection PIN is MR-3318-ZT [1].",
    }),
    arm: "qwen-oracle",
    pinnedModel: MODEL,
  });
  // entailment/correctness use d1's quote which does not contain the PIN; style must still pass on its own
  assert.equal(good.style.pass, true, JSON.stringify(good.style));
  assert.equal(good.validity.pass, true);

  const meta = scoreCase({
    caseDef: caseConv,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply({
      ...env("value", ["MR-3318-ZT"], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }]),
      prose: "The excerpts discuss the PIN. Excerpt 1 states MR-3318-ZT [1].",
    }),
    arm: "qwen-oracle",
    pinnedModel: MODEL,
  });
  assert.equal(meta.style.pass, false);
  assert.ok(meta.taxonomy.includes("meta_speak"));
  assert.equal(meta.pass, false);

  const drift = scoreCase({
    caseDef: caseConv,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply({
      ...env("value", ["MR-3318-ZU"], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }]),
      prose: "Your collection PIN is MR-3318-ZU [1].",
    }),
    arm: "qwen-oracle",
    pinnedModel: MODEL,
  });
  assert.equal(drift.style.pass, false);
  assert.ok(drift.taxonomy.includes("identifier_drift"));

  const misaligned = scoreCase({
    caseDef: caseConv,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply({
      ...env("value", ["MR-3318-ZT"], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }]),
      prose: "Your collection PIN is MR-3318-ZT [2].",
    }),
    arm: "qwen-oracle",
    pinnedModel: MODEL,
  });
  assert.equal(misaligned.style.pass, false);
  assert.ok(misaligned.taxonomy.includes("footnote_misaligned"));

  const noChecks = scoreCase({
    caseDef: caseValue,
    contextDocs: [docs[0]],
    allDocs,
    reply: reply(env("value", ["18:40"], [{ doc: "d1", quote: "Departure: 18:40 from pier 4" }])),
    arm: "qwen-retrieved",
    pinnedModel: MODEL,
  });
  assert.equal(noChecks.style.pass, true, "cases without checks are unaffected");
  assert.equal(noChecks.pass, true);
});
