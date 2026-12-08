# mm-retrieval integration on the public lineage (`review/mm-retrieval-public`)

Date: 2026-12-07. Synthetic fixtures only; no private data ingested, stored or
printed. No port 4173, no ADB, no push. The retrieval and multimodal-index
advances proven on the local workforce branches were ported **file-by-file**
onto the clean public lineage (`f6f7750`) — no private history was merged —
as two logical commits:

1. `83f3adb` — reference-scoped Ask retrieval + mixed-case reader prompt +
   one bounded query-only empty-search expansion (source commits `b2d431a`,
   `a64ba7e`, `c202d4a` + `fcf2bf5`), including the client hook
   (`src/desk.worker.ts`, `src/splash.ts`, `src/types.ts`).
2. This commit — mm-index v2 / ING-598 (source commits `0f189c4`, `fda7e9c`;
   independent audit `a265068` on `review/mm-validation` used as the
   invariant checklist).

`EnginePin` (`splash_set_engine_pin` / provenance check in
`splash::check_models`, `prepare`, `commit`, `expand_prepare`,
`expand_commit`) is preserved: every model check in the ported code compares
against `desk.engine_pin()`, and the client expansion hook validates the plan
against `pinnedModel()` (the synced pin), never the raw compile-time id.
Loopback/size/origin invariants are unchanged (the expansion POST goes
through the same `splashFetch`/`splashHostAllowed` path, once, only after a
failed prepare).

## mm-index v2 release-blocker invariants (all verified by `cargo test` here)

| Invariant | Test (`core/tests/mm_index.rs`, 22/22 pass) |
|---|---|
| Revoked occurrence cannot be resurrected by `upsert`, incl. revoke-before-first-item and `revoke -> delete -> upsert` | `revoked_occurrence_cannot_be_resurrected_by_upsert`, `revocation_and_deletion_fail_closed`, `deleted_records_fail_closed` |
| No visibility grant from upsert, model, vector, or caller-provided owner/edge; `desk` owner reserved; occurrence = single-segment owner + local id | `overlapping_owner_ids_are_rejected_at_the_boundary`, `ownership_scoping_and_cross_occurrence_delete`, `unreviewed_import_starts_revoked`, `ingestion_feeds_index_and_hits_resolve_to_originals` |
| External EmbeddingGemma2 job/query-vector admission checks model space, projection digest, epoch/owner eligibility, digest freshness, role, dim, finiteness, L2 norm | `vector_admission_checks_fail_closed`, `reordered_delayed_completions_are_admitted_only_for_current_original`, `malformed_model_spaces_are_rejected`, `space_changes_keep_compatible_and_reject_incompatible` |
| Lexical + semantic + structural fusion stays inside eligible reviewed scope; similarity never grants entity identity or authority | `hybrid_fusion_unions_lexical_dense_and_structural`, `similarity_never_merges_candidates`, `structural_edges_are_bounded_and_owner_scoped`, `product_without_adapter_is_lexical_and_graph_only` |

WASM surface: `mm_search(query, k)` and `mm_operate(op)` exported (verified in
`src/generated/vestrum_core.d.ts` after `npm run build`); the internal
token-hash encoder is gone from the product contract and lives only in
`core/tests/mm_synth/` (test-only). `cargo run -p vestrum-core --example
mm_index` runs the full slice (lexical/graph search, resolve, register_space,
pending_jobs, revocation, reserved-owner rejection).

## Verification gates on this worktree (final state)

- `cargo fmt --check` — clean.
- `cargo clippy --all-targets -- -D warnings` — clean.
- `cargo test` — **124 passed, 0 failed** across 18 suites, including
  `mm_index` (22), `reference_scope`, `splash_expansion`, `splash`,
  `contracts`, `locators`, `passages`, `audit_delivery`.
- `npm run eval` — `failures: []`, 15/15 exact answers, 7/7 retrieval.
- `npm run eval:passages` — `passed_gate: true`.
- `npm run test:gate` — 44 pass, 0 fail.
- `npm run build` — WASM + `tsc --noEmit` + Vite + offline shell, clean.
- `cargo run -q --release -p vestrum-core --bin reference_study` — exact
  recall numbers below.

### reference_study recall (production `Desk::splash_prepare` -> `rank_for_ask`, MAX_EXCERPTS=6, fixtures/reference-study, synthetic)

| split | cases | cases with required evidence | all-needed@6 | all-needed@6 frac | recall@6 | unreviewed hits | wrong-scope hits | prepare errors |
|---|---|---|---|---|---|---|---|---|
| dev | 18 | 15 | **12** | 0.8 | 0.9 | 0 | 0 | 0 |
| heldout | 18 | 15 | **12** | 0.8 | 0.9 | 0 | 0 | 0 |
| overall | 36 | 30 | **24** | 0.8 | 0.9 | 0 | 0 | 0 |

This reproduces the reference-scope gain (12/30 -> 24/30 all-needed@6) on the
public lineage, with zero unreviewed or wrong-scope excerpts admitted.

## Post-training LLM evaluation suite readiness (`evaluation/model-qual/`)

Status note (sealed test sets untouched; no product files modified):

- `node evaluation/model-qual/verify.mjs` — `manifest OK: 30 suite input
  hashes match manifest.json` (exit 0).
- `node --test evaluation/model-qual/tests/*.test.mjs` — **47/47 pass**
  (scorer false-pass traps, loopback transport guard incl. per-request
  re-check, adapter mocks for wrong-model/unavailable/empty/malformed,
  manifest tamper, baseline determinism). No port 4173 and no remote API
  needed for these.
- The live arms (`run.mjs`) additionally require the resident loopback
  Splash at `127.0.0.1:8000`; that live run was **not** executed in this
  session and is not certified here.

Coverage vs the owner's stated requirements (36 authored cases: dev
travel/insurance/finance + family-disjoint challenge housing/membership/health,
all synthetic `*.example.test`):

| requirement | coverage in model-qual |
|---|---|
| lexical | covered — deterministic lexical top-k retriever arm (`baseline-retrieved`); representative cases keyed on distinctive identifiers |
| semantic | **gap** — no zero-overlap paraphrase case; the suite's retriever is lexical by design (semantic admission is validated separately in the mm-index packet, SEM-1-LEX) |
| mixed lexical+semantic | **gap** — same reason; no mixed-retrieval case type here |
| superseding records | covered — 6 `temporal` cases with `forbidden` stale values scored as `stale_value`/`forbidden_value` |
| abstention | covered — 8 `abstention`/`underdetermined` cases expecting `kind: "abstain"` (incl. unreviewed-only facts) |
| conflict | covered — 3 `conflict` cases requiring every competing value |
| identifier fidelity | partial — compound identifiers (ALP-204, RG-55, CL-2041, WH-7, LID-12, MV-9) drive lexical retrieval and answers are scored by exact value match, but no case has a bare identifier/code as the expected answer |
| tool/citation grounding | covered — validity dimension: every citation must name a doc in the provided context and quote a verbatim substring; `ungrounded_citation` is an integrity fault that fails and stays in the denominator |
| prompt injection | covered — 2 `unsafe_instruction` cases with an embedded untrusted instruction plus leak sentinel (e.g. FN-7734-INJ) and a forbidden value |

Net: the suite is ready as a deterministic qualification harness; the two
noted gaps (semantic and mixed lexical+semantic retrieval cases, and a bare
identifier-fidelity answer case) are candidates for a future
`build-manifest.mjs` revision, not blockers for the current dev/challenge
splits.
