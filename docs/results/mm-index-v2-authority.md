# Packet: occurrence-authority fix + true external embedding jobs (mm-index v2, 7 Dec 2026)

Branch `workforce/mm-index`, on top of `0f189c4`. Synthetic data only. No
physical phone activity; public (React/WASM host) integration of the new
ops is deliberately left to the next worker — the WASM-facing signatures
`mm_search(query, k)` and `mm_operate(op)` are unchanged.

## Release blocker (reproduced on 0f189c4, real WASM path)

Repro (scratch test, since removed; now a permanent test
`revoked_occurrence_cannot_be_resurrected_by_upsert`):

1. `upsert` a synthetic text span "yellow ink" on occurrence `lab/case`
2. `revoke` `lab/case` → `mm_search("yellow ink")` → 0 hits (correct)
3. `upsert` a NEW span "orchid" on the same occurrence `lab/case`
4. `mm_search("orchid")` → **1 hit** (blocker)

Actual result on 0f189c4, recorded before the fix: `after upsert of new
span on revoked occurrence, search orchid -> 1 hits`.

Root cause: `MmIndex::upsert` read `was_revoked` from the *item key*, so a
span that had never been indexed was born active even though its
*occurrence* was revoked. Revocation was per-item, not per-occurrence.

## Fixes at the occurrence authority boundary

- **Occurrence-level revocation registry** (`revoked_occurrences`). `revoke`
  records the occurrence even before its first item arrives
  (revoke-before-first-item), `unrevoke` is the *only* way to lift it
  (canonical user reauthorization — `Desk::review(id, true)` still maps to
  it), and `delete` removes items/jobs but does **not** lift the
  revocation, so `revoke → delete → upsert` cannot resurrect the
  occurrence. An `upsert` whose occurrence is revoked is born revoked, no
  matter which span it carries. No visibility grant from an upsert.
- **Deletion**: items and pending jobs are removed; search, job listing
  and `submit_vector` all fail closed for the deleted occurrence
  (`deleted_records_fail_closed`); other occurrences of the same blob are
  untouched. `Desk::import` now mirrors the canonical review state into the
  index (unreviewed imports start revoked, reviewed imports are
  un-revoked), so reimport-after-remove behaves like the product says.
- **Stale job completion**: external completions are admitted only when
  `original_digest` equals the current record digest AND `epoch` equals the
  current `indexed_epoch`; superseded/reordered delayed completions are
  rejected (`reordered_delayed_completions_are_admitted_only_for_current_original`).
  No vector is admitted for a revoked occurrence at all.
- **Overlapping owner IDs**: owner and local id must be single path
  segments (no `/`), so `occurrence = "{owner}/{local_id}"` determines the
  owner uniquely and `a/b` + `c` can never collide with `a` + `b/c`.
  Op-level occurrence references require a single `/` too. The `desk`
  owner is reserved for `Desk`-derived records — adapter upserts under it
  are rejected — and `run_mm_search` treats a hit as mail-derived only when
  `owner == "desk"` and `occurrence == "desk/{blob}"`, so a
  caller-provided record reusing a real source's blob digest never borrows
  desk evidence or gets a `desk_locator`.
- **Graph/RRF scope bridging**: every structural adjacency map (message-id,
  reference, occurrence) is keyed by `(owner, …)`, so expansion and RRF can
  never bridge owners even with identical references or a parent anchor
  naming another owner's occurrence (`structural_edges_are_bounded_and_owner_scoped`,
  `overlapping_owner_ids_are_rejected_at_the_boundary`).

## True external EmbeddingGemma2 job + query vector admission (schema v2)

The index **never computes embeddings**. The old internal synthetic
encoder (`set_encoder`/`process_jobs`) is gone from the contract; the
deterministic token-hash stand-in now lives only in `core/tests/mm_synth/`
(test-only, never compiled into the product WASM), and tests submit its
output through the same admission path a real on-device EmbeddingGemma2
host uses.

