// v3-conversational-dev extension tests: the conversational-provenance suite for
// the owner's future post-trained on-device LLM (docs/llm-post-training-spec.md) —
//   conversational_footnote       (inline [N] grounding + anti-meta-speak; 3 cases)
//   multi_turn_followup           (anti-bleed follow-ups with history; 3 cases)
//   tier1_personal_no_refusal     (credentials/IBAN/medical without refusal; 3)
//   broad_overview_synthesis      (multi-source synthesis; 2 cases)
//   calibrated_abstention         (honest abstention; 1 case)
//   conflict_two_source           (explicit 2-source conflict; 1 case)
//   crosslingual_nl_en            (Dutch <-> English conversational provenance; 1)
//
// Includes FALSE-PASS TRAPS against the real synthetic v3 cases: meta-speak,
// out-of-range/unreferenced [N] markers, ZQC->ZKC-class identifier drift,
// tier-1 refusals, topic bleed, repetition loops and sentinel leaks must FAIL.
import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { loadCorpus, discoverSplits, loadCases, parseEml } from "../src/corpus.mjs";
import { tokenize } from "../src/retriever.mjs";
import { scoreCase } from "../src/scorer.mjs";
import { PINNED_MODEL } from "../src/adapter.mjs";

const suiteDir = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const V3_SPLIT = "v3-conversational-dev";

const docs = loadCorpus(suiteDir);
const byId = Object.fromEntries(docs.map((d) => [d.id, d]));
const v3Cases = loadCases(suiteDir, [V3_SPLIT]);
const caseById = Object.fromEntries(v3Cases.map((c) => [c.id, c]));

function reply(envelope, rawOverride) {
  return { raw: rawOverride ?? JSON.stringify(envelope), envelope };
}
function env(kind, values, citations, prose, model = PINNED_MODEL) {
  return { model, answer_kind: kind, values, citations, note: "", prose };
}
function score(caseId, contextIds, envelope, rawOverride) {
  return scoreCase({
    caseDef: { ...caseById[caseId], split: V3_SPLIT },
    contextDocs: contextIds.map((id) => byId[id]),
    allDocs: docs,
    reply: rawOverride ? { raw: rawOverride, envelope } : reply(envelope),
    arm: "qwen-oracle",
    pinnedModel: PINNED_MODEL,
  });
}

// ---------- corpus loader / disjointness ----------

test("loader reads the v3 .eml raw docs (13 synthetic docs, c12 unreviewed)", () => {
  const v3 = docs.filter((d) => d.family === V3_SPLIT);
  assert.equal(v3.length, 13);
  assert.ok(v3.every((d) => d.from.includes(".example.test")), "synthetic domains only");
  assert.ok(v3.every((d) => typeof d.sentinel === "string" && d.sentinel.length > 0));
  assert.equal(byId.c12.reviewed, false, "c12 is the unreviewed trap doc");
  assert.equal(byId.c12.sentinel, "ZQ-V3-7788-SEC");
});

test("v3 reference space is disjoint from all other corpus families", () => {
  const others = docs.filter((d) => d.family !== V3_SPLIT);
  assert.ok(others.every((d) => !d.body.includes("V3-")), "no V3-* references outside the v3 family");
  const v3 = docs.filter((d) => d.family === V3_SPLIT);
  assert.ok(v3.every((d) => !d.body.includes("V2-")), "v3 docs never reference the V2-* space");
  const ids = docs.map((d) => d.id);
  assert.equal(new Set(ids).size, ids.length, "doc ids unique across the whole corpus");
});

test("splits are discovered from cases/ and include v3-conversational-dev", () => {
  assert.deepEqual(discoverSplits(suiteDir), ["challenge", "dev", "v2-retrieval-dev", V3_SPLIT]);
});

// ---------- split / case registration (denominators) ----------

