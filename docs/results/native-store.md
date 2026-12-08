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