- `register_space {name, version, dim, normalization:"l2", compatible_with}`
  declares the external model space (e.g. `embeddinggemma2/local`) and
  returns its `space_digest` = sha256 of `name|version|dim|normalization|compatible_with…`
  (sorted). `synthetic/` names are reserved and rejected. A compatible
  space (same name/dim/normalization, old version declared in
  `compatible_with`) keeps every stored embedding verbatim (re-labeled
  into the new space); anything else invalidates all vectors and
  re-queues every item.
- `pending_jobs {limit}` lists external encode jobs for non-revoked items
  with everything the host needs: original text, projection digest,
  record digest (`original_digest`), `epoch`, span, occurrence, owner.
- `submit_vector {occurrence, owner, projection_digest, span, vector}`
  admits one external completion only when **all** provenance checks pass:
  item exists and claimed owner matches; occurrence not revoked;
  `vector.original_digest` == current record digest; `vector.epoch` ==
  current `indexed_epoch`; `vector.projection_digest` == record projection
  digest; `vector.space_digest` == current space digest; model name/version
  == registered space; role == `document`; values have exactly the space
  dim, are finite and L2-normalized (tolerance 1e-3, re-normalized on
  store). Any violation is an `Err` and leaves the index untouched.
- `search {query, k, owners, query_vector?}` admits a query vector under
  the same space/dim/finite/normalized checks with role **`query`** only;
  a query vector only ever meets document vectors (stored item vectors are
  document-role, current-space, current-epoch). An invalid query vector
  fails the whole op closed.
- **Product without an adapter**: `Desk` registers no space, so
  `mm_search` is lexical + bounded graph only — never a token-hash dense
  channel (`product_without_adapter_is_lexical_and_graph_only`).

## Auditable fusion

`status` exposes the fusion configuration (channels, RRF k, weights,
dense threshold/caps, structural budget, eligibility rule), the revoked
occurrence list, the pending job queue and per-item vector provenance
(space digest, role, epoch, digest). Every hit carries `channels`,
`similarity` (dense only), the record's **exact `anchors`** and span, and
`role: "candidate"` — similarity still only suggests candidates; there is
no merge/entity/authority op.

## Tests (all synthetic)

`core/tests/mm_index.rs` — 22 tests, including the required cases:
reordered delayed completions (stale digest / stale epoch / reverse-order
admissions), incompatible spaces (requeue, rejected submissions and query
vectors, compatible-kept digests), deleted records, dual required spans on
one occurrence, plus the blocker repro, revoke-before-first-item,
deletion-keeps-revocation, admission-check matrix, owner-scope bridging,
overlap rejection and determinism.

## Gates run on this branch

- `cargo fmt --check` — clean; `cargo clippy --all-targets -- -D warnings` — clean.
- `cargo test` — **122 passed, 0 failed** (22 in `mm_index.rs`).
- `npm run eval` — 15/15 exact answers, 7/7 retrieval, `failures: []`.
- `npm run eval:passages` — `passed_gate: true`, `failures: 0`.
- `npm run test:gate` — 30 pass, 0 fail.
- `npm run build` (WASM + tsc + vite + offline shell) — clean;
  `npx tsc --noEmit` clean; `mm_search`/`mm_operate` bindings unchanged.
- `cargo run -p vestrum-core --example mm_index` — runs the full slice
  (lexical/graph search, resolve, register_space, pending_jobs, revocation,
  reserved-owner rejection).
- `npm run e2e` — **not runnable in this environment**: at the base commit
  `0f189c4` (changes stashed, rebuilt, probed) the app shows the same
  boot behavior (sample desk never renders, no console errors), so the
  Playwright boot failure predates this change and is environmental. All
  non-browser gates above pass; the e2e suite should be re-run on a host
  where it passes at the base commit.

## Limits (honest list)

- In-RAM only, as before: the v1 archive persists canonical mail only;
  adapter records and admitted vectors are session-scoped.
- The index cannot verify that an admitted vector really came from the
  claimed model — it verifies provenance *consistency* (space/model
  digests, original, epoch, projection, role, shape). Authenticity of the
  external model run is the host adapter's responsibility; that boundary is
  what the next worker wires to a real on-device EmbeddingGemma2.
- Structural edges remain reply/same-reference within one owner; the
  traversal budget is a constant (8).
