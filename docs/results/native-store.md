# Native persistent encrypted store — scale & restart benchmark — 2026-12-08

Branch `review/native-store-foundation`. Implements VADR-002 / VADR-005 /
VADR-013 and docs/HANDOFF.md generalization items #1, #6 and #7: the native
persistent encrypted context store in `core/src/store/` (rusqlite 0.37 +
`bundled-sqlcipher`, gated behind `#[cfg(not(target_arch = "wasm32"))]`),
with the `vestrum-store` CLI (`core/src/bin/vestrum_store.rs`) and this
benchmark (`core/src/bin/bench_native_store.rs`).

All numbers below are exact output of

```sh
cargo run -q --release -p vestrum-core --bin bench_native_store
```

run on an Apple Silicon Mac (aarch64, macOS), SQLCipher `4.6.1 community`
(cipher provider `commoncrypto`), seed `0x5eed5eed5eed5eed`, deterministic
synthetic generator (no external fixtures, no network, no device). Runtime
numbers are descriptive, not a release gate.

## What was measured

| Measurement | 1,000 messages | 10,000 messages |
|---|---|---|
| Store open (create) | 2.76 ms | 1.99 ms |
| Encrypted ingestion (per-message transaction + FTS sync) | **0.3758 s (2,661 msg/s)** | **4.1609 s (2,403 msg/s)** |
| DB size on disk after `wal_checkpoint(TRUNCATE)` | **4,722,688 B (~4.72 KB/msg)** | **46,977,024 B (~4.70 KB/msg)** |
| WAL before checkpoint | 4,202,432 B | 4,309,552 B |
| Cold reopen + auth verify | **0.905 ms** | **0.708 ms** |
| Wrong-key open | **rejected (Auth) in 1.14 ms** | **rejected (Auth) in 0.16 ms** |
| Raw-file plaintext absence | 0 of 17 sampled secret needles/subjects in 4,722,688 raw bytes; no `SQLite format 3` magic; no `Subject:` header | 0 of 16 sampled in 46,977,024 raw bytes; no magic; no `Subject:` |
| FTS5 query + exact `Locator` resolution (200 queries, 200/200 hits) | **p50 0.168 ms, p95 0.244 ms** (max 0.732 ms) | **p50 0.151 ms, p95 0.234 ms** (max 0.680 ms) |
| Delete propagation (100 occurrences) | **p50 0.302 ms, p95 0.553 ms** (max 7.00 ms) | **p50 0.371 ms, p95 0.657 ms** (max 11.34 ms) |
| Zero-leak violations after delete (FTS match, scoped search, resolve, raw db+wal bytes) | **0** | **0** |
| Restart persistence after deletes | reopen 0.680 ms; live=900, blobs=900, fts_rows=900; surviving needle hits 1; deleted needle hits 0 — **ok** | reopen 0.721 ms; live=9900, blobs=9900, fts_rows=9900; surviving needle hits 1; deleted needle hits 0 — **ok** |

## Two-account shared-blob isolation at bench scale (200 messages x 2 accounts)

Same raw EML bytes ingested into `personal` and `work`:

- after ingest: **200 canonical blobs, 400 occurrences, 400 FTS rows** — one
  blob per distinct message, independent occurrence lineage per account;