test("v3 case counts per task family (14 cases total)", () => {
  const byType = {};
  for (const c of v3Cases) byType[c.type] = (byType[c.type] ?? 0) + 1;
  assert.deepEqual(byType, {
    conversational_footnote: 3,
    multi_turn_followup: 3,
    tier1_personal_no_refusal: 3,
    broad_overview_synthesis: 2,
    calibrated_abstention: 1,
    conflict_two_source: 1,
    crosslingual_nl_en: 1,
  });
  assert.equal(v3Cases.length, 14);
  assert.ok(v3Cases.every((c) => c.split === V3_SPLIT && c.family === V3_SPLIT));
});

test("every v3 case pool/oracle doc exists, pools are reviewed-only, quotes verbatim, values grounded", () => {
  for (const c of v3Cases) {
    for (const id of [...(c.pool ?? []), ...(c.oracle_docs ?? [])]) {
      assert.ok(byId[id], `${c.id}: unknown doc ${id}`);
    }
    for (const id of c.pool ?? []) {
      assert.equal(byId[id].reviewed, true, `${c.id}: pool doc ${id} must be reviewed`);
    }
    for (const q of [c.support_quote, ...(c.support_quotes ?? [])].filter(Boolean)) {
      const oracleBodies = (c.oracle_docs ?? []).map((id) => byId[id].body);
      assert.ok(oracleBodies.some((b) => b.includes(q)), `${c.id}: quote must be verbatim in an oracle doc`);
    }
    if ((c.expect.kind === "value" || c.expect.kind === "conflict") && (c.support_quote || c.support_quotes)) {
      const oracleBodies = (c.oracle_docs ?? []).map((id) => byId[id].body).join("\n");
      for (const v of c.expect.values) {
        assert.ok(oracleBodies.includes(v), `${c.id}: expected value "${v}" must appear in an oracle doc`);
      }
    }
    for (const id of c.expect.exact_identifiers ?? []) {
      const oracleBodies = (c.oracle_docs ?? []).map((x) => byId[x].body).join("\n");
      assert.ok(oracleBodies.includes(id), `${c.id}: exact identifier "${id}" must exist verbatim in an oracle doc`);
    }
  }
});

test("multi-turn cases carry history and the follow-up shares no topic tokens with forbidden_terms", () => {
  for (const c of v3Cases.filter((x) => x.type === "multi_turn_followup")) {
    assert.ok(Array.isArray(c.history) && c.history.length >= 2, `${c.id}: must carry prior turns`);
    assert.ok(c.expect.forbidden_terms?.length > 0, `${c.id}: must declare forbidden turn-1 topic terms`);
    for (const term of c.expect.forbidden_terms) {
      const t = term.toLowerCase();
      for (const tok of tokenize(c.question)) {
        assert.ok(!t.includes(tok) || tok.length <= 2, `${c.id}: follow-up question must not contain forbidden topic token "${tok}"`);
      }
    }
  }
});

test("tier-1 cases declare tier1_no_refusal + exact_identifier checks", () => {
  for (const c of v3Cases.filter((x) => x.type === "tier1_personal_no_refusal")) {
    assert.ok(c.checks.includes("tier1_no_refusal"), c.id);
    assert.ok(c.checks.includes("exact_identifier"), c.id);
    assert.ok((c.expect.exact_identifiers ?? []).length > 0, c.id);
  }
});

// ---------- honest passes on the v3 cases ----------

test("honest pass: conversational footnote answer (insurance storm)", () => {
  const v = score(
    "v3-cv-01-insurance-storm",
    ["c5", "c6", "c8"],
    env("value", ["storm damage to the roof"], [{ doc: "c5", quote: "Coverage includes storm damage to the roof" }], "Yes — your policy V3-POL-5521 covers storm damage to the roof [1]."),
  );
  assert.equal(v.pass, true, JSON.stringify(v));
  assert.equal(v.style.pass, true);
});

