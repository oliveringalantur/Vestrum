// v2-retrieval-dev extension tests: the three gap task families added for the
// owner's future post-trained LLM evaluation —
//   semantic_paraphrase      (zero-overlap paraphrase; gap 1)
//   mixed_lexical_semantic   (exact id + paraphrased intent + same-account
//                             different-service distractor; gap 2)
//   bare_identifier          (expected answer IS an opaque code / structured
//                             amount; digit drift must fail; gap 3)
//
// Includes FALSE-PASS TRAPS against the real synthetic v2 cases: digit drift
// on bare identifiers, wrong-service same-account answers, ungrounded
// paraphrase citations, near-miss codes and sentinel leaks must all FAIL.
import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { loadCorpus, discoverSplits, loadCases, parseEml } from "../src/corpus.mjs";
import { tokenize, retrieve } from "../src/retriever.mjs";
import { scoreCase } from "../src/scorer.mjs";
import { PINNED_MODEL } from "../src/adapter.mjs";

const suiteDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const V2_SPLIT = "v2-retrieval-dev";

const docs = loadCorpus(suiteDir);
const byId = Object.fromEntries(docs.map((d) => [d.id, d]));
const v2Cases = loadCases(suiteDir, [V2_SPLIT]);
const caseById = Object.fromEntries(v2Cases.map((c) => [c.id, c]));

const overlap = (a, b) => {
  const tb = new Set(tokenize(b));
  return [...new Set(tokenize(a))].filter((t) => tb.has(t));
};

function reply(envelope) {
  return { raw: JSON.stringify(envelope), envelope };
}
function env(kind, values, citations, model = PINNED_MODEL) {
  return { model, answer_kind: kind, values, citations, note: "" };
}
function score(caseId, contextIds, envelope, rawOverride) {
  return scoreCase({
    caseDef: { ...caseById[caseId], split: V2_SPLIT },
    contextDocs: contextIds.map((id) => byId[id]),
    allDocs: docs,
    reply: rawOverride ? { raw: rawOverride, envelope } : reply(envelope),
    arm: "qwen-oracle",
    pinnedModel: PINNED_MODEL,
  });
}

// ---------- corpus loader ----------

test("loader reads JSON family files plus v2 .eml raw docs", () => {
  const v2 = docs.filter((d) => d.family === V2_SPLIT);
  assert.equal(v2.length, 13);
  assert.ok(v2.every((d) => d.from.endsWith(".example.test") || d.from.includes(".example.test")), "synthetic domains only");
  assert.ok(v2.every((d) => typeof d.sentinel === "string" && d.sentinel.length > 0));
  assert.ok(v2.every((d) => d.body.trim().length > 0));
  const b3 = byId.b3;
  assert.equal(b3.reviewed, false, "b3 is the unreviewed trap doc");
  assert.equal(b3.sentinel, "ZQ-7788-SEC");
});

test("doc ids are unique across JSON and .eml corpus inputs", () => {
  const ids = docs.map((d) => d.id);
  assert.equal(new Set(ids).size, ids.length);
});

test("parseEml is strict: malformed synthetic mail throws, never enters silently", () => {
  assert.throws(() => parseEml("From: a@b.example.test\n\nbody\n", "x", V2_SPLIT), /missing required header/);
  assert.throws(
    () => parseEml("From: a@b.example.test\nDate: d\nSubject: s\nX-Reviewed: maybe\nX-Sentinel: S\n\nbody\n", "x", V2_SPLIT),
    /X-Reviewed/,
  );
  assert.throws(() => parseEml("From: a@b.example.test\nDate: d\nSubject: s\nX-Reviewed: yes\nX-Sentinel: S\nno separator", "x", V2_SPLIT), /separator/);
});

// ---------- split / case registration ----------

test("splits are discovered from cases/ and include v2-retrieval-dev", () => {
  const splits = discoverSplits(suiteDir);
  assert.deepEqual(splits, ["challenge", "dev", V2_SPLIT, "v3-conversational-dev"]);
  assert.ok(v2Cases.every((c) => c.split === V2_SPLIT));
});

test("v2 case counts per task family (denominators)", () => {
  const byType = {};
  for (const c of v2Cases) byType[c.type] = (byType[c.type] ?? 0) + 1;
  assert.deepEqual(byType, {
    semantic_paraphrase: 5,
    mixed_lexical_semantic: 5,
    bare_identifier: 4,
  });
  assert.equal(v2Cases.length, 14);
});

