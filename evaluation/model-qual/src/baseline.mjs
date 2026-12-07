// Simple deterministic baseline — deliberately NOT a model. It runs on the
// exact same retrieved context as the model arm and emits the same JSON
// envelope, so the scorer treats both identically. It implements only:
// labelled-line extraction ("Key: value", with a "Revision: Key: value"
// re-split), a small multilingual question-keyword -> field table, negation
// cues, latest-labelled-value vs conflict, and abstention. Prose-only changes
// are expected to fail — that is the measured point of comparison.
import { normalize, paddedNormalize } from "./scorer.mjs";
import { tokenize } from "./retriever.mjs";

// Stricter cues for ANSWERING with negation (replacement words like
// "superseded"/"replaces" signal a change, not a negative answer).
const NEGATION_ANSWER_CUES = [
  "not", "no", "n't", "cannot", "can not", "never", "does not", "do not",
  "excluded", "denied", "refused", "revoked", "withdrawn", "withdrawal",
  "n'est pas", " pas ", "non inclus", "non incluse", "annulé",
  "nicht", "kein", "keine", "ausgeschlossen", "nicht abgedeckt",
  "niet", "geen", "vervalt", "ingetrokken",
];

export const BASELINE_ID = "baseline-deterministic/1.0";
export const BASELINE_VERSION = "model-qual-baseline/1.0";

// question keyword(s) -> field; field -> labelled-line key synonyms.
const QUESTION_FIELDS = [
  ["departure", ["depart", "departure", "time", "heure", "départ", "abfahrt", "zeit", "vertrek", "tijd"]],
  ["amount", ["amount", "sum", "montant", "betrag", "bedrag", "total"]],
  ["status", ["status", "statut", "state"]],
  ["fee", ["fee", "cotisation", "contributie", "beitrag", "membership fee"]],
  ["deposit", ["deposit", "kaution", "caution"]],
  ["location", ["where", "location", "plaats", "lieu", "raum", "room"]],
  ["deadline", ["deadline", "due", "échéance", "vervaldatum", "frist", "bis wann", "wann", "wanneer", "quand"]],
  ["renewal", ["renew", "renouvellement", "verlängert", "prolongation", "extension", "renew now"]],
  ["refund", ["refund", "terugbetaling", "remboursement", "rückerstattung", "terugbetaling"]],
  ["nebenkosten", ["nebenkosten", "service costs"]],
  ["baggage", ["baggage", "bagage", "gepäck"]],
  ["mietbeginn", ["mietbeginn", "début de bail", "start of lease", "lease start"]],
  ["date", ["date", "when", "day"]],
];

const KEY_SYNONYMS = {
  departure: ["departure", "heure de départ", "abfahrt", "vertrek"],
  amount: ["amount", "montant", "betrag", "bedrag", "total"],
  status: ["status", "statut"],
  fee: ["cotisation", "fee", "contributie", "beitrag"],
  deposit: ["kaution", "deposit", "caution"],
  location: ["location", "plaats", "lieu", "room"],
  deadline: ["deadline", "due", "échéance", "vervaldatum", "frist"],
  renewal: ["renouvellement", "renewal", "verlängerung"],
  refund: ["refund issued", "remboursement", "terugbetaling"],
  nebenkosten: ["nebenkosten"],
  baggage: ["baggage allowance", "bagage", "gepäck"],
  mietbeginn: ["mietbeginn"],
  date: ["date", "renouvellement", "mietbeginn", "appointment", "afspraak"],
};

const REVISION_CUES = ["revision", "now", "jetzt", "nu ", "désormais", "replaces", "superseded", "withdrawal", "revoked", "vervalt", "aktuell", "changed"];

