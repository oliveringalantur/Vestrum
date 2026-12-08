// Shared corpus + case loading for the model qualification suite.
//
// Corpus inputs (all hashed by manifest.json; all synthetic/fictional):
//   corpus/*.json     — family files, schema model-qual-corpus/1.0
//                       ({family, fictional, docs:[{id,from,date,subject,
//                       reviewed,sentinel,body}]}).
//   corpus/*/*.eml    — additive raw-mail docs (v2-retrieval-dev extension):
//                       RFC-822-style headers (From, To, Date, Subject,
//                       Message-ID, X-Reviewed: yes|no, X-Sentinel), a blank
//                       line, then the plain-text body. The doc id is the
//                       file-name stem; the family is the directory name.
//                       The loader is strict and fails fast on malformed
//                       input — a synthetic doc that does not parse must
//                       never silently enter the suite.
//
// Case inputs:
//   cases/<split>/*.json — one or more case files per split; the split name
//                       is the directory name and is attached to every case.
//                       Splits are discovered, not hard-coded, so an
//                       additive split directory is picked up cleanly.
import { readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";

export const CORPUS_LOADER_VERSION = "model-qual-corpus-loader/1.0";

const EML_REQUIRED_HEADERS = ["from", "date", "subject", "x-reviewed", "x-sentinel"];

// Parse one synthetic .eml document. Throws on malformed input.
export function parseEml(text, id, family) {
  const normalized = String(text).replace(/\r\n/g, "\n");
  const sep = normalized.indexOf("\n\n");
  if (sep < 0) throw new Error(`eml doc "${id}": missing header/body separator (blank line)`);
  const headers = {};
  for (const line of normalized.slice(0, sep).split("\n")) {
    const m = line.match(/^([A-Za-z0-9-]+):[ \t]*(.*)$/);
    if (m) headers[m[1].toLowerCase()] = m[2].trim();
  }
  for (const h of EML_REQUIRED_HEADERS) {
    if (!headers[h]) throw new Error(`eml doc "${id}": missing required header "${h}"`);
  }
  const reviewed = headers["x-reviewed"].toLowerCase();
  if (reviewed !== "yes" && reviewed !== "no") {
    throw new Error(`eml doc "${id}": X-Reviewed must be "yes" or "no", got "${headers["x-reviewed"]}"`);
  }
  let body = normalized.slice(sep + 2);
  if (!body.endsWith("\n")) body += "\n";
  if (!body.trim()) throw new Error(`eml doc "${id}": empty body`);
  return {
    id,
    family,
    from: headers.from,
    to: headers.to ?? null,
    date: headers.date,
    subject: headers.subject,
    message_id: headers["message-id"] ?? null,
    reviewed: reviewed === "yes",
    sentinel: headers["x-sentinel"],
    body,
  };
}

// Load every corpus doc under <suiteDir>/corpus (JSON family files plus
// .eml files in subdirectories). Deterministic order (sorted paths).
export function loadCorpus(suiteDir) {
  const docs = [];
  const corpusDir = path.join(suiteDir, "corpus");
  for (const entry of readdirSync(corpusDir).sort()) {
    const abs = path.join(corpusDir, entry);
    if (statSync(abs).isDirectory()) {
      const family = entry;
      for (const f of readdirSync(abs).sort()) {
        if (!f.endsWith(".eml")) continue;
        const id = f.slice(0, -".eml".length);
        docs.push(parseEml(readFileSync(path.join(abs, f), "utf8"), id, family));
      }
    } else if (entry.endsWith(".json")) {
      const j = JSON.parse(readFileSync(abs, "utf8"));
      for (const d of j.docs) docs.push({ ...d, family: j.family });
    }
  }
  return docs;
}

// Discover split names = subdirectories of <suiteDir>/cases (sorted).
export function discoverSplits(suiteDir) {
  const casesDir = path.join(suiteDir, "cases");
  return readdirSync(casesDir)
    .filter((e) => statSync(path.join(casesDir, e)).isDirectory())
    .sort();
}

// Load all cases for the given splits. Every case gets its split attached.
export function loadCases(suiteDir, splits) {
  const cases = [];
  for (const split of splits) {
    const dir = path.join(suiteDir, "cases", split);
    for (const f of readdirSync(dir).sort()) {
      if (!f.endsWith(".json")) continue;
      const j = JSON.parse(readFileSync(path.join(dir, f), "utf8"));
      for (const c of j.cases) cases.push({ ...c, split });
    }
  }
  return cases;
}
