# MIME projection probe — results, decision, followups

Scope: `experiments/mime-projection/` only, plus the new entrypoint
`core/examples/probe_projection.rs`. No production edits, no test/baseline
edits, no commits. All fixtures are original synthetic MIME bytes (CRLF,
fictional `example.invalid` senders) generated deterministically by
`make_fixtures.py` into `fixtures/`. Everything below was measured on the
actual locked `mail-parser 0.11.9` (workspace `Cargo.lock`, run with
`--locked --offline`, so no dependency or lockfile change) and against the
production `vestrum_core::Source::parse` path.

## Reproduce

```sh
python3 experiments/mime-projection/make_fixtures.py   # regenerate fixtures
sh experiments/mime-projection/run.sh                   # full trace on stdout
```

The committed [summary](outputs/summary.txt) is from an independent replay. Two initial processes produced identical probe sections, and each fixture was parsed three times in-process.

## Fixtures

| File | Shape |
|---|---|
| 01-html-only-qp.eml | single text/html, quoted-printable UTF-8, visible claims + style/script/title/comment/hidden-preheader/entities |
| 02-alternative-text-html.eml | multipart/alternative: text/plain claims + text/html with preheader/script/marketing |
| 03-alternative-html-only.eml | multipart/alternative with only text/html |
| 04-alternative-duplicate-text.eml | multipart/alternative with two text/plain parts (2nd conflicts) |
| 05-mixed-with-attachment.eml | multipart/mixed: text/plain body + text/plain attachment with forged claim |
| 06-base64-text.eml | text/plain base64 UTF-8 (decoded span vs raw bytes) |
| 07-related-inline-image.eml | multipart/related: text/html + inline image/png (alt text) |

## Measured findings

1. **Visible text survival.** Production `Source::parse` uses
   `text_part(0)` + `PartType::Text` only, so for HTML-only mail
   (01, 03, 07) the body is **empty** (`source_parse len=0 claims=0`;
   sha256 of empty string) and all visible markers are lost.
   `mail.body_text(0)` — which runs `html_to_text` on `PartType::Html` —
   recovers every visible marker in 01/03/07, including entity decoding
   (`&amp;`→`&`, `&#8212;`→`—`, `&euro;`→`€`, `&nbsp;`→U+00A0) and
   `<br>`/`</p>`→newline. Example, 01 `body_text(0)`:
   `"PREHEADER_MARKER_90e2 hidden preview text Your booking reference is HT-4421.\nYour revised departure is 08:45 CET & on time.\nPlease board at platform 9 — pier side.\nAmount: 129,00\u{a0}€"`

2. **Contamination.** `html_to_text` strips `<script>`, `<style>`,
   `<head>`/`<title>` and HTML comments (markers absent in all
   projections). Attachments (05: text/plain attachment) and inline image
   bytes/alt text (07: `alt="Logo"`) never enter any body projection.
   In multipart/alternative with both parts (02), `body_text(0)` is the
   plain-text part only — the html preheader/marketing appear solely in
   `html_text0`. Duplicate alternative text (04) lands in
   `text_body=[1,2]`; `body_text(0)` is clean, the conflicting second
   part is only in `body_text(1)`. **One real leak:** hidden preheader
   divs using inline `style="display:none"` are NOT stripped —
   `PREHEADER_MARKER_90e2` is present in `body_text(0)` of 01 (the
   extractor only tracks `<style>` elements, not inline style
   attributes).

3. **Rerun stability.** All 7 fixtures parsed 3x in-process and the whole
   probe run twice as separate processes: sha256 of `body_text(0)` and of
   the `Source::parse` body identical everywhere; `run1.txt`/`run2.txt`
   diff is empty. UTF-8 span → interpreted text is deterministic on the
   locked parser.

4. **Quote provenance.** For every fixture, the quote marker's span in
   the projection does **not** match the original MIME bytes at the same
   offsets (`raw[off..end] == marker -> false` in all 7; e.g. 06 marker at
   offset 26..34, raw window `"ample.in"`). The source id is
   `sha256(raw)` but `start`/`end` index the *derived projection*
   (sha256 differs from raw hash). Only when the selected part is
   identity-encoded does `raw[part.offset_body..]` start with the
   projection (true for 02/04/05, false for QP html 01, base64 06, html
   03/07). So a quote identifies the original bytes only via the source
   hash; the span identifies a derived rendering, and a parser/extractor
   change can move spans under the same hash.

## Decision

`mail-parser`'s `body_text(0)` (decoded text part, or `html_to_text` of
the HTML part when no text part exists) is a **usable evidence
projection for HTML-only and multipart/alternative correspondence**, with
two measured caveats: hidden-preheader/inline-styled text contaminates
the HTML projection, and quotes index a derived rendering, not raw MIME
bytes. It is **not** a blanket endorsement of arbitrary HTML: script,
style, comments, title, attachments and duplicate alternatives are
correctly excluded, but inline-hidden content is not, and anything
depending on exact span coordinates must pin a typed projection ID
(source hash + MIME part id + extractor version + projection digest),
which is exactly the "first plain-text part is the only anchoring
projection" debt row in docs/HANDOFF.md. The production
`text_part(0)`+`PartType::Text` selection is **not** reliable for
HTML-only mail today (empty body, zero claims — measured on 01/03/07).

## Followups

- If HTML projection is adopted, add a preheader/inline-`display:none`
  filter (or at minimum a contamination marker) on top of
  `html_to_text`; re-run this probe as the gate.
- Store a typed projection ID (source version, MIME part identity,
  extractor version, content digest) and validate spans against it
  before persisting derived objects; replay parser-upgrade cases.
- Extend fixtures with: html alternative where the *html* part is the
  only human-meaningful one, non-UTF-8 charsets, nested message/rfc822,
  and a preheader in the text/plain alternative — then re-measure.
- Keep this experiment out of the eval gold; it is descriptive, not a
  quality gate.
