# Correspondence delivery — ported audit harness, trap cases and measurements

Branch `workforce/correspondence-delivery`. This directory ports the
`workforce/correspondence` prototype audit (commit `2911a08`) onto current
main and fixes the four root causes listed in the independent follow-up packet
(`orchestration/reviews/followup-correspondence-2026-12-06.md`, section 3):

- **C9** — the yes/no/imperative polarity rule no longer fires on ubiquitous
  copulas (`is/are/was/has/…` dropped from `POLARITY_WORDS`); a yes/no or
  imperative request counts as answered only with a sentence-initial (or
  clause-initial after a short preamble, e.g. "Regarding the rent: yes, …")
  `ANSWER_TOKENS` token or an explicit response cue.
- **C10** — clock times (`HH:MM`) are detected on raw sentence bytes
  (`has_clock_time`, because `words()` splits on `:`), and weekday/month/
  temporal words match their plural forms (`known_or_plural`).
- **C8** — hard-wrapped lines are joined (bounded: ≤ 6 lines / ≤ `WINDOW_CAP`
  bytes, blank lines break the join) into logical lines before sentence
  segmentation, so a question split across lines is one request spanning both
  lines.
- **C2** — multiple competing explicit answers (same value category, e.g.
  two different times for a when-question, or yes vs no) surface as their own
  status `uncertain` / "competing answers", never as a plain `answered`.

Statuses are exactly `answered` (with reply evidence locators), `unresolved`
(open — no reply among reviewed messages) and `uncertain` (ambiguous
entailment, quoted repetition only, or competing answers). "Which still need a
reply" = `unresolved` + `uncertain`. Every evidence span keeps the raw
`start`/`end` for body grounding **and** carries a versioned `Locator`
(`ProjectionId::of` + `Locator::bounded`, built at parse time exactly like
claim spans) that resolves only through `Desk::resolve` against the current
reviewed source and fails closed on excluded/removed/stale sources.

## Layout

| Path | Role |
|---|---|
| `corpus/fixtures/*.eml` | Byte-identical copy of the prototype's 15-message synthetic corpus (from `2911a08`). |
| `corpus/gold.json` | Hand-authored expectations in the new status vocabulary (13 requests + 3 adaptive cases). |
| `cases/<id>/*.eml`, `cases/cases.json` | Authored trap set: topical-reply trap, explicit reply, quoted repetition, unreviewed reply, hard-wrapped question, clock-time-only answer, competing answers, cross-thread answer. |
| `e2e/*.eml` | Synthetic mail imported by `tests/e2e/requests.spec.ts` through the Vault UI. |
| `run.sh` | Regenerates `measurements.json` (delivery engine) and records the prototype-2911a08 numbers when the scratch probe output exists. |
| `measurements.json` | Captured measurement report (corpus + trap cases, delivery vs prototype 2911a08). |

The harness itself lives in `core/tests/audit_delivery.rs` (prints
`CORPUS_REPORT` / `CASES_REPORT` JSON with `-- --nocapture`) and in the
`#[cfg(test)]` module of `core/src/audit.rs`.

## Commands

```sh
cargo test -p vestrum-core --test audit_delivery -- --nocapture   # harness + measurements
sh experiments/correspondence-delivery/run.sh                     # regenerate measurements.json
```

Prototype-2911a08 comparison (scratch only, nothing committed from it):

```sh
git archive 2911a08 | tar -x -C /tmp/proto2911       # scratch checkout
# add a probe example that loads $CASES_DIR and calls desk.audit_report(...),
# then:
cd /tmp/proto2911 && CASES_DIR=$PWD/../<this-worktree>/experiments/correspondence-delivery/cases \
  cargo run -q --release -p vestrum-core --example delivery_traps
```

## Measurements (this machine; see `measurements.json` for the full report)

Ported corpus (15 messages, 14 reviewed, 3 threads, 13 authored requests):

| Metric | delivery (this branch) | prototype 2911a08 (own corpus run) |
|---|---|---|
| Gold agreement | 13/13 | 13/13 (on its own gold) |
| Evidence spans grounded **and** locator-resolvable | 22/22 | 22/22 grounded (no locators existed) |
| False "answered" | 0 | 0 on its own gold, 1 on the reviewer's blinded C9 |
| Adaptive cases | 3/3 | 3/3 |
| Statuses | 8 answered / 3 uncertain / 2 unresolved | 8 answered / 5 unresolved (no uncertain class) |

Trap set (8 authored cases, identical files for both engines):

| Case | expected | delivery | prototype 2911a08 |
|---|---|---|---|
| topical-reply-trap (C9) | uncertain | uncertain (ambiguous), 0 answers | **answered — false resolution** |
| explicit-reply | answered + exact span | answered, 1 answer "not refundable" | answered |
| quoted-repetition | uncertain (quoted) | uncertain, 0 answers | unresolved (quoted) |
| unreviewed-reply | unresolved, no leak | unresolved, `8847` absent from JSON | unresolved |
| hard-wrapped-question (C8) | detected + answered | detected (span covers both lines), answered | **0 items — undetected** |
| clock-time-answer (C10) | answered, "07:45" | answered, 1 answer with 07:45 | **unresolved — missed** |
| competing-answers (C2) | uncertain (competing), 2 answers | uncertain, 2 reply evidences | answered with 2 answers, no conflict flag |
| cross-thread-answer | unresolved, no leak | unresolved, `alpine-42` absent | unresolved |

Totals on the trap set:

| Metric | delivery | prototype 2911a08 |
|---|---|---|
| Coverage (detected / authored) | 8/8 | 7/8 |
| False-resolution rate (target 0) | **0/8** | 2/8 (C9 trap, C2 conflict) |
| Missed answers | 0 | 1 (C10 clock time) |
| Abstention (uncertain) rate | 3/8 | 0/8 (no uncertain class; C2 counted as answered) |

Baselines on the ported corpus (unchanged from the prototype report):
latest-message detects 2/13 requests; lexical BM25 8/13 agreement with 4
false "answered" (5 evidenced only by quoted repetition), 1 missed.

## Limits

- Generic shallow patterns, deliberately: quoted detection is per-line,
  yes/no scans the first four tokens, wh-typed values cover when/amount/
  number only, clause-initial answer tokens need a ≤ 60-byte preamble before
  the colon. English-centric cue lists.
- Threading needs Message-ID/In-Reply-To or a `Re:` subject; orphan mail forms
  its own thread. A sentence-initial yes/no still answers any same-thread
  request (prototype semantics, kept); competing values within one category
  are what raise the conflict status.
- Only the first plain-text part is read (existing production policy);
  HTML-only mail yields no audit items. Only reviewed sources participate;
  unreviewed/excluded/removed sources never appear as evidence and their
  locators fail closed in `Desk::resolve`.
- Corpus and trap cases are hand-authored synthetic mail (`*.example.test`).