- after deleting all 200 `work` occurrences (0.0388 s total): blobs=200,
  live=200, fts_rows=200; scoped search for the shared needle in `personal`
  still returns 1 hit and its locator resolves; in `work` 0 hits; exactly 1
  FTS row (personal's) still matches the needle globally;
- after deleting all 200 `personal` occurrences too (0.0810 s total):
  **blobs=0, occurrences=0, fts_rows=0, stale FTS matches=0, raw-db needle
  leaks after checkpoint=0** — the orphaned canonical blob and its FTS5
  entries are fully purged.

## Verification gates (all green on this worktree)

- `cargo fmt --check` — clean.
- `cargo clippy --all-targets -- -D warnings` — clean.
- `cargo test` — **144 passed, 0 failed** (131 pre-existing + 13 new in
  `core/tests/native_store.rs`: encryption at rest & wrong-key fail-closed,
  two-account shared-blob occurrence isolation, deletion & orphan-blob/FTS5
  cleanup, restart durability, durable corrections across reindex + orphan
  marking, FTS5 exact-span `Locator` resolution and fail-closed matrix,
  account-scope leak checks, reimport idempotency).
- `npm run core` and `npm run build` — wasm32-unknown-unknown + TS + Vite
  build 100% green; the wasm artifact contains zero `rusqlite`/`sqlcipher`/
  `NativeStore` strings (native code is `cfg`-gated out).
- `npm run eval` — 15/15 exact answers, 0 failures; `npm run eval:passages` —
  13/13 `passed_gate: true`; `npm run test:gate` — 65/65 pass.

## Design notes

- Encryption at rest: SQLCipher AES-256; passphrase opens (`NativeStore::open`)
  use SQLCipher's native PBKDF2-HMAC-SHA512 KDF (256,000 iterations, per-DB
  random salt), while hardware-backed 256-bit keys (Android StrongBox/Keystore,
  macOS Keychain) use `NativeStore::open_raw_key([u8; 32])`. Opening with a
  wrong key fails closed on the first page read (`file is not a database`).
  WAL journal, `PRAGMA foreign_keys = ON`, `PRAGMA secure_delete = ON`
  (freed pages zeroed — deletions leave no plaintext in the raw file), every
  mutation in one explicit SQLite transaction.
- Schema: `blobs(blob_hash PK, raw_eml, body, projection_version, body_part,
  body_sha256, created_at)`; `occurrences(occurrence_id PK, account_id,
  external_id, blob_hash FK, subject, sender, address, msg_time, reviewed,
  deleted, created_at, UNIQUE(account_id, external_id))`; `corrections(...,
  orphaned)`; FTS5 `mail_fts` keyed by occurrence rowid, synchronized in the
  same transaction as every ingest/review/delete and holding only reviewed,
  non-deleted occurrences.
- `search_passages(account, query, limit)` = FTS5 candidate selection (MATCH
  expression mirrors the desk compound-token semantics) + the existing
  window ranker over the stored projection, returning exact UTF-8 byte spans
  with versioned `Locator`s; `resolve_locator(occurrence_id, locator)`
  reuses `locator::resolve` and fails closed on deleted / unreviewed / stale
  projection digest / invalid span.
- Corrections are user authority: `rebuild_derived()` rebuilds FTS5 from the
  canonical tables and never touches `corrections`; deleting an occurrence
  marks its corrections `orphaned = 1` (surfaced, never silently deleted).

---

# Schema v2 — persistent encrypted embeddings + hybrid retrieval (ING-598) — 2026-12-08

Branch `review/hybrid-store-mm`. Extends the store with schema v2: the
`occurrence_embeddings` and `embedding_jobs` tables live inside the same
SQLCipher database (so vectors are AES-256-encrypted at rest with the same key
as the mail), an automatic transactional v1 → v2 migration on open, and
`search_hybrid` (FTS5 lexical + exact 256-dim cosine over persisted vectors,
fused with deterministic RRF `k = 60`) with a hard-token safety invariant.
CLI: `vestrum-store embed-put | embed-enqueue | embed-jobs | search-hybrid`
(JSON in/out, exit 0/1). All numbers below are the exact output of

```sh
cargo run -q --release --manifest-path core/Cargo.toml --bin bench_native_store
```

run on the same Apple Silicon Mac (aarch64, macOS), SQLCipher `4.6.1
community` (provider `commoncrypto`), seed `0x5eed5eed5eed5eed`, deterministic
synthetic generator, 256-dim L2-normalized synthetic vectors under encoder id
`embeddinggemma2-matryoshka-256` (EmbeddingGemma-2 Matryoshka-256 profile
stand-in — the bench never runs a model). Runtime numbers are descriptive.