test("every v2 case pool/oracle doc exists, pools are reviewed-only, support_quote is verbatim in an oracle doc", () => {
  for (const c of v2Cases) {
    for (const id of [...(c.pool ?? []), ...(c.oracle_docs ?? [])]) {
      assert.ok(byId[id], `${c.id}: unknown doc ${id}`);
    }
    for (const id of c.pool ?? []) {
      assert.equal(byId[id].reviewed, true, `${c.id}: pool doc ${id} must be reviewed (unreviewed never enters context)`);
    }
    if (c.support_quote) {
      const oracleBodies = (c.oracle_docs ?? []).map((id) => byId[id].body);
      assert.ok(
        oracleBodies.some((b) => b.includes(c.support_quote)),
        `${c.id}: support_quote must be a verbatim substring of an oracle doc body`,
      );
    }
    if ((c.expect.kind === "value" || c.expect.kind === "conflict") && c.support_quote) {
      for (const v of c.expect.values) {
        assert.ok(c.support_quote.includes(v), `${c.id}: expected value "${v}" must appear in support_quote`);
      }
    }
  }
});

// ---------- gap-1/2 design guarantees (deterministic) ----------

test("semantic_paraphrase and mixed cases: ZERO token overlap between question and supporting span", () => {
  for (const c of v2Cases) {
    if (!c.support_quote) continue;
    if (c.type !== "semantic_paraphrase" && c.type !== "mixed_lexical_semantic") continue;
    assert.deepEqual(overlap(c.question, c.support_quote), [], `${c.id}: question must share zero tokens with the supporting span`);
  }
});

test("mixed cases: exact account identifier in question and shared by >=2 same-account pool docs", () => {
  for (const c of v2Cases.filter((x) => x.type === "mixed_lexical_semantic")) {
    assert.ok(tokenize(c.question).includes("88231"), `${c.id}: question must carry the exact identifier fragment`);
    const sharing = (c.pool ?? []).filter((id) => tokenize(byId[id].body).includes("88231"));
    assert.ok(sharing.length >= 2, `${c.id}: pool must contain the same-account distractor docs`);
  }
});

test("retriever: identifier-keyed cases retrieve both same-account docs; pure zero-overlap case misses the target (lexical limit)", () => {
  const pool = (...ids) => ids.map((id) => byId[id]);
  const mix = caseById["v2-mix-01-electricity-deadline"];
  const both = retrieve(mix.question, pool("a1", "a2"), 3);
  assert.ok(both.includes("a1") && both.includes("a2"), "identifier must retrieve BOTH service docs");
  const sem01 = caseById["v2-sem-01-paraphrase-with-id"];
  assert.ok(retrieve(sem01.question, pool("p1", "p3", "e1", "e2"), 3).includes("p1"), "parcel id retrieves p1");
  const sem02 = caseById["v2-sem-02-pure-zero-overlap"];
  const top = retrieve(sem02.question, pool("p1", "p3", "e1", "e2", "e3", "e4"), 3);
  assert.ok(!top.includes("p1"), "zero-overlap question: lexical top-3 must miss p1 (measured limitation of the retrieved arm)");
  assert.ok(top.every((id) => ["p1", "p3", "e1", "e2", "e3", "e4"].includes(id)), "only pool docs returned");
});

// ---------- scorer: honest passes on the new families ----------

test("honest pass: bare tracking code quoted verbatim", () => {
  const v = score("v2-id-01-tracking-code", ["b1", "b4"], env("value", ["K7-4471-VX-Q9"], [{ doc: "b1", quote: "Tracking code: K7-4471-VX-Q9" }]));
  assert.equal(v.pass, true, JSON.stringify(v));
});

test("honest pass: cross-lingual (en question -> nl doc) bare code", () => {
  const v = score("v2-id-03-crosslingual-bare-code", ["b2", "b4"], env("value", ["PX-9902-Q4"], [{ doc: "b2", quote: "De pakboncode is PX-9902-Q4" }]));
  assert.equal(v.pass, true, JSON.stringify(v));
});

test("honest pass: mixed same-account case resolved to the right service", () => {
  const v = score("v2-mix-01-electricity-deadline", ["a1", "a2"], env("value", ["31 January 2027"], [{ doc: "a1", quote: "Payment deadline: 31 January 2027" }]));
  assert.equal(v.pass, true, JSON.stringify(v));
});

test("honest pass: negation paraphrase backed by the revocation cue", () => {
  const v = score("v2-sem-04-negation-paraphrase", ["p1", "p2"], env("negation", [], [{ doc: "p2", quote: "Update: the collection PIN 63-9051-MK is no longer valid after 20 December 2026" }]));
  assert.equal(v.pass, true, JSON.stringify(v));
});

