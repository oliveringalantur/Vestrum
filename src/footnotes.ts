// Pure inline-footnote parsing & editorial subject formatting for Vestrum's
// conversational provenance UI — no DOM, unit-testable from Node
// (scripts/tests/footnotes.test.mjs).
import type { SplashCitation } from "./types";

export type InlineSegment =
  | { kind: "text"; text: string }
  | { kind: "fn"; num: number; cite: SplashCitation };

export type StreamingSegment =
  | { kind: "text"; text: string }
  | { kind: "fn"; label: string };

export type OrderedFootnote = {
  /** Sequential 1-based display footnote number (1, 2, 3…). */
  num: number;
  /** The verified Rust citation bound to this footnote. */
  cite: SplashCitation;
};

export type ParsedAnswer = {
  /** Paragraph -> lines -> inline segments (text + clickable verified footnotes). */
  paragraphs: InlineSegment[][][];
  /** Verified citations in sequential footnote display order (1..N). */
  footnotes: OrderedFootnote[];
};

// Matches inline citation forms models produce:
//   [1], [1, 2], [1, 2, 3], (Excerpt 1), (Excerpts 1, 2), (Excerpt 1 and 2)
const INLINE_CITE_RE =
  /(?:\s*\[\s*(\d+(?:\s*,\s*\d+)*)\s*\]|\s*\(\s*Excerpts?\s+(\d+(?:\s*(?:,|and|&)\s*\d+)*)\s*\))/gi;

function extractNums(group: string): number[] {
  return group
    .split(/(?:,|and|&)/i)
    .map((x) => Number.parseInt(x.trim(), 10))
    .filter((n) => Number.isFinite(n) && n >= 1);
}

/** Parse a verified answer string + Rust-verified citations into inline
 * clickable superscript footnotes (sequentially numbered 1..N with no skipped
 * numbers) plus the matching ordered footnote legend.
 *
 * Security invariant: ONLY numbers matching a Rust-verified citation become
 * clickable footnotes. Any unverified/out-of-range bracketed number is left as
 * plain text and never made clickable. */
export function parseFootnotes(text: string, citations: SplashCitation[]): ParsedAnswer {
  // Map prompt excerpt index -> verified citation. When `index` is absent
  // (e.g. deterministic fallback), map by 1-based position in `citations`.
  const byPromptIndex = new Map<number, SplashCitation>();
  citations.forEach((c, i) => {
    const key = typeof c.index === "number" && c.index >= 1 ? c.index : i + 1;
    if (!byPromptIndex.has(key)) byPromptIndex.set(key, c);
  });

  // Assign sequential display numbers 1..N in order of first verified appearance.
  const displayNum = new Map<number, number>();
  const ordered: OrderedFootnote[] = [];
  const assign = (promptIdx: number): OrderedFootnote | null => {
    const cite = byPromptIndex.get(promptIdx);
    if (!cite) return null;
    const existing = displayNum.get(promptIdx);
    if (existing !== undefined) return { num: existing, cite };
    const num = ordered.length + 1;
    displayNum.set(promptIdx, num);
    const entry = { num, cite };
    ordered.push(entry);
    return entry;
  };

  const parseLine = (line: string): InlineSegment[] => {
    const segs: InlineSegment[] = [];
    let last = 0;
    INLINE_CITE_RE.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = INLINE_CITE_RE.exec(line)) !== null) {
      const nums = extractNums(m[1] ?? m[2] ?? "");
      const verified = nums.map((n) => assign(n)).filter((x): x is OrderedFootnote => x !== null);
      if (verified.length === 0) {
        // Unverified / out-of-range number: leave untouched as plain text.
        continue;
      }
      if (m.index > last) {
        segs.push({ kind: "text", text: line.slice(last, m.index) });
      }
      for (const entry of verified) {
        segs.push({ kind: "fn", num: entry.num, cite: entry.cite });
      }
      last = m.index + m[0].length;
    }
    if (last < line.length) {
      segs.push({ kind: "text", text: line.slice(last) });
    }
    return segs;
  };

  const paragraphs = text.split(/\n{2,}/).map((p) => p.split("\n").map(parseLine));

  // Append any Rust-verified citations that were not referenced inline so the
  // footnote legend below the answer is always complete.
  citations.forEach((c, i) => {
    const key = typeof c.index === "number" && c.index >= 1 ? c.index : i + 1;
    assign(key);
  });

  return { paragraphs, footnotes: ordered };
}

/** Parse a live-streaming prose draft so inline `[1]` or `(Excerpt 1)` markers
 * appear immediately as quiet, non-interactive superscripts without raw bracket
 * flash before Rust `commit()` verifies them. */
export function parseStreamingFootnotes(text: string): StreamingSegment[][][] {
  const parseLine = (line: string): StreamingSegment[] => {
    const segs: StreamingSegment[] = [];
    let last = 0;
    INLINE_CITE_RE.lastIndex = 0;
    let m: RegExpExecArray | null;
    while ((m = INLINE_CITE_RE.exec(line)) !== null) {
      const nums = extractNums(m[1] ?? m[2] ?? "");
      if (nums.length === 0) continue;
      if (m.index > last) {
        segs.push({ kind: "text", text: line.slice(last, m.index) });
      }
      for (const n of nums) {
        segs.push({ kind: "fn", label: String(n) });
      }
      last = m.index + m[0].length;
    }
    if (last < line.length) {
      segs.push({ kind: "text", text: line.slice(last) });
    }
    return segs;
  };
  return text.split(/\n{2,}/).map((p) => p.split("\n").map(parseLine));
}

const KEEP_UPPER = new Set([
  "US",
  "UK",
  "EU",
  "UN",
  "FYI",
  "IBAN",
  "NATO",
  "IMF",
  "WHO",
  "BBC",
  "CNN",
  "NYT",
  "WSJ",
  "PDF",
  "EML",
  "FW",
  "RE",
  "H",
]);

const SMALL_WORDS = new Set([
  "a",
  "an",
  "and",
  "as",
  "at",
  "by",
  "for",
  "from",
  "in",
  "of",
  "on",
  "or",
  "the",
  "to",
  "with",
]);

/** Soften shouting ALL-CAPS archive subjects (e.g. "JOSEPH NYE/THE NEW PUBLIC
 * DIPLOMACY") into calm editorial title case for quiet footnotes, while leaving
 * mixed-case subjects untouched and preserving common acronyms. */
export function readableSubject(raw: string, maxLen = 44): string {
  let s = raw.trim().replace(/\s+/g, " ");
  if (!s) return "";
  const letters = s.replace(/[^A-Za-z]/g, "");
  const upperCount = s.replace(/[^A-Z]/g, "").length;
  const isShouting = letters.length >= 4 && upperCount / letters.length >= 0.85;
  if (isShouting) {
    s = s.replace(/\s*\/\s*/g, " / ");
    const tokens = s.split(" ");
    s = tokens
      .map((tok, i) => {
        const bare = tok.replace(/[^A-Za-z]/g, "");
        if (!bare) return tok;
        if (KEEP_UPPER.has(bare)) return tok;
        const prev = i > 0 ? tokens[i - 1] : "";
        const afterBreak = prev === "/" || prev === "-" || prev.endsWith(":");
        const lower = tok.toLowerCase();
        if (i > 0 && !afterBreak && SMALL_WORDS.has(bare.toLowerCase())) return lower;
        return lower.replace(/[a-z]/, (c) => c.toUpperCase());
      })
      .join(" ");
  }
  return s.length > maxLen ? s.slice(0, maxLen - 1).trimEnd() + "…" : s;
}