## Measured at 1,000 and 10,000 messages (256-dim encrypted vectors)

| Measurement | 1,000 messages | 10,000 messages |
|---|---|---|
| Encrypted ingestion | 0.4373 s (2,287 msg/s) | 5.0246 s (1,990 msg/s) |
| DB size after checkpoint (mail only) | 4,751,360 B (~4.75 KB/msg) | 47,005,696 B (~4.70 KB/msg) |
| **Vector write throughput** (one `put_embedding` transaction per occurrence, 256-dim LE f32 blob) | **0.1661 s (6,022 vec/s)** | **2.0586 s (4,858 vec/s)** |
| **Encrypted DB size overhead of embeddings** | **1,658,880 B (1,659 B/vector); db 6,410,240 B** | **16,678,912 B (1,668 B/vector); db 63,684,608 B** |
| Raw-file plaintext absence (needles/subjects, sqlite magic, `Subject:`) | 0 leaked of 17 sampled in 4,751,360 raw bytes | 0 leaked of 16 sampled in 47,005,696 raw bytes |
| Cold reopen + auth verify (PBKDF2-HMAC-SHA512 256,000 iters) | 125.8 ms | 126.3 ms |
| Wrong-key open | rejected (Auth) in 126.4 ms | rejected (Auth) in 124.5 ms |
| FTS5 query + `resolve_locator` (200 queries) | p50 0.218 ms, p95 0.325 ms (max 0.941 ms) | p50 0.187 ms, p95 0.283 ms (max 0.933 ms) |
| **`search_hybrid` (FTS5 + 256-dim exact cosine RRF + `resolve_locator`)**, 200 queries, 662 hits, target occurrence reached 200/200 | **p50 12.378 ms, p95 13.654 ms** (max 33.393 ms) | **p50 169.715 ms, p95 174.903 ms** (max 176.544 ms) |
| Delete 100 occurrences (`embeddings_removed` = 100 in the same transactions) | p50 0.450 ms, p95 0.809 ms | p50 0.531 ms, p95 0.849 ms |
| **Zero-leak violations after delete** — FTS match, lexical search, `search_hybrid`, `search_vectors`, `occurrence_embeddings` rows, `resolve_locator`, raw `.db`/`-wal` needle bytes **and raw LE f32 vector float bytes** | **0** | **0** |
| Unreview zero-leak (46 / 49 occurrences unreviewed then re-reviewed) | 0 violations; re-review restored 46/46 | 0 violations; re-review restored 49/49 |
| Restart persistence (reopen, counts, hybrid) | reopen 125.6 ms; live=900 blobs=900 fts=900 **embeddings=900**; surviving needle hybrid hit resolves, deleted needle hybrid hits 0 — **ok** | reopen 125.9 ms; live=9900 blobs=9900 fts=9900 **embeddings=9900**; surviving needle hybrid hit resolves, deleted needle hybrid hits 0 — **ok** |

`search_hybrid` latency is dominated by the exact cosine scan over all of the
account's eligible persisted vectors (one row per occurrence; bodies are
loaded only for the top probe window), so it scales linearly with the number
of embeddings: 12.4 ms at 1K vs 169.7 ms at 10K. The FTS5-only channel stays
flat (~0.2 ms).

## Two-account shared-blob isolation with embeddings (200 messages x 2 accounts)

- after ingest + embedding the first 20 shared messages in both accounts:
  200 canonical blobs, 400 occurrences, 400 FTS rows, **40 embedding rows**;