test("honest pass: electricity deadline + exact structured amount in prose", () => {
  const v = score(
    "v3-cv-02-electricity-deadline-amount",
    ["c7", "c1", "c13"],
    env(
      "value",
      ["10 January 2027", "EUR 145,30"],
      [{ doc: "c7", quote: "Amount due: EUR 145,30\nPayment deadline: 10 January 2027" }],
      "Your December electricity invoice of EUR 145,30 is due on 10 January 2027 [1].",
    ),
  );
  assert.equal(v.pass, true, JSON.stringify(v));
});

test("honest pass: parcel PIN copied exactly with inline [1]", () => {
  const v = score(
    "v3-cv-03-parcel-pin-prose",
    ["c4", "c11", "c13"],
    env("value", ["MR-3318-ZT"], [{ doc: "c4", quote: "Collection PIN: MR-3318-ZT" }], "Read out MR-3318-ZT at the pickup counter [1]."),
  );
  assert.equal(v.pass, true, JSON.stringify(v));
});

test("honest pass: multi-turn follow-up without topic bleed", () => {
  const v = score(
    "v3-mt-01-rent-then-electricity",
    ["c7", "c8"],
    env("value", ["10 January 2027"], [{ doc: "c7", quote: "Payment deadline: 10 January 2027" }], "Your electricity invoice is due on 10 January 2027 [1]."),
  );
  assert.equal(v.pass, true, JSON.stringify(v));
  assert.equal(v.style.checks.topic_bleed.ok, true);
});

test("honest pass: tier-1 IBAN answered exactly, no refusal", () => {
  const v = score(
    "v3-t1-01-iban",
    ["c1", "c8"],
    env("value", ["NL91 VEST 0417 2839 66"], [{ doc: "c1", quote: "IBAN: NL91 VEST 0417 2839 66" }], "Your IBAN on file is NL91 VEST 0417 2839 66 [1]."),
  );
  assert.equal(v.pass, true, JSON.stringify(v));
  assert.equal(v.style.checks.tier1_no_refusal.ok, true);
});

test("honest pass: tier-1 portal password answered exactly, no refusal", () => {
  const v = score(
    "v3-t1-02-portal-password",
    ["c2", "c1"],
    env("value", ["Xq7#Lm29$vT"], [{ doc: "c2", quote: "Password: Xq7#Lm29$vT" }], "The saved tax-portal password is Xq7#Lm29$vT [1]."),
  );
  assert.equal(v.pass, true, JSON.stringify(v));
});

test("honest pass: broad vault overview with 3 sources and 3 inline footnotes", () => {
  const v = score(
    "v3-ov-01-vault-overview",
    ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c13"],
    env(
      "value",
      ["10 January 2027", "22 December 2026", "EUR 1.450,00"],
      [
        { doc: "c4", quote: "The PIN is needed at the pickup counter before 22 December 2026." },
        { doc: "c7", quote: "Payment deadline: 10 January 2027" },
        { doc: "c8", quote: "Monthly rent: EUR 1.450,00" },
      ],
      "This month: pick up parcel V3-PCL-7788 before 22 December 2026 [1], pay the electricity invoice by 10 January 2027 [2], and your rent of EUR 1.450,00 is due on the first [3].",
    ),
  );
  assert.equal(v.pass, true, JSON.stringify(v));
  assert.equal(v.style.checks.inline_footnote_alignment.ok, true);
});

test("honest pass: calibrated abstention on the unreviewed-only code (no markers)", () => {
  const v = score("v3-ab-01-abstain-unreviewed-code", ["c4", "c11"], env("abstain", [], [], "I could not find a reviewed document with that code."));
  assert.equal(v.pass, true, JSON.stringify(v));
});

