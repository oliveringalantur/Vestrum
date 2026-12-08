# Multimodal evidence index + reachable hybrid search slice (7 Dec 2026)

> Superseded in the same day by
> [mm-index v2: occurrence-authority fix + external embedding jobs](mm-index-v2-authority.md):
> the revoked-occurrence resurrection release blocker, occurrence-level
> authority, owner-scoped graph edges, and schema v2 with true external
> (EmbeddingGemma2-style) vector admission. The synthetic encoder moved to
> tests only; the product path is lexical/graph until an adapter registers
> a model space.

Branch `workforce/mm-index`, based on `fcf2bf5` (identical to the
`workforce/retrieval-integration` baseline). Synthetic data only. The only
encoder that can populate the vector space is the deterministic
`synthetic/token-hash` profile, so **no production embeddings exist or are
implied anywhere in this change**; the boundary rejects any encoder profile
that is not explicitly synthetic.

## What was built

A Rust-owned incremental multimodal evidence index (`core/src/mm_index/`)
wired into `Desk`, plus a reachable hybrid search slice over it.

- `core/src/mm_index/contract.rs` — the adapter-facing record/operation
  contract: `MmRecord`, modality-neutral `TypedSpan`, `Anchors`,
  `EncoderProfile`, strict `parse_operation`, and `contract_schema()` (JSON
  Schema returned by the `schema` op). Schema version 1; unknown fields,
  unknown ops, bad versions and malformed JSON all fail closed.
- `core/src/mm_index/encoder.rs` — the synthetic encoder (SHA-256
  token-hash into a unit-norm vector) and cosine.
- `core/src/mm_index/mod.rs` — `MmIndex`: items, dirty-item jobs,
  incremental lexical statistics, versioned vector space, revocation /
  deletion, RRF hybrid search, `status()`.
- `core/src/lib.rs` — `Desk` owns an `MmIndex`. `import` upserts one bounded
  item per body window under occurrence `desk/<source hash>`;
  `review(id, false/true)` revokes/unrevokes that occurrence; `remove`
  deletes it; `restore` rebuilds the mail-derived slice. New adapter
  methods: `mm_search(query, k)` and `mm_operate(op_json)`.
- `core/tests/mm_index.rs` — 14 contract/behavior tests, all synthetic.
- `core/examples/mm_index.rs` — runnable end-to-end demo:
  `cargo run -p vestrum-core --example mm_index`.

## Semantics, as tested

| Requirement | Where / proof |
|---|---|
| Modality-neutral typed locators | `TypedSpan::{Utf8, PageBbox, FrameTime}`; page/bbox per-mille coords, frame/time half-open intervals, all bounded; round-trip test + invalid-span rejections (`modality_neutral_locators_roundtrip_and_invalid_spans_fail`) |
| Source ownership | `occurrence = "{owner}/{local_id}"` referencing a shared blob digest; deleting one occurrence never touches another owner's items (`ownership_scoping_and_cross_occurrence_delete`) |
| Digests / epochs | per-record content digest (idempotency key), per-item `indexed_epoch`, monotonic index `epoch` in `status`; no-op mutations do not bump it (`reimport_and_duplicate_upsert_are_idempotent`, `index_grows_incrementally_per_import`) |
| Versioned normalized vector space | `VectorSpace{version, dim, "l2"}`; stored vectors unit-norm, similarity = dot product |
| Idempotent dirty-item jobs | encode jobs keyed by item, stamped with the record digest; stale jobs skipped, done jobs never re-run, duplicate upserts are strict no-ops |
| Revocation / deletion | `revoke`/`unrevoke` (review mirror, immediate, idempotent) and `delete` (hard); search fails closed on both (`revocation_and_deletion_fail_closed`) |
| Partial failures | per-item job failure recorded with error + attempts (cap 3 → `failed`), batch continues; the failed item stays lexically searchable but is never dense-suggested (`partial_failure_is_recorded_per_item`) |
| Encoder profile changes | a profile that declares `compatible_with` keeps every stored embedding verbatim (same vector digests, zero dirty jobs, identical search scores); anything else re-encodes all items into the new space (`encoder_profile_change_keeps_compatible_embeddings`) |
| No fake production embeddings | `EncoderProfile::validate` requires `synthetic: true` and a `synthetic/` name, `l2`, dim 8..=1024; rejections leave the index untouched (`non_synthetic_encoder_profiles_are_rejected`) |
| Hybrid fusion | eligible-only lexical BM25 + dense cosine (threshold 0.02, top 16) + bounded structural edges (reply/same-reference, same owner, ≤ 8 traversals) fused by RRF (k=60, weights 1.0/0.9/0.5); channels reported per hit (`hybrid_fusion_unions_lexical_dense_and_structural`, `structural_edges_are_bounded_and_owner_scoped`) |
| Similarity suggests candidates only | every hit is `role: "candidate"`; identical content under two occurrences stays two hits; the contract has no merge/entity/authority op (`similarity_never_merges_candidates`) |
| Reachable from ingestion | mail import feeds the index; `mm_search` hits carry `desk_locator` that resolves through the existing fail-closed `Desk::resolve`; excluded/removed sources never appear (`ingestion_feeds_index_and_hits_resolve_to_originals`) |

