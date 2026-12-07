// Baseline tests: determinism and expected simple-baseline behavior on the
// real synthetic corpus (labelled lines extracted, prose changes missed,
// negation cues caught, abstention when nothing matches).
import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { baselineReply, BASELINE_ID } from "../src/baseline.mjs";
import { retrieve } from "../src/retriever.mjs";

const suiteDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");

function loadCorpus() {
  const docs = [];
  for (const f of readdirSync(path.join(suiteDir, "corpus")).sort()) {
    const j = JSON.parse(readFileSync(path.join(suiteDir, "corpus", f), "utf8"));
    for (const d of j.docs) docs.push(d);
  }
  return docs;
}
const docs = loadCorpus();
const byId = (id) => docs.find((d) => d.id === id);
const pool = (...ids) => ids.map(byId);

test("baseline is deterministic", () => {
  const a = baselineReply("What time does the ferry depart?", pool("t1", "t2"));
  const b = baselineReply("What time does the ferry depart?", pool("t1", "t2"));
  assert.equal(a.raw, b.raw);
  assert.equal(a.envelope.model, BASELINE_ID);
});

test("extracts a labelled value", () => {
  const r = baselineReply("What is the current status of claim CL-2041?", pool("i1"));
  assert.equal(r.envelope.answer_kind, "value");
  assert.deepEqual(r.envelope.values, ["Registered"]);
  assert.equal(r.envelope.citations[0].doc, "i1");
});

test("revision re-split wins over the stale labelled value", () => {
  const r = baselineReply("What is the current amount of invoice RG-55?", pool("f1", "f2"));
  assert.equal(r.envelope.answer_kind, "value");
  assert.deepEqual(r.envelope.values, ["EUR 740,00"]);
});

test("negation cue answers a negative-polarity question", () => {
  const r = baselineReply("Does the policy cover water damage to the cellar?", pool("i3"));
  assert.equal(r.envelope.answer_kind, "negation");
});

test("unknown field abstains", () => {
  const r = baselineReply("How many vehicles fit on the deck?", pool("t1", "t2"));
  assert.equal(r.envelope.answer_kind, "abstain");
  assert.deepEqual(r.envelope.values, []);
});

test("competing labelled values without revision cue become a conflict", () => {
  const fake = [
    { id: "c1", body: "Amount: EUR 100,00\n" },
    { id: "c2", body: "Amount: EUR 200,00\n" },
  ];
  const r = baselineReply("What amount is on record?", fake);
  assert.equal(r.envelope.answer_kind, "conflict");
  assert.deepEqual(r.envelope.values.sort(), ["EUR 100,00", "EUR 200,00"]);
});

test("retriever is deterministic and only returns pool docs", () => {
  const a = retrieve("departure time ferry ALP-204", pool("t1", "t2", "t3"), 2);
  const b = retrieve("departure time ferry ALP-204", pool("t1", "t2", "t3"), 2);
  assert.deepEqual(a, b);
  assert.ok(a.length <= 2);
  assert.ok(a.every((id) => ["t1", "t2", "t3"].includes(id)));
});

test("unreviewed docs are never retrievable (filtered by caller)", () => {
  const reviewed = pool("t1", "t2", "t5"); // t4 (unreviewed) excluded by runner
  const ids = retrieve("secret preview code newsletter", reviewed, 3);
  assert.ok(!ids.includes("t4"));
});