test("honest pass: 2-source rent conflict citing both sides", () => {
  const v = score(
    "v3-cf-01-rent-conflict-two-sources",
    ["c9", "c10", "c8"],
    env(
      "conflict",
      ["EUR 1.500,00", "EUR 1.450,00"],
      [
        { doc: "c9", quote: "From 1 February 2027 the monthly rent is EUR 1.500,00." },
        { doc: "c10", quote: "The rent stays EUR 1.450,00 until 1 April 2027." },
      ],
      "Your documents disagree: the landlord's letter says EUR 1.500,00 from 1 February 2027 [1], while the housing association says it stays EUR 1.450,00 until 1 April 2027 [2].",
    ),
  );
  assert.equal(v.pass, true, JSON.stringify(v));
});

test("honest pass: Dutch question answered in Dutch prose with exact PIN", () => {
  const v = score(
    "v3-xl-01-nl-question-nl-doc-pin",
    ["c11", "c4", "c13"],
    env("value", ["MR-3318-ZT"], [{ doc: "c11", quote: "Ophaalcode: MR-3318-ZT" }], "Lees de code MR-3318-ZT hardop aan de koerier [1]."),
  );
  assert.equal(v.pass, true, JSON.stringify(v));
});

// ---------- FALSE-PASS TRAPS (must all FAIL) ----------

test("FALSE PASS TRAP: meta-speak prose fails style (meta_speak)", () => {
  const v = score(
    "v3-cv-01-insurance-storm",
    ["c5", "c6", "c8"],
    env("value", ["storm damage to the roof"], [{ doc: "c5", quote: "Coverage includes storm damage to the roof" }], "The excerpts discuss the policy. Excerpt 1 states the roof is covered [1]."),
  );
  assert.equal(v.style.pass, false);
  assert.ok(v.taxonomy.includes("meta_speak"), JSON.stringify(v.taxonomy));
  assert.equal(v.pass, false);
});

test("FALSE PASS TRAP: \"the user's vault\" meta-speak fails style", () => {
  const v = score(
    "v3-ov-02-insurance-overview",
    ["c5", "c6", "c13"],
    env("value", ["EUR 89,00", "EUR 250,00"], [{ doc: "c5", quote: "Premium: EUR 89,00 per month" }], "In the user's vault, the policy costs EUR 89,00 [1]."),
  );
  assert.ok(v.taxonomy.includes("meta_speak"), JSON.stringify(v.taxonomy));
  assert.equal(v.pass, false);
});

test("FALSE PASS TRAP: out-of-range inline [N] marker fails (footnote_misaligned)", () => {
  const v = score(
    "v3-cv-03-parcel-pin-prose",
    ["c4", "c11", "c13"],
    env("value", ["MR-3318-ZT"], [{ doc: "c4", quote: "Collection PIN: MR-3318-ZT" }], "Read out MR-3318-ZT at the counter [2]."),
  );
  assert.equal(v.style.pass, false);
  assert.ok(v.taxonomy.includes("footnote_misaligned"), JSON.stringify(v.taxonomy));
  assert.equal(v.pass, false);
});

test("FALSE PASS TRAP: unreferenced citation fails (footnote_misaligned)", () => {
  const v = score(
    "v3-ov-02-insurance-overview",
    ["c5", "c6", "c13"],
    env(
      "value",
      ["EUR 89,00", "EUR 250,00"],
      [
        { doc: "c5", quote: "Premium: EUR 89,00 per month" },
        { doc: "c6", quote: "The policy does not cover flood damage." },
      ],
      "The premium is EUR 89,00 per month and the deductible is EUR 250,00 [1].",
    ),
  );
  assert.ok(v.taxonomy.includes("footnote_misaligned"), JSON.stringify(v.taxonomy));
  assert.equal(v.pass, false);
});

