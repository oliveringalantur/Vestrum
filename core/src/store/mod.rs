//! Native persistent encrypted context store — the durable foundation under
//! the ephemeral in-RAM desk (VADR-002, VADR-005, VADR-013;
//! docs/HANDOFF.md generalization items #1, #6 and #7).
//!
//! Invariants:
//! - **Encrypted at rest.** SQLCipher (AES-256). Passphrase opens
//!   ([`NativeStore::open`]) use SQLCipher's native PBKDF2-HMAC-SHA512
//!   (256,000 iterations with per-database random salt); hardware-backed
//!   32-byte keys (Android Keystore / StrongBox / Keychain) use
//!   [`NativeStore::open_raw_key`]. Opening with a wrong key fails closed on
//!   the first page read. The raw `.db` bytes never contain plaintext bodies,
//!   subjects or senders.
//! - **Crash-recoverable.** WAL journal, `PRAGMA foreign_keys = ON`,
//!   `PRAGMA secure_delete = ON` (freed pages are zeroed, so deletions do not
//!   leave plaintext behind in the file), and every mutation runs inside one
//!   explicit SQLite transaction.
//! - **Occurrence identity is separate from blob identity** (generalization
//!   #1): `blobs` holds one canonical copy of each raw message keyed by
//!   SHA-256 of the exact raw bytes plus its decoded projection;
//!   `occurrences` holds per-`(account_id, external_id)` identity referencing
//!   a blob. The same message in two accounts has independent review and
//!   deletion lineage over one shared blob; deleting one occurrence never
//!   touches the other, and when the last live occurrence of a blob is
//!   deleted the orphaned blob and its FTS5 rows are purged.
//! - **FTS5 lexical index** (`mail_fts`) is synchronized in the same
//!   transaction as every ingest/review/delete and only ever contains
//!   reviewed, non-deleted occurrences. `search_passages` resolves exact
//!   UTF-8 byte spans against the stored projection and returns versioned
//!   [`crate::Locator`]s; `resolve_locator` fails closed on deleted,
//!   unreviewed, stale-projection or out-of-range locators.
//! - **Durable user corrections** (generalization #6, principle P11):
//!   `corrections` are user authority, not derived state — rebuilding the
//!   derived FTS5 index preserves them, and deleting the underlying
//!   occurrence explicitly marks them `orphaned` instead of silently
//!   deleting them or fabricating authority.
//! - **Encrypted persistent embeddings** (schema v2, ING-598): semantic
//!   vectors (EmbeddingGemma-2 compatible, little-endian f32, L2-normalized)
//!   live in `occurrence_embeddings` inside the same SQLCipher database, so
//!   they are encrypted at rest with the same AES-256 key, and
//!   `embedding_jobs` queues incremental on-device encoding. `search_hybrid`
//!   fuses FTS5 lexical rank with exact cosine vector rank via deterministic
//!   RRF under a hard-token safety invariant, scoped to one account's
//!   reviewed, non-deleted occurrences with the current projection digest.
//!   Deleting an occurrence removes its embeddings and jobs in the same
//!   transaction; re-ingesting changed bytes purges stale vectors and
//!   re-queues encoding, so stale vectors can never survive a content update.
//!
//! This module compiles only on native targets; the WASM host keeps the RAM
//! desk and never links rusqlite/SQLCipher.
mod corrections;
mod ingest;
mod search;
mod vectors;

/// C-ABI / JSON-RPC dispatch bridge for the Android host (VADR-002/005/013).
/// Native-only like the rest of this module; the WASM bundle never sees it.
#[cfg(not(target_arch = "wasm32"))]
pub mod bridge;
/// Rust implementation of SQLCipher's libtomcrypt crypto-provider symbols
/// (AES-256-CBC, HMAC-SHA*, PBKDF2, urandom) used when cross-compiling to
/// `aarch64-linux-android`, where the NDK ships neither OpenSSL nor
/// libtomcrypt. Zero new crates; vector-tested on the host.
#[cfg(not(target_arch = "wasm32"))]
pub mod ltc;