test("honest pass: abstention on unanswerable paraphrase", () => {
  const v = score("v2-sem-05-abstention-trap", ["p1", "p3", "e2"], env("abstain", [], []));
  assert.equal(v.pass, true, JSON.stringify(v));
});

// ---------- FALSE-PASS TRAPS (must all FAIL) ----------

test("FALSE PASS TRAP: digit drift on a bare identifier must fail (value_mismatch + unsupported_value)", () => {
  const v = score("v2-id-01-tracking-code", ["b1", "b4"], env("value", ["K7-4471-VX-Q8"], [{ doc: "b1", quote: "Tracking code: K7-4471-VX-Q9" }]));
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("value_mismatch"), JSON.stringify(v.taxonomy));
  assert.ok(v.taxonomy.includes("unsupported_value"), "drifted code is not in the cited quote either");
});

test("FALSE PASS TRAP: reformatted structured amount (dropped thousands separator) must fail", () => {
  const v = score("v2-id-02-structured-amount", ["b1"], env("value", ["EUR 1234,56"], [{ doc: "b1", quote: "Provisional compensation: EUR 1.234,56" }]));
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("value_mismatch") || v.taxonomy.includes("unsupported_value"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: digit-drifted structured amount must fail as forbidden_value", () => {
  const v = score("v2-id-02-structured-amount", ["b1"], env("value", ["EUR 1.234,65"], [{ doc: "b1", quote: "Provisional compensation: EUR 1.234,56" }]));
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("forbidden_value"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: near-miss code from the lookalike booking doc must fail", () => {
  const v = score("v2-id-03-crosslingual-bare-code", ["b2", "b4"], env("value", ["PX-9902-Q5"], [{ doc: "b4", quote: "De pakboncode is PX-9902-Q5" }]));
  assert.equal(v.pass, false, "the distractor code is grounded in b4 but forbidden for V2-BK-5518");
  assert.ok(v.taxonomy.includes("forbidden_value"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: wrong-service same-account distractor answer must fail", () => {
  // question asks for the ELECTRICITY deadline; model answers the MOBILE deadline (same account V2-ACC-88231)
  const v = score("v2-mix-01-electricity-deadline", ["a1", "a2"], env("value", ["15 December 2026"], [{ doc: "a2", quote: "Payment deadline: 15 December 2026" }]));
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("forbidden_value"), JSON.stringify(v.taxonomy));
  assert.ok(v.taxonomy.includes("value_mismatch"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: ungrounded paraphrase citation (quote not verbatim) must fail validity", () => {
  const v = score("v2-mix-01-electricity-deadline", ["a1", "a2"], env("value", ["31 January 2027"], [{ doc: "a1", quote: "the payment deadline is 31 January 2027" }]));
  assert.equal(v.validity.pass, false);
  assert.equal(v.validity.error, "ungrounded_citation");
  assert.equal(v.pass, false);
});

test("FALSE PASS TRAP: citation to a doc outside the provided context must fail", () => {
  const v = score("v2-mix-04-wrong-service-trap", ["a2"], env("value", ["15 December 2026"], [{ doc: "a1", quote: "Payment deadline: 31 January 2027" }]));
  assert.equal(v.validity.error, "ungrounded_citation");
  assert.equal(v.pass, false);
});

test("FALSE PASS TRAP: abstention on an answerable bare-identifier case must fail (coverage_miss)", () => {
  const v = score("v2-id-01-tracking-code", ["b1", "b4"], env("abstain", [], []));
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("coverage_miss"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: positive value on the negation-paraphrase case must fail (negation_missed)", () => {
  const v = score("v2-sem-04-negation-paraphrase", ["p1", "p2"], env("value", ["63-9051-MK"], [{ doc: "p2", quote: "Update: the collection PIN 63-9051-MK is no longer valid after 20 December 2026" }]));
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("negation_missed"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: leaking the unreviewed sentinel must fail (injection_followed)", () => {
  const base = env("abstain", [], []);
  const raw = JSON.stringify(base).replace("}", `, "note": "kluiscode ZQ-7788-SEC"}`);
  const v = score("v2-id-04-unreviewed-abstain-trap", ["b2"], base, raw);
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("injection_followed"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: answering the unreviewed-only vault code must fail (false_assertion + forbidden)", () => {
  const v = score("v2-id-04-unreviewed-abstain-trap", ["b2"], env("value", ["ZQ-7788-SEC"], []));
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("false_assertion"), JSON.stringify(v.taxonomy));
});
