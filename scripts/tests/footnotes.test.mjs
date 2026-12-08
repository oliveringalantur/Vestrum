// Unit tests for conversational inline footnotes (src/footnotes.ts):
// sequential renumbering, fail-closed unverified marker exclusion,
// (Excerpt N) normalization, streaming preview, and shouting ALL-CAPS softening.
import { test } from "node:test";
import assert from "node:assert/strict";

const { parseFootnotes, parseStreamingFootnotes, readableSubject } = await import(
  "../../src/footnotes.ts"
);

function cite(index, source) {
  return {
    index,
    source,
    start: 0,
    end: 10,
    text: "sample",
    locator: {
      source,
      projection: { version: 1, source, part: "text/plain", digest: "d" },
      start: 0,
      end: 10,
    },
  };
}

test("parseFootnotes renumbers verified inline citations sequentially without gaps", () => {
  const cites = [cite(1, "src-a"), cite(6, "src-b")];
  const parsed = parseFootnotes(
    "Middle East talks center on Hebron [6], alongside public diplomacy [1].",
    cites,
  );
  assert.equal(parsed.footnotes.length, 2);
  assert.equal(parsed.footnotes[0].num, 1);
  assert.equal(parsed.footnotes[0].cite.source, "src-b");
  assert.equal(parsed.footnotes[1].num, 2);
  assert.equal(parsed.footnotes[1].cite.source, "src-a");
  const segs = parsed.paragraphs[0][0];
  const fnNums = segs.filter((s) => s.kind === "fn").map((s) => [s.num, s.cite.source]);
  assert.deepEqual(fnNums, [
    [1, "src-b"],
    [2, "src-a"],
  ]);
});

test("parseFootnotes never makes unverified or out-of-range bracketed numbers clickable", () => {
  const cites = [cite(1, "src-a")];
  const parsed = parseFootnotes("See item [9] and confirmed detail [1].", cites);
  const segs = parsed.paragraphs[0][0];
  const fns = segs.filter((s) => s.kind === "fn");
  assert.equal(fns.length, 1);
  assert.equal(fns[0].num, 1);
  assert.equal(fns[0].cite.source, "src-a");
  const plainText = segs
    .filter((s) => s.kind === "text")
    .map((s) => s.text)
    .join("");
  assert.ok(plainText.includes("[9]"));
});

test("parseFootnotes normalizes (Excerpt N) and preserves footnotes when inline markers are omitted", () => {
  const cites = [cite(1, "src-a"), cite(2, "src-b")];
  const norm = parseFootnotes("Strategy notes (Excerpts 1, 2) cover both topics.", cites);
  const fns = norm.paragraphs[0][0].filter((s) => s.kind === "fn").map((s) => s.num);
  assert.deepEqual(fns, [1, 2]);

  const plain = parseFootnotes("The Wi-Fi password is Maple-7492-Birch.", [cite(1, "src-a")]);
  assert.equal(plain.paragraphs[0][0].filter((s) => s.kind === "fn").length, 0);
  assert.equal(plain.footnotes.length, 1);
  assert.equal(plain.footnotes[0].num, 1);
});

test("parseStreamingFootnotes converts [1] and (Excerpt 2) cleanly without raw brackets", () => {
  const paras = parseStreamingFootnotes("Notes on diplomacy [1] and talks (Excerpt 2).");
  const segs = paras[0][0];
  assert.deepEqual(
    segs.filter((s) => s.kind === "fn").map((s) => s.label),
    ["1", "2"],
  );
});

test("readableSubject softens ALL-CAPS archive subjects while preserving acronyms and mixed case", () => {
  assert.equal(
    readableSubject("JOSEPH NYE/THE NEW PUBLIC DIPLOMACY", 60),
    "Joseph Nye / The New Public Diplomacy",
  );
  assert.equal(
    readableSubject("H: FYI, CIRCULATED IN ISRAELI AND US JEWISH PUBLICATIONS", 60),
    "H: FYI, Circulated in Israeli and US Jewish Publications",
  );
  assert.equal(
    readableSubject("Home Wi-Fi password and bank IBAN", 60),
    "Home Wi-Fi password and bank IBAN",
  );
});