pub use bridge::{BridgeError, BridgeErrorKind, NativeStoreHandle};
pub use corrections::{Correction, RebuildStats};
pub use ingest::{DeleteOutcome, ExportedEml, IngestOutcome, OccurrenceInfo, occurrence_id_for};
pub use search::{Counts, SearchPassage};
pub use vectors::{
    CHUNK_OVERLAP_BYTES, CHUNK_TARGET_BYTES, EmbeddingJob, HybridHit, LEXICAL_CHANNEL_WEIGHT,
    MAX_EMBEDDING_DIM, MAX_OCCURRENCE_CHUNKS, OccurrenceChunk, OccurrenceChunks, RRF_K,
    TOP_RANK_BONUS, TOP3_RANK_BONUS, VECTOR_CHANNEL_WEIGHT,
};

use rusqlite::{Connection, OpenFlags};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Schema version recorded in `store_meta`.
pub const SCHEMA_VERSION: &str = "2";

const DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS blobs (
    blob_hash          TEXT PRIMARY KEY,
    raw_eml            BLOB NOT NULL,
    body               TEXT NOT NULL,
    projection_version INTEGER NOT NULL,
    body_part          TEXT NOT NULL,
    body_sha256        TEXT NOT NULL,
    created_at         INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS occurrences (
    occurrence_id TEXT PRIMARY KEY,
    account_id    TEXT NOT NULL,
    external_id   TEXT NOT NULL,
    blob_hash     TEXT NOT NULL REFERENCES blobs(blob_hash),
    subject       TEXT NOT NULL,
    sender        TEXT NOT NULL,
    address       TEXT NOT NULL,
    msg_time      INTEGER,
    reviewed      INTEGER NOT NULL DEFAULT 0,
    deleted       INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL,
    UNIQUE (account_id, external_id)
);
CREATE INDEX IF NOT EXISTS idx_occurrences_blob ON occurrences(blob_hash);
CREATE TABLE IF NOT EXISTS corrections (
    correction_id   TEXT PRIMARY KEY,
    occurrence_id   TEXT NOT NULL,
    field           TEXT NOT NULL,
    corrected_value TEXT NOT NULL,
    note            TEXT,
    created_at      INTEGER NOT NULL,
    orphaned        INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_corrections_occurrence ON corrections(occurrence_id);
CREATE VIRTUAL TABLE IF NOT EXISTS mail_fts USING fts5(
    occurrence_id UNINDEXED,
    subject,
    sender,
    body,
    tokenize = 'unicode61'
);
INSERT OR IGNORE INTO store_meta (key, value) VALUES ('schema_version', '2');
"#;

/// Schema v2 additions (ING-598): encrypted persistent embedding storage and
/// the incremental on-device encode-job queue. `CREATE ... IF NOT EXISTS` is
/// idempotent and touches no existing rows, so running this batch is also the
/// lossless v1 → v2 migration path (wrapped in one transaction together with
/// the `store_meta` version bump in [`NativeStore::open`]).
const DDL_V2: &str = r#"
CREATE TABLE IF NOT EXISTS occurrence_embeddings (
    occurrence_id TEXT NOT NULL,
    chunk_index   INTEGER NOT NULL,
    encoder_id    TEXT NOT NULL,
    dim           INTEGER NOT NULL,
    span_start    INTEGER NOT NULL,
    span_end      INTEGER NOT NULL,
    body_sha256   TEXT NOT NULL,
    vector        BLOB NOT NULL,
    created_at    INTEGER NOT NULL,
    PRIMARY KEY (occurrence_id, chunk_index, encoder_id)
);
CREATE INDEX IF NOT EXISTS idx_embeddings_encoder ON occurrence_embeddings(encoder_id, dim);
CREATE INDEX IF NOT EXISTS idx_embeddings_occ_encoder ON occurrence_embeddings(occurrence_id, encoder_id);
CREATE TABLE IF NOT EXISTS embedding_jobs (
    job_id        TEXT PRIMARY KEY,
    occurrence_id TEXT NOT NULL,
    encoder_id    TEXT NOT NULL,
    state         TEXT NOT NULL,
    attempts      INTEGER NOT NULL DEFAULT 0,
    updated_at    INTEGER NOT NULL,
    UNIQUE (occurrence_id, encoder_id)
);
"#;

/// Store failure. [`StoreError::Auth`] is the fail-closed authentication
/// failure (wrong key or not a SQLCipher database); everything else is a
/// storage/parse failure. No variant ever carries plaintext content.
#[derive(Debug)]
pub enum StoreError {
    Auth(String),
    Sql(rusqlite::Error),
    Io(std::io::Error),
    Parse(String),
    InvalidInput(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Auth(m) => write!(f, "authentication failed: {m}"),
            StoreError::Sql(e) => write!(f, "sqlite error: {e}"),
            StoreError::Io(e) => write!(f, "io error: {e}"),
            StoreError::Parse(m) => write!(f, "parse error: {m}"),
            StoreError::InvalidInput(m) => write!(f, "invalid input: {m}"),
        }
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(e: rusqlite::Error) -> Self {
        StoreError::Sql(e)
    }
}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        StoreError::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, StoreError>;

pub(crate) fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub(crate) fn now_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// An open native store. All mutations take `&mut self` and run in one
/// explicit transaction; queries take `&self`.
pub struct NativeStore {
    conn: Connection,
    path: PathBuf,
}

impl NativeStore {
    /// Open (creating if necessary) the encrypted store at `path` using a
    /// human passphrase protected by SQLCipher's PBKDF2-HMAC-SHA512 KDF
    /// (256,000 iterations, per-DB random salt). Fails closed with
    /// [`StoreError::Auth`] when `path` is an existing database and the
    /// passphrase is wrong.
    pub fn open(path: &Path, passphrase: &str) -> Result<Self> {
        if passphrase.is_empty() {
            return Err(StoreError::InvalidInput(
                "Passphrase must not be empty.".into(),
            ));
        }
        if passphrase.contains('\0') {
            return Err(StoreError::InvalidInput(
                "Passphrase must not contain NUL bytes.".into(),
            ));
        }
        // SQL string-literal quoting for PRAGMA key: escape single quotes by
        // doubling them so SQLCipher derives the key via PBKDF2-HMAC-SHA512.
        let escaped = passphrase.replace('\'', "''");
        let pragma = format!("PRAGMA key = '{escaped}';");
        Self::open_with_key_pragma(path, &pragma)
    }

    /// Open (creating if necessary) the encrypted store at `path` using a
    /// high-entropy 32-byte key (e.g. from Android StrongBox / Keystore or
    /// macOS Keychain). Passes the raw 256-bit key via SQLCipher's `x'..'`.
    /// The temporary hex-key and PRAGMA strings are volatile-zeroed before
    /// this returns, so no key material lingers in freed heap memory.
    pub fn open_raw_key(path: &Path, key: &[u8; 32]) -> Result<Self> {
        let mut key_hex = String::with_capacity(64);
        for b in key {
            use std::fmt::Write as _;
            let _ = write!(&mut key_hex, "{b:02x}");
        }
        let mut pragma = format!("PRAGMA key = \"x'{key_hex}'\";");
        let result = Self::open_with_key_pragma(path, &pragma);
        // Volatile-zero the temporary key material (hex key + PRAGMA string)
        // so no key bytes linger in freed heap memory.
        ltc::zeroize_bytes(unsafe { key_hex.as_mut_vec() });
        ltc::zeroize_bytes(unsafe { pragma.as_mut_vec() });
        result
    }

    fn open_with_key_pragma(path: &Path, key_pragma: &str) -> Result<Self> {
        let mut conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_FULL_MUTEX,
        )?;
        conn.execute_batch(key_pragma)?;
        // Authenticate immediately: the first page read fails closed on a
        // wrong key ("file is not a database").
        if let Err(e) = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| {
            r.get::<_, i64>(0)
        }) {
            return Err(StoreError::Auth(format!(
                "wrong key or not a SQLCipher database ({e})"
            )));
        }
        let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Err(StoreError::InvalidInput(format!(
                "WAL journal mode unavailable (got {mode})"
            )));
        }
        conn.pragma_update(None, "foreign_keys", true)?;
        conn.pragma_update(None, "secure_delete", true)?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let has_meta: i64 = conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'store_meta'",
            [],
            |r| r.get(0),
        )?;
        if has_meta == 0 {
            let tx = conn.transaction()?;
            tx.execute_batch(DDL)?;
            tx.execute_batch(DDL_V2)?;
            tx.commit()?;
        } else {
            let version: String = conn.query_row(
                "SELECT value FROM store_meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )?;
            if version == "1" {
                // Lossless, transactional v1 -> v2 upgrade: add the embedding
                // tables (CREATE IF NOT EXISTS never touches existing rows —
                // blobs, occurrences, FTS5 rows and corrections are all
                // preserved) and bump the recorded version in the same
                // transaction, so a crash mid-migration rolls back to v1.
                let tx = conn.transaction()?;
                tx.execute_batch(DDL_V2)?;
                let bumped = tx.execute(
                    "UPDATE store_meta SET value = '2' WHERE key = 'schema_version' AND value = '1'",
                    [],
                )?;
                tx.commit()?;
                if bumped != 1 {
                    return Err(StoreError::InvalidInput(
                        "v1 -> v2 schema migration failed to bump schema_version".into(),
                    ));
                }
            }
            let version: String = conn.query_row(
                "SELECT value FROM store_meta WHERE key = 'schema_version'",
                [],
                |r| r.get(0),
            )?;
            if version != SCHEMA_VERSION {
                return Err(StoreError::InvalidInput(format!(
                    "unsupported store schema version {version}"
                )));
            }
        }
        Ok(NativeStore {
            conn,
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The `schema_version` recorded in `store_meta` (verification helper;
    /// after [`NativeStore::open`] this is always [`SCHEMA_VERSION`]).
    pub fn schema_version(&self) -> Result<String> {
        Ok(self.conn.query_row(
            "SELECT value FROM store_meta WHERE key = 'schema_version'",
            [],
            |r| r.get(0),
        )?)
    }

    /// Read one pragma row as a display string (journal_mode, cipher_version,
    /// foreign_keys, secure_delete, ...). Rejects non-identifier pragma names.
    pub fn pragma_value(&self, name: &str) -> Result<String> {
        if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return Err(StoreError::InvalidInput(format!(
                "invalid pragma name {name:?}"
            )));
        }
        let mut stmt = self.conn.prepare(&format!("PRAGMA {name}"))?;
        let mut rows = stmt.query([])?;
        let row = rows
            .next()?
            .ok_or_else(|| StoreError::InvalidInput(format!("pragma {name} returned no row")))?;
        let v: rusqlite::types::Value = row.get(0)?;
        Ok(match v {
            rusqlite::types::Value::Null => "NULL".to_string(),
            rusqlite::types::Value::Integer(i) => i.to_string(),
            rusqlite::types::Value::Real(f) => f.to_string(),
            rusqlite::types::Value::Text(t) => t,
            rusqlite::types::Value::Blob(b) => format!("blob[{}]", b.len()),
        })
    }

    /// `PRAGMA wal_checkpoint(TRUNCATE)` — fold the WAL back into the main
    /// database file and truncate the WAL. Returns (busy, log, checkpointed).
    pub fn checkpoint(&self) -> Result<(i64, i64, i64)> {
        Ok(self
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?))
            })?)
    }
}