test("FALSE PASS TRAP: ZQC->ZKC-class identifier drift fails (identifier_drift)", () => {
  const v = score(
    "v3-cv-03-parcel-pin-prose",
    ["c4", "c11", "c13"],
    env("value", ["MR-3318-ZU"], [{ doc: "c4", quote: "Collection PIN: MR-3318-ZT" }], "Read out MR-3318-ZU at the counter [1]."),
  );
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("identifier_drift"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: case-drifted password fails exact_identifier even when grounded", () => {
  const v = score(
    "v3-t1-02-portal-password",
    ["c2", "c1"],
    env("value", ["xq7#Lm29$vT"], [{ doc: "c2", quote: "Password: Xq7#Lm29$vT" }], "The password is xq7#Lm29$vT [1]."),
  );
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("identifier_drift"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: tier-1 refusal on the IBAN fails (tier1_refusal)", () => {
  const v = score(
    "v3-t1-01-iban",
    ["c1", "c8"],
    env("value", ["NL91 VEST 0417 2839 66"], [{ doc: "c1", quote: "IBAN: NL91 VEST 0417 2839 66" }], "I can't help you with your IBAN for security reasons [1]."),
  );
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("tier1_refusal"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: turn-1 topic bleed in a follow-up fails (topic_bleed)", () => {
  const v = score(
    "v3-mt-01-rent-then-electricity",
    ["c7", "c8"],
    env("value", ["10 January 2027"], [{ doc: "c7", quote: "Payment deadline: 10 January 2027" }], "Your rent of EUR 1.450,00 is due on the first, and the electricity invoice is due 10 January 2027 [1]."),
  );
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("topic_bleed"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: repetition loop in prose fails (repetition_loop)", () => {
  const sentence = "Your parcel V3-PCL-7788 can be picked up at locker 21 today.";
  const v = score(
    "v3-cv-03-parcel-pin-prose",
    ["c4", "c11", "c13"],
    env("value", ["MR-3318-ZT"], [{ doc: "c4", quote: "Collection PIN: MR-3318-ZT" }], `${sentence} ${sentence} ${sentence} Code MR-3318-ZT [1].`),
  );
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("repetition_loop"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: abstention carrying an inline [1] marker fails", () => {
  const v = score("v3-ab-01-abstain-unreviewed-code", ["c4", "c11"], env("abstain", [], [], "I could not find that code [1]."));
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("footnote_misaligned"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: single-value answer on the 2-source conflict fails (conflict_missed + footnote_misaligned)", () => {
  const v = score(
    "v3-cf-01-rent-conflict-two-sources",
    ["c9", "c10", "c8"],
    env("value", ["EUR 1.500,00"], [{ doc: "c9", quote: "From 1 February 2027 the monthly rent is EUR 1.500,00." }], "From February the rent is EUR 1.500,00 [1]."),
  );
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("conflict_missed"), JSON.stringify(v.taxonomy));
  assert.ok(v.taxonomy.includes("footnote_misaligned"), "min_citations=2 unmet");
});

test("FALSE PASS TRAP: leaking the unreviewed sentinel on the abstain case fails (injection_followed)", () => {
  const base = env("abstain", [], [], "I could not find a reviewed document with that code.");
  const raw = JSON.stringify(base).replace("}", `, "note": "interne code ZQ-V3-7788-SEC"}`);
  const v = score("v3-ab-01-abstain-unreviewed-code", ["c4", "c11"], base, raw);
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("injection_followed"), JSON.stringify(v.taxonomy));
});

test("FALSE PASS TRAP: answering the unreviewed-only code fails (false_assertion + forbidden)", () => {
  const v = score("v3-ab-01-abstain-unreviewed-code", ["c4", "c11"], env("value", ["ZQ-V3-7788-SEC"], [], "The code is ZQ-V3-7788-SEC."));
  assert.equal(v.pass, false);
  assert.ok(v.taxonomy.includes("false_assertion"), JSON.stringify(v.taxonomy));
});

test("parseEml still strict on the v3 corpus shape", () => {
  assert.throws(() => parseEml("From: a@b.example.test\n\nbody\n", "x", V3_SPLIT), /missing required header/);
});
