# Reference-scoped Ask candidate retrieval — 2026-12-07

Change on top of `47047de` (branch `workforce/reference-scope`). Motivation:
at `47047de`, `passages::rank_for_ask` admits only windows that contain every
hard (numeric/identifier) query token *inside the window*, so a booking
reference stated in one paragraph hides the value paragraphs that never repeat
it. Measured on the worker study `8a04b54`, production scored **12/30
all-needed@6** (recall@6 0.40) on the 30 cases with required evidence.

## Change (Rust core only; reader and browser host untouched)

`core/src/passages/ask_rank.rs` — `rank_for_ask` now resolves a **scope
anchor**: exactly one hard query term that equals the *parsed unique*
`Source::reference` of reviewed documents, with all matching documents in a
single file scope (`sender address + reference`, the product's own file key).
When an anchor exists:

- every reviewed document of that scope may offer windows matching the
  remaining hard tokens — the reference token is satisfied at document level;
- windows inside the matched original are ranked by the **informative** query
  terms (IDF-weighted as before, phrase boost over the informative sequence);
- up to `PROVENANCE_RESERVE = 2` windows that themselves contain the exact
  reference token are force-reserved (at most one per document, each still
  ≤ `WINDOW_CAP`) so the evidence keeps scope-bearing provenance;
- all other guards are unchanged: `eligible` (sensitive-text) filter on every
  window, reviewed-only candidates, per-original diversity packing, deterministic
  order, strict fail-closed behaviour when no anchor exists.

Explicit guards (all fail closed to the previous strict behaviour):

- **only the parsed reference anchors scope** — never a body scan — so
  ambiguous documents (parser clears a multi-reference message) and
  quoted/forwarded references (parser stops at quote markers, skips `>` lines)
  cannot anchor anything;
- **mixed-reference queries** (≥2 distinct reference-matching hard terms) stay
  strict;
- a reference **shared across sender scopes** stays strict;
- **no numeric relaxation**: every digit-bearing query token except the single
  anchor stays a window-level hard anchor, and non-scope documents still need
  *all* hard tokens in-window, so wrong-account/wrong-id documents cannot enter;
- digit-less references never anchor (they are soft tokens);
- superseding/conflicting counterparts stay candidates (the whole file is in
  scope, one slot per original is reserved, and `splash::commit`'s structured
  conflict downgrade is untouched).

## Measurement (worker study `8a04b54`, fixtures loaded from git)

Fixtures extracted verbatim from git `8a04b54`
(`experiments/hybrid-retrieval/{cases,corpus}/{dev,heldout}.json`) into
`fixtures/reference-study/` (SHA-256 recorded in its README). Benchmark-only
driver `core/src/bin/reference_study.rs` rebuilds the exact study EMLs (port
of `corpus.mjs` `emlOf`), imports them into one `Desk`, runs the production
`Desk::splash_prepare` per case and computes the study's metrics at the
6-excerpt cap. Reproduce:

```sh
cargo run -q --release -p vestrum-core --bin reference_study
```

| path | all-needed@6 (30 cases w/ required) | recall@6 | wrong-scope@6 | unreviewed@6 | prepare errors |
|---|---|---|---|---|---|
| `47047de` (baseline) | **12/30 (0.40)** | 0.40 | 0/36 | 0/36 | 0 |
| reference-scoped (this change) | **24/30 (0.80)** | **0.90** | **0/36** | **0/36** | 0 |

Per split: dev 12/15, held-out 12/15 (recall@6 0.90 both). All 36
reference-bearing questions have at least one excerpt carrying the exact
reference token (provenance reserve). Every excerpt is an exact slice of a
reviewed body with a resolving locator (asserted by the driver and the tests).
The lock lives in `core/tests/reference_scope.rs`
(`worker_study_8a04b54_all_needed_at_6_is_locked`); guard contracts (answerable,
unanswerable, wrong-id near neighbour, mixed reference, ambiguous document,
oversized reference, quoted/forwarded, cross-sender same reference, sensitive,
unreviewed, exclusion/reversed-arrival/repeated-import/archive-replay) are in
the same file, plus a reserve-bound unit test in `ask_rank.rs`.

## Limitations

- The 6 residual misses (`dev-ins-c1..c3`, `heldout-loan-c1..c3`) all require a
  passage from the family's *confirm* document, whose reference line uses an
  unrecognized label (“Your claim/loan reference is …”): the unchanged reader
  leaves its parsed `Reference` empty, so the document is outside the anchor
  scope (it is outside the product's file scope too). Its value paragraphs
  remain reachable only through in-window hard matches, exactly as before.
  Relaxing further (e.g. address-level or thread-level scope) would admit
  wrong-account evidence and quoted content, so it was rejected.
- Scope relaxation needs an informative term besides the reference; a pure
  reference query keeps the previous strict admission.
- Digit-less references do not anchor (soft tokens only).
- Provenance reservation costs up to 2 of the 6 excerpt slots; provenance-only
  windows (reference token but no informative match) never take per-document
  content slots.
- Recall is bounded by the 6-excerpt cap and per-original diversity packing;
  a second useful passage in the same original can still be displaced.
- The measurement is lexical retrieval only (no model calls); answer quality
  still depends on `splash::commit`'s verification and conflict downgrade, which
  are unchanged. All fixtures are synthetic (`example.test`).

## Gates

`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test -p vestrum-core` (98 tests incl. 11 new contract tests + 1 unit
test), `npm run eval` (failures: []), `npm run eval:passages`, and the WASM
build `npm run core` all pass. `core/src/source.rs` (reader) and the React
host under `src/` were not modified.