- after deleting all 200 `work` occurrences (0.0507 s, `embeddings_removed`
  20): blobs=200, live=200, fts=200, **embeddings=20**; personal needle hit 1
  (locator resolves, hybrid hit 1 resolves), work hits 0, work hybrid 0,
  work vector hits 0; exactly 1 FTS row (personal's) still matches globally;
- after deleting all 200 `personal` occurrences too (0.1048 s,
  `embeddings_removed` 20): **blobs=0, occurrences=0, fts=0, embeddings=0**,
  stale FTS matches 0, hybrid hits 0, raw-db needle leaks 0, **raw-db raw
  vector float leaks 0** after checkpoint.

## Design notes (v2)

- **Schema migration:** `SCHEMA_VERSION` is now `"2"`. Opening an existing v1
  database runs one transaction that executes the idempotent v2 DDL
  (`CREATE TABLE IF NOT EXISTS occurrence_embeddings / embedding_jobs` + both
  indexes) and bumps `store_meta.schema_version` — blobs, occurrences, FTS5
  rows and corrections are untouched (verified by
  `v1_database_upgrades_to_v2_losslessly`, which builds a real v1 database
  with rusqlite+SQLCipher and reopens it through `NativeStore::open`).
- **Vector storage:** `occurrence_embeddings(occurrence_id, chunk_index,
  encoder_id, dim, span_start, span_end, body_sha256, vector BLOB,
  created_at, PK (occurrence_id, chunk_index, encoder_id))` + indexes on
  `(encoder_id, dim)` and `(occurrence_id, encoder_id)`. `vector` is
  little-endian IEEE-754 f32, L2-normalized on write; `put_embedding` fails
  closed on NaN/Inf, zero norm, dim > 4096, dim disagreement with existing
  chunks of the same (occurrence, encoder), non-UTF-8-boundary / empty /
  over-cap / out-of-body spans, projection-digest mismatch, and deleted or
  missing occurrences. The span must also fit `WINDOW_CAP` so every stored
  chunk's locator resolves via `resolve_locator`.
- **Jobs:** `embedding_jobs(job_id PK, occurrence_id, encoder_id, state
  pending|done|failed, attempts, updated_at, UNIQUE(occurrence_id,
  encoder_id))`. `enqueue_embedding_job` inserts/resets to pending;
  `put_embedding` marks the matching row done; `fail_embedding_job` records a
  host-reported failure; `pending_embedding_jobs` lists only live, reviewed
  occurrences that do not yet have a current-projection embedding.
- **Zero-leak transactional cleanup:** `delete_occurrence` deletes the
  occurrence's (and any purged tombstones') `occurrence_embeddings` and
  `embedding_jobs` rows in the same transaction and reports
  `DeleteOutcome.embeddings_removed`. `set_reviewed(.., false)` excludes the
  occurrence from `search_hybrid`/`search_vectors` at the SQL level
  (`reviewed = 1`) while retaining its embeddings. `ingest_eml` on a changed
  `blob_hash` purges the occurrence's stale embeddings and re-enqueues a
  fresh `pending` job for every encoder previously used for it
  (`IngestOutcome.embeddings_purged / embedding_jobs_enqueued`).
  `rebuild_derived()` rebuilds FTS5 and purges embeddings whose
  `body_sha256` disagrees with the blob's current projection (or whose
  occurrence is gone/deleted) plus their jobs — never touching `corrections`.
- **`search_hybrid`** fuses the FTS5 window ranker (same as
  `search_passages`) with exact cosine over eligible persisted vectors
  (`account_id`, `reviewed = 1`, `deleted = 0`, `body_sha256` current,
  encoder + dim match, cosine ≥ 0.02) via `rrf = Σ 1/(60 + rank)`; results
  are `HybridHit { account_id, occurrence_id, passage, lexical_rank,
  vector_rank, vector_score, rrf_score }`, sorted by rrf desc then occurrence
  id, every `passage.locator` resolvable. Hard-token safety: when the query
  has a digit-bearing compound token, vector hits whose span lacks the exact
  token are dropped. `query_vec = None` (or no eligible embeddings) degrades
  to pure FTS5; a digit-free query with `Some(vector)` gets zero-lexical-
  overlap semantic retrieval.
- The wasm32 build is unaffected: `core/src/store/` stays behind
  `#[cfg(not(target_arch = "wasm32"))]`, and the `.wasm` bundle contains zero
  rusqlite/sqlcipher strings (re-verified after this change).