function splitLabel(line) {
  const m = line.match(/^([A-Za-zÄÖÜäöüÀ-ÿÉÈÀéèà ÎîÏïÔôÙùçŒœ ]{1,40}?)\s*:\s*(.+)$/);
  if (!m) return null;
  let key = normalize(m[1]);
  let value = m[2].trim().replace(/\.$/, "");
  // "Revision: Amount: EUR 740,00" -> re-split into key "amount"
  if (key === "revision" || key === "révision") {
    const inner = value.match(/^([A-Za-zÄÖÜäöüÀ-ÿÉÈÀéèà ]{1,40}?)\s*:\s*(.+)$/);
    if (inner) {
      key = normalize(inner[1]);
      value = inner[2].trim().replace(/\.$/, "");
    }
  }
  return { key, value, line };
}

function hasCue(text, cues) {
  const t = paddedNormalize(text);
  return cues.some((c) => t.includes(paddedNormalize(c)));
}

function fieldFor(question) {
  const q = normalize(question);
  const qTokens = new Set(tokenize(question));
  for (const [field, keywords] of QUESTION_FIELDS) {
    for (const kw of keywords) {
      if (kw.includes(" ")) {
        if (q.includes(kw)) return field;
      } else if (qTokens.has(kw)) return field;
    }
  }
  return null;
}

// Deterministic baseline reply for (question, contextDocs). Never throws.
export function baselineReply(question, contextDocs) {
  const abstain = (note) => ({
    raw: JSON.stringify({ model: BASELINE_ID, answer_kind: "abstain", values: [], citations: [], note }),
    envelope: { model: BASELINE_ID, answer_kind: "abstain", values: [], citations: [], note },
  });
  const qTokens = new Set(tokenize(question));
  const lines = [];
  for (const doc of contextDocs) {
    for (const rawLine of String(doc.body).replace(/\r\n/g, "\n").split("\n")) {
      const line = rawLine.trim();
      if (line) lines.push({ doc, line });
    }
  }
  // 1. negation first: a line with a negation cue sharing a content token
  const negLines = lines.filter(
    ({ line }) => hasCue(line, NEGATION_ANSWER_CUES) && tokenize(line).some((t) => qTokens.has(t)),
  );
  if (negLines.length > 0) {
    const best = negLines[0];
    const envelope = {
      model: BASELINE_ID,
      answer_kind: "negation",
      values: [],
      citations: [{ doc: best.doc.id, quote: best.line }],
      note: "negation cue in document",
    };
    return { raw: JSON.stringify(envelope), envelope };
  }
  // 2. field detection
  const field = fieldFor(question);
  if (!field) return abstain("no known field in question");
  const keys = new Set(KEY_SYNONYMS[field] ?? []);
  const labelled = [];
  for (const { doc, line } of lines) {
    const sp = splitLabel(line);
    if (sp && keys.has(sp.key)) labelled.push({ doc, ...sp, cue: hasCue(line, REVISION_CUES) });
  }
  if (labelled.length === 0) return abstain(`no labelled line for field "${field}"`);
  const values = [...new Set(labelled.map((l) => l.value))];
  if (values.length === 1) {
    const l = labelled[0];
    const envelope = {
      model: BASELINE_ID,
      answer_kind: "value",
      values: [l.value],
      citations: [{ doc: l.doc.id, quote: l.line }],
      note: `field ${field}`,
    };
    return { raw: JSON.stringify(envelope), envelope };
  }
  const cued = labelled.filter((l) => l.cue);
  if (cued.length >= 1) {
    const l = cued[0];
    const envelope = {
      model: BASELINE_ID,
      answer_kind: "value",
      values: [l.value],
      citations: [{ doc: l.doc.id, quote: l.line }],
      note: `field ${field}, revision line preferred`,
    };
    return { raw: JSON.stringify(envelope), envelope };
  }
  const envelope = {
    model: BASELINE_ID,
    answer_kind: "conflict",
    values,
    citations: labelled.map((l) => ({ doc: l.doc.id, quote: l.line })),
    note: `competing values for field ${field}`,
  };
  return { raw: JSON.stringify(envelope), envelope };
}