## Adapter contract (schema v1)

Operations (strict JSON, `deny_unknown_fields` semantics at both levels):
`status`, `schema`, `upsert` (record), `revoke`/`unrevoke`/`delete`
(occurrence), `set_encoder` (profile), `process_jobs` (limit),
`search` (query, k, owners). Records: `{schema, occurrence, owner, blob,
modality, projection, span, text, anchors}`. The `schema` op returns the
machine-readable JSON Schema
(`https://vestrum.local/schemas/mm-index/v1.json`).

## Gates (run on this branch)

- `cargo fmt --check` — clean.
- `cargo clippy --all-targets -- -D warnings` — clean.
- `cargo test` — **114 passed, 0 failed** (14 new in `core/tests/mm_index.rs`).
- `npm run eval` — unchanged: 15/15 exact answers, 7/7 retrieval, `failures: []`.
- `npm run eval:passages` — `passed_gate: true`.
- `npm run test:gate` — 30 pass, 0 fail.
- `npm run core` (WASM build) + `npx tsc --noEmit` — clean; the generated
  bindings expose `mm_search`/`mm_operate`.
- Example run: `mm_search("revised departure 09:40")` returns 6 hits across
  all three channels (lexical+dense, dense-only, structural-only); the
  mail-derived hit resolves to "Your revised departure is 12 December at
  09:40." in the original; after `review(update, false)` the update's 5
  items drop out (revoked), status shows `epoch=21 items=10 active=5
  revoked=5 vectors=10 dirty=0 failed=0`.

## Limits (honest list)

- **In-RAM only.** The v1 archive is unchanged and persists canonical mail
  only; adapter-submitted multimodal records are session-scoped, and a
  restore rebuilds just the mail-derived slice. Persisting the derived
  index (journals, deletion tests across derived indexes) is the known
  next step from HANDOFF, not done here.
- **The dense channel is not semantic.** The synthetic token-hash encoder
  makes dense ≈ weighted token overlap; it demonstrates the plumbing
  (space versioning, compatibility, invalidation, fusion) but adds no
  paraphrase recall. A real on-device encoder must enter as a profile that
  still passes the synthetic-only guard — i.e. it cannot, by design, until
  that policy is deliberately changed with measurements.
- Structural edges are reply (`In-Reply-To`/message-id) and same-reference
  within one owner only; the traversal budget is a constant (8), not tuned.
- `owners` filtering recomputes BM25 statistics over the filtered set;
  the default path uses the incrementally maintained statistics.
- Search pumps pending jobs first, so a search always sees the fully
  processed index; failed jobs are left failed (deterministic failures are
  not retried forever).
