//! Encrypted persistent embedding storage and hybrid (FTS5 lexical + exact
//! cosine vector, RRF-fused) retrieval inside the SQLCipher `NativeStore`
//! (VADR-002 / VADR-005 / VADR-013 / ING-598).
//!
//! The store never computes embeddings itself — vectors arrive only from an
//! external encoder job (e.g. an on-device EmbeddingGemma-2 run by the host)
//! through [`NativeStore::put_embedding`], which fails closed on every
//! provenance violation: non-finite values, zero norm, over-cap dimension,
//! dimension disagreement with previously stored chunks of the same
//! (occurrence, encoder), an invalid UTF-8 span against the live blob body, a
//! projection-digest mismatch, or a deleted/missing occurrence. Stored
//! vectors are little-endian IEEE-754 `f32` bytes, L2-normalized on write, so
//! cosine similarity is a plain dot product — and because the rows live inside
//! the SQLCipher database, the vectors are encrypted at rest with the same
//! AES-256 key as the mail.
//!
//! Retrieval invariants:
//! - `search_hybrid` / `search_vectors` are scoped strictly to one
//!   `account_id` with `reviewed = 1`, `deleted = 0` and the embedding's
//!   `body_sha256` equal to the blob's current projection digest, so stale,
//!   unreviewed, deleted or wrong-account vectors can never surface.
//! - **Hard-token safety:** when the query contains a digit-bearing compound
//!   identifier (e.g. `HX-7028`), a semantic vector hit whose span does not
//!   contain that exact compound token is dropped — semantic similarity never
//!   fabricates or promotes wrong-ID evidence.
//! - Lexical and vector ranks are fused with deterministic reciprocal rank
//!   fusion (`1 / (RRF_K + rank)`), and every returned passage carries a
//!   versioned locator that resolves via [`NativeStore::resolve_locator`].
use super::{NativeStore, Result, StoreError, now_nanos, now_unix};
use crate::locator::{Locator, ProjectionId, sha256_hex};
use crate::passages::{self, Passage};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// Upper bound on accepted embedding dimensionality (bounded allocation;
/// EmbeddingGemma-2 Matryoshka profiles are 256/512/768).
pub const MAX_EMBEDDING_DIM: usize = 4096;

/// Reciprocal rank fusion constant: `rrf = sum over channels of 1 / (RRF_K + rank)`.
pub const RRF_K: f64 = 60.0;

/// Job states in `embedding_jobs`.
pub const JOB_PENDING: &str = "pending";
pub const JOB_DONE: &str = "done";
pub const JOB_FAILED: &str = "failed";

const MAX_JOB_LIST: usize = 4096;

/// Minimum cosine similarity for a vector candidate (same floor as the
/// in-RAM `mm_index` dense channel): below this the vectors are unrelated and
/// the candidate is not a semantic hit at all.
const DENSE_MIN_SIM: f64 = 0.02;

/// One incremental on-device encode job (pending/done/failed).
#[derive(Clone, Debug, Serialize)]
pub struct EmbeddingJob {
    pub job_id: String,
    pub occurrence_id: String,
    pub encoder_id: String,
    pub state: String,
    pub attempts: i64,
    pub updated_at: i64,
}

/// One hybrid-search hit: the fused rank plus the channel ranks it came from.
/// `passage.locator` always resolves via [`NativeStore::resolve_locator`].
#[derive(Clone, Debug, Serialize)]
pub struct HybridHit {
    pub account_id: String,
    pub occurrence_id: String,
    pub passage: Passage,
    /// 1-based rank in the FTS5 lexical channel, `None` when absent.
    pub lexical_rank: Option<usize>,
    /// 1-based rank in the exact-cosine vector channel, `None` when absent.
    pub vector_rank: Option<usize>,
    /// Cosine similarity of the best vector candidate, when present.
    pub vector_score: Option<f64>,
    /// Deterministic RRF fusion score.
    pub rrf_score: f64,
}

// ---------------------------------------------------------------------------
// Deterministic occurrence chunking (VADR-018 / ING-598)
// ---------------------------------------------------------------------------

/// Target window size in bytes of one deterministic occurrence chunk.
pub const CHUNK_TARGET_BYTES: usize = 900;
/// Approximate overlap in bytes between consecutive chunks (the next start is
/// re-aligned forward to a UTF-8 char boundary, so the effective overlap is
/// `CHUNK_OVERLAP_BYTES` minus at most 3 bytes).
pub const CHUNK_OVERLAP_BYTES: usize = 150;
/// Hard cap on chunks per occurrence (bounds the per-mail encode work).
pub const MAX_OCCURRENCE_CHUNKS: usize = 64;
/// A boundary break is only accepted at least this far into the window, so a
/// pathological body (one huge word) hard-cuts at the target instead of
/// emitting tiny chunks.
const CHUNK_MIN_BYTES: usize = 64;

/// One deterministic text chunk of an occurrence's normalized body. The span
/// is an exact byte range into `blobs.body`, so `body[span_start..span_end] ==
/// text` always holds and a locator built from the span verifies verbatim.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OccurrenceChunk {
    pub chunk_index: u32,
    pub span_start: usize,
    pub span_end: usize,
    pub text: String,
}

/// The deterministic chunks of one reviewed, non-deleted occurrence.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct OccurrenceChunks {
    pub occurrence_id: String,
    pub subject: String,
    pub chunks: Vec<OccurrenceChunk>,
}

/// End offset of the chunk starting at `start` (a char boundary with
/// `start < body.len()`): at most [`CHUNK_TARGET_BYTES`] bytes ahead and never
/// past the end of `body`. When the window contains a paragraph (`\n\n`),
/// sentence (`.`, `!`, `?` followed by whitespace) or any other whitespace
/// boundary at least [`CHUNK_MIN_BYTES`] into the window, the latest such
/// boundary wins (each is an ASCII byte position, hence a char boundary);
/// otherwise the chunk is hard-cut at the target, backed off to the nearest
/// char boundary. Always returns `end > start`.
fn chunk_break(body: &str, start: usize) -> usize {
    let n = body.len();
    let mut max_end = (start + CHUNK_TARGET_BYTES).min(n);
    while !body.is_char_boundary(max_end) {
        max_end -= 1;
    }
    // `start` is a char boundary and CHUNK_TARGET_BYTES (900) exceeds the max
    // UTF-8 sequence length (4), so max_end > start always holds here.
    debug_assert!(max_end > start);
    let floor = (start + CHUNK_MIN_BYTES).min(max_end);
    let mut end = max_end;
    for (i, &b) in body.as_bytes()[start..max_end].iter().enumerate() {
        let p = start + i;
        if p >= floor && matches!(b, b' ' | b'\n' | b'\t' | b'\r' | 0x0B | 0x0C) {
            end = p;
        }
    }
    end
}

/// Split `body` into deterministic, UTF-8-boundary-safe chunks: windows of at
/// most [`CHUNK_TARGET_BYTES`] bytes with ~[`CHUNK_OVERLAP_BYTES`] overlap,
/// capped at [`MAX_OCCURRENCE_CHUNKS`] chunks. The last allowed chunk covers
/// the remaining tail exactly when it still fits inside
/// [`passages::WINDOW_CAP`]; a longer tail is truncated at the chunk cap
/// (documented limit). Pure function of `body`: identical input yields
/// identical chunks, with `chunk_index` sequential from 0.
fn chunk_body(body: &str) -> Vec<OccurrenceChunk> {
    let n = body.len();
    let mut chunks: Vec<OccurrenceChunk> = Vec::new();
    if n == 0 {
        return chunks;
    }
    let mut start = 0usize;
    while start < n && chunks.len() < MAX_OCCURRENCE_CHUNKS {
        let end = if chunks.len() == MAX_OCCURRENCE_CHUNKS - 1 && n - start <= passages::WINDOW_CAP
        {
            n
        } else {
            chunk_break(body, start)
        };
        chunks.push(OccurrenceChunk {
            chunk_index: chunks.len() as u32,
            span_start: start,
            span_end: end,
            text: body[start..end].to_string(),
        });
        if end >= n {
            break;
        }
        // Next window overlaps the current one by ~CHUNK_OVERLAP_BYTES,
        // re-aligned forward to the next UTF-8 char boundary. When the chunk
        // came out shorter than the overlap, skip the overlap entirely
        // (`next = end`) so coverage still advances; `next` is always
        // > `start`, so the loop always makes progress.
        let mut next = end.saturating_sub(CHUNK_OVERLAP_BYTES);
        if next <= start {
            next = end;
        }
        while next < n && !body.is_char_boundary(next) {
            next += 1;
        }
        if next >= n {
            break;
        }
        start = next;
    }
    chunks
}

/// Validate and L2-normalize a raw vector, failing closed on NaN/Inf, zero
/// norm, empty or over-cap dimension. Returns the normalized copy whose
/// little-endian f32 encoding is stored.
fn normalize_vector(vector: &[f32]) -> Result<Vec<f32>> {
    if vector.is_empty() {
        return Err(StoreError::InvalidInput("Vector must not be empty.".into()));
    }
    if vector.len() > MAX_EMBEDDING_DIM {
        return Err(StoreError::InvalidInput(format!(
            "Vector dim {} exceeds the cap {MAX_EMBEDDING_DIM}.",
            vector.len()
        )));
    }
    for x in vector {
        if !x.is_finite() {
            return Err(StoreError::InvalidInput(
                "Vector values must be finite (NaN/Inf rejected).".into(),
            ));
        }
    }
    let norm = vector
        .iter()
        .map(|x| (*x as f64) * (*x as f64))
        .sum::<f64>()
        .sqrt();
    if !norm.is_finite() || norm <= 0.0 {
        return Err(StoreError::InvalidInput("Degenerate zero vector.".into()));
    }
    let mut out = Vec::with_capacity(vector.len());
    for x in vector {
        let f = (*x as f64 / norm) as f32;
        if !f.is_finite() {
            return Err(StoreError::InvalidInput(
                "Normalized vector value overflowed f32.".into(),
            ));
        }
        out.push(f);
    }
    Ok(out)
}

/// Little-endian IEEE-754 f32 encoding of a normalized vector.
fn vector_to_le_bytes(v: &[f32]) -> Vec<u8> {
    let mut b = Vec::with_capacity(v.len() * 4);
    for x in v {
        b.extend_from_slice(&x.to_le_bytes());
    }
    b
}

/// Decode a stored little-endian f32 blob.
fn le_bytes_to_vector(b: &[u8]) -> Result<Vec<f32>> {
    if b.is_empty() || !b.len().is_multiple_of(4) {
        return Err(StoreError::Parse(
            "Stored vector blob length is not a positive multiple of 4.".into(),
        ));
    }
    Ok(b.as_chunks::<4>()
        .0
        .iter()
        .map(|c| f32::from_le_bytes(*c))
        .collect())
}

/// Exact cosine similarity of two unit vectors (a dot product).
fn cosine(a: &[f32], b: &[f32]) -> f64 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    a.iter().zip(b).map(|(x, y)| *x as f64 * *y as f64).sum()
}

/// Digit-bearing ("hard") query tokens: each must appear as the exact same
/// compound token in any returned passage window.
fn hard_tokens(query: &str) -> Vec<String> {
    passages::tokenize(query, passages::QUERY_CAP, passages::MAX_TERMS)
        .unwrap_or_default()
        .into_iter()
        .filter(|t| t.bytes().any(|b| b.is_ascii_digit()))
        .collect()
}

/// Does the window `[start, end)` of `body` contain every hard token as an
/// exact compound token (same edge-token handling as the window ranker)?
fn span_has_hard_tokens(body: &str, start: usize, end: usize, hard: &[String]) -> bool {
    if hard.is_empty() {
        return true;
    }
    let toks = passages::window_terms(body, start, end);
    let set: BTreeSet<&str> = toks.iter().map(String::as_str).collect();
    hard.iter().all(|h| set.contains(h.as_str()))
}

/// One ranked vector candidate before fusion.
struct VectorCand {
    occurrence_id: String,
    span: (usize, usize),
    score: f64,
    blob: String,
    body: String,
    projection: ProjectionId,
}

impl VectorCand {
    fn passage(&self) -> Passage {
        let (start, end) = self.span;
        Passage {
            source: self.blob.clone(),
            start,
            end,
            text: self.body[start..end].to_string(),
            locator: Locator {
                source: self.blob.clone(),
                projection: self.projection.clone(),
                start,
                end,
            },
        }
    }
}

impl NativeStore {
    /// Store one L2-normalized embedding chunk for a live occurrence, inside
    /// one transaction. The vector is validated (finite, non-zero, dim cap),
    /// L2-normalized, encoded as little-endian f32 bytes and stored encrypted
    /// in `occurrence_embeddings` together with the blob's current projection
    /// digest. The span must be a non-empty, in-body, UTF-8-boundary-aligned
    /// interval of at most [`passages::WINDOW_CAP`] bytes so the resulting
    /// locator always resolves; a matching `embedding_jobs` row is marked
    /// `done`. Every violation fails closed and leaves the store untouched.
    pub fn put_embedding(
        &mut self,
        occurrence_id: &str,
        chunk_index: u32,
        encoder_id: &str,
        span_start: usize,
        span_end: usize,
        vector: &[f32],
    ) -> Result<()> {
        if encoder_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "encoder_id must not be empty.".into(),
            ));
        }
        let v = normalize_vector(vector)?;
        let dim = v.len() as i64;
        let bytes = vector_to_le_bytes(&v);
        let tx = self.conn.transaction()?;
        let occ = tx
            .query_row(
                "SELECT blob_hash, deleted FROM occurrences WHERE occurrence_id = ?1",
                params![occurrence_id],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?;
        let Some((blob_hash, deleted)) = occ else {
            return Err(StoreError::InvalidInput("Unknown occurrence.".into()));
        };
        if deleted == 1 {
            return Err(StoreError::InvalidInput("Occurrence is deleted.".into()));
        }
        // Dimension consistency: all chunks of one (occurrence, encoder) share
        // one model space dim; a mismatch fails closed.
        let existing_dim: Option<i64> = tx
            .query_row(
                "SELECT dim FROM occurrence_embeddings
                 WHERE occurrence_id = ?1 AND encoder_id = ?2 LIMIT 1",
                params![occurrence_id, encoder_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(d) = existing_dim
            && d != dim
        {
            return Err(StoreError::InvalidInput(format!(
                "Dim mismatch: existing embeddings for this occurrence/encoder have dim {d}, got {dim}."
            )));
        }
        let (body, body_sha256): (String, String) = tx.query_row(
            "SELECT body, body_sha256 FROM blobs WHERE blob_hash = ?1",
            params![&blob_hash],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        if sha256_hex(body.as_bytes()) != body_sha256 {
            return Err(StoreError::Parse(
                "Stored blob projection digest mismatch.".into(),
            ));
        }
        // Span validation against the live blob body — fail closed.
        if span_start > span_end {
            return Err(StoreError::InvalidInput(
                "span_start must be <= span_end.".into(),
            ));
        }
        if span_start == span_end {
            return Err(StoreError::InvalidInput("Span must not be empty.".into()));
        }
        if span_end > body.len() {
            return Err(StoreError::InvalidInput(
                "span_end is past the end of the stored body.".into(),
            ));
        }
        if span_end - span_start > passages::WINDOW_CAP {
            return Err(StoreError::InvalidInput(format!(
                "Span exceeds the window cap {}.",
                passages::WINDOW_CAP
            )));
        }
        if !body.is_char_boundary(span_start) || !body.is_char_boundary(span_end) {
            return Err(StoreError::InvalidInput(
                "Span is not aligned to UTF-8 char boundaries.".into(),
            ));
        }
        tx.execute(
            "INSERT OR REPLACE INTO occurrence_embeddings
                (occurrence_id, chunk_index, encoder_id, dim, span_start, span_end,
                 body_sha256, vector, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                occurrence_id,
                chunk_index as i64,
                encoder_id,
                dim,
                span_start as i64,
                span_end as i64,
                &body_sha256,
                &bytes,
                now_unix()
            ],
        )?;
        tx.execute(
            "UPDATE embedding_jobs SET state = ?1, updated_at = ?2
             WHERE occurrence_id = ?3 AND encoder_id = ?4",
            params![JOB_DONE, now_unix(), occurrence_id, encoder_id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Enqueue a `pending` encode job for one live occurrence and encoder.
    /// Returns `true` when a new pending job was created (or a non-pending one
    /// was reset to pending), `false` when it was already pending. Fails
    /// closed on an unknown or deleted occurrence.
    pub fn enqueue_embedding_job(&mut self, occurrence_id: &str, encoder_id: &str) -> Result<bool> {
        if encoder_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "encoder_id must not be empty.".into(),
            ));
        }
        let tx = self.conn.transaction()?;
        let deleted: Option<i64> = tx
            .query_row(
                "SELECT deleted FROM occurrences WHERE occurrence_id = ?1",
                params![occurrence_id],
                |r| r.get(0),
            )
            .optional()?;
        match deleted {
            None => return Err(StoreError::InvalidInput("Unknown occurrence.".into())),
            Some(1) => {
                return Err(StoreError::InvalidInput("Occurrence is deleted.".into()));
            }
            Some(_) => {}
        }
        let job_id = format!(
            "job:{}",
            sha256_hex(
                format!("{occurrence_id}\u{1f}{encoder_id}\u{1f}{}", now_nanos()).as_bytes()
            )
        );
        let rows = tx.execute(
            "INSERT INTO embedding_jobs (job_id, occurrence_id, encoder_id, state, attempts, updated_at)
             VALUES (?1, ?2, ?3, ?4, 0, ?5)
             ON CONFLICT (occurrence_id, encoder_id) DO UPDATE SET
               state = ?4, attempts = 0, updated_at = ?5
             WHERE embedding_jobs.state <> ?4",
            params![&job_id, occurrence_id, encoder_id, JOB_PENDING, now_unix()],
        )?;
        tx.commit()?;
        Ok(rows == 1)
    }

    /// List up to `limit` pending encode jobs for `encoder_id`, restricted to
    /// live (`deleted = 0`), reviewed occurrences that do not yet have a
    /// current-projection embedding for that encoder.
    pub fn pending_embedding_jobs(
        &self,
        encoder_id: &str,
        limit: usize,
    ) -> Result<Vec<EmbeddingJob>> {
        let limit = limit.clamp(1, MAX_JOB_LIST) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT j.job_id, j.occurrence_id, j.encoder_id, j.state, j.attempts, j.updated_at
             FROM embedding_jobs j
             JOIN occurrences o ON o.occurrence_id = j.occurrence_id
             JOIN blobs b ON b.blob_hash = o.blob_hash
             WHERE j.encoder_id = ?1 AND j.state = ?2
               AND o.reviewed = 1 AND o.deleted = 0
               AND NOT EXISTS (
                   SELECT 1 FROM occurrence_embeddings e
                   WHERE e.occurrence_id = j.occurrence_id
                     AND e.encoder_id = j.encoder_id
                     AND e.body_sha256 = b.body_sha256)
             ORDER BY j.updated_at, j.job_id
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![encoder_id, JOB_PENDING, limit], |r| {
            Ok(EmbeddingJob {
                job_id: r.get(0)?,
                occurrence_id: r.get(1)?,
                encoder_id: r.get(2)?,
                state: r.get(3)?,
                attempts: r.get(4)?,
                updated_at: r.get(5)?,
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Total rows in `occurrence_embeddings` (verification helper).
    pub fn embedding_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM occurrence_embeddings", [], |r| {
                r.get::<_, i64>(0)
            })?)
    }

    /// Rows in `occurrence_embeddings` for one occurrence (verification helper).
    pub fn embedding_count_for(&self, occurrence_id: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT count(*) FROM occurrence_embeddings WHERE occurrence_id = ?1",
            params![occurrence_id],
            |r| r.get::<_, i64>(0),
        )?)
    }

    /// Total rows in `embedding_jobs` (verification helper).
    pub fn embedding_job_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM embedding_jobs", [], |r| {
                r.get::<_, i64>(0)
            })?)
    }

    /// Mark one encode job `failed` (the attempt is counted) — used when the
    /// host reports an encoder failure for a pending job. Returns whether a
    /// job row changed. `pending_embedding_jobs` only lists `pending` jobs, so
    /// a failed job stays out of the queue until explicitly re-enqueued.
    pub fn fail_embedding_job(&mut self, occurrence_id: &str, encoder_id: &str) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let rows = tx.execute(
            "UPDATE embedding_jobs SET state = ?1, attempts = attempts + 1, updated_at = ?2
             WHERE occurrence_id = ?3 AND encoder_id = ?4 AND state <> ?1",
            params![JOB_FAILED, now_unix(), occurrence_id, encoder_id],
        )?;
        tx.commit()?;
        Ok(rows == 1)
    }

    // -----------------------------------------------------------------------
    // Deterministic occurrence chunking + missing-job enqueue (VADR-018)
    // -----------------------------------------------------------------------

    /// Deterministically chunk one occurrence's normalized body for on-device
    /// embedding (VADR-018 / ING-598). **Fail closed:** an unknown, deleted or
    /// unreviewed occurrence is an `InvalidInput` error — unreviewed mail is
    /// never chunked or embedded. On success every chunk carries an exact byte
    /// span into `blobs.body` (`body[span_start..span_end] == chunk.text`), so
    /// the locator produced from a chunk verifies verbatim via
    /// [`NativeStore::resolve_locator`], and every span satisfies
    /// [`NativeStore::put_embedding`]'s constraints (non-empty, char-boundary
    /// aligned, within [`passages::WINDOW_CAP`]). An empty body yields zero
    /// chunks.
    pub fn chunk_occurrence_text(&self, occurrence_id: &str) -> Result<OccurrenceChunks> {
        let row = self
            .conn
            .query_row(
                "SELECT o.subject, o.reviewed, o.deleted, b.body
                 FROM occurrences o JOIN blobs b ON b.blob_hash = o.blob_hash
                 WHERE o.occurrence_id = ?1",
                params![occurrence_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, i64>(1)?,
                        r.get::<_, i64>(2)?,
                        r.get::<_, String>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((subject, reviewed, deleted, body)) = row else {
            return Err(StoreError::InvalidInput("Unknown occurrence.".into()));
        };
        if deleted == 1 {
            return Err(StoreError::InvalidInput("Occurrence is deleted.".into()));
        }
        if reviewed != 1 {
            return Err(StoreError::InvalidInput(
                "Occurrence is not reviewed; unreviewed mail is never chunked (VADR-018).".into(),
            ));
        }
        Ok(OccurrenceChunks {
            occurrence_id: occurrence_id.to_string(),
            subject,
            chunks: chunk_body(&body),
        })
    }

    /// Enqueue a `pending` encode job for every reviewed, non-deleted
    /// occurrence in `account_id` that lacks an up-to-date embedding for
    /// `encoder_id` (no `occurrence_embeddings` row whose `body_sha256` equals
    /// the occurrence blob's current projection digest — the same eligibility
    /// as [`NativeStore::pending_embedding_jobs`]). Returns the number of job
    /// rows this call transitioned into `pending` (newly inserted rows plus
    /// `done`/`failed` rows reset because the embedding is missing); an
    /// occurrence whose job is already `pending` is not re-counted, so the
    /// call is idempotent. Runs in one transaction; after a body change the
    /// ingest path has already purged stale vectors, and this call (re-)arms
    /// the queue for any encoder that is now missing.
    pub fn enqueue_missing_embeddings(
        &mut self,
        account_id: &str,
        encoder_id: &str,
    ) -> Result<usize> {
        if account_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "account_id must not be empty.".into(),
            ));
        }
        if encoder_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "encoder_id must not be empty.".into(),
            ));
        }
        let tx = self.conn.transaction()?;
        let ids: Vec<String> = {
            let mut stmt = tx.prepare(
                "SELECT o.occurrence_id
                 FROM occurrences o
                 JOIN blobs b ON b.blob_hash = o.blob_hash
                 WHERE o.account_id = ?1 AND o.reviewed = 1 AND o.deleted = 0
                   AND NOT EXISTS (
                       SELECT 1 FROM occurrence_embeddings e
                       WHERE e.occurrence_id = o.occurrence_id
                         AND e.encoder_id = ?2
                         AND e.body_sha256 = b.body_sha256)
                 ORDER BY o.occurrence_id",
            )?;
            stmt.query_map(params![account_id, encoder_id], |r| r.get(0))?
                .collect::<std::result::Result<_, _>>()?
        };
        let mut enqueued = 0usize;
        for occ in &ids {
            let job_id = format!(
                "job:{}",
                sha256_hex(
                    format!(
                        "{occ}\u{1f}{encoder_id}\u{1f}{}\u{1f}{}",
                        now_unix(),
                        now_nanos()
                    )
                    .as_bytes()
                )
            );
            let rows = tx.execute(
                "INSERT INTO embedding_jobs (job_id, occurrence_id, encoder_id, state, attempts, updated_at)
                 VALUES (?1, ?2, ?3, ?4, 0, ?5)
                 ON CONFLICT (occurrence_id, encoder_id) DO UPDATE SET
                   state = ?4, attempts = 0, updated_at = ?5
                 WHERE embedding_jobs.state <> ?4",
                params![&job_id, occ, encoder_id, JOB_PENDING, now_unix()],
            )?;
            enqueued += rows;
        }
        tx.commit()?;
        Ok(enqueued)
    }

    /// Exact-cosine vector candidates over eligible persisted embeddings:
    /// strictly scoped to `account_id`, `reviewed = 1`, `deleted = 0`, the
    /// requested encoder, the query vector's dim, and
    /// `occurrence_embeddings.body_sha256 == blobs.body_sha256` (current
    /// projection only). Ranked by cosine descending, then occurrence/chunk.
    ///
    /// Bodies are loaded lazily, only for the candidates that survive ranking
    /// (and the hard-token filter), so a scan over all of an account's
    /// embeddings costs one small row each instead of pulling every body
    /// string into memory.
    fn vector_candidates(
        &self,
        account_id: &str,
        encoder_id: &str,
        q: &[f32],
        pool: usize,
        hard: &[String],
    ) -> Result<Vec<VectorCand>> {
        let dim = q.len() as i64;
        let mut stmt = self.conn.prepare(
            "SELECT e.occurrence_id, e.chunk_index, e.span_start, e.span_end, e.vector,
                    o.blob_hash, b.projection_version, b.body_part, b.body_sha256
             FROM occurrence_embeddings e
             JOIN occurrences o ON o.occurrence_id = e.occurrence_id
             JOIN blobs b ON b.blob_hash = o.blob_hash
             WHERE o.account_id = ?1 AND o.reviewed = 1 AND o.deleted = 0
               AND e.encoder_id = ?2 AND e.dim = ?3 AND e.body_sha256 = b.body_sha256",
        )?;
        let rows = stmt.query_map(params![account_id, encoder_id, dim], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Vec<u8>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
            ))
        })?;
        // Phase 1: score every eligible row (vector blobs only, no bodies).
        struct Scored {
            score: f64,
            occurrence_id: String,
            chunk_index: i64,
            span: (usize, usize),
            blob: String,
            version: u8,
            part: String,
            digest: String,
        }
        let mut scored: Vec<Scored> = Vec::new();
        for row in rows {
            let (occ, chunk, s, e, blob_bytes, blob, pv, part, digest) = row?;
            let stored = le_bytes_to_vector(&blob_bytes)?;
            if stored.len() != q.len() {
                continue;
            }
            let score = cosine(q, &stored);
            if !score.is_finite() || score < DENSE_MIN_SIM {
                continue;
            }
            scored.push(Scored {
                score,
                occurrence_id: occ,
                chunk_index: chunk,
                span: (s as usize, e as usize),
                blob,
                version: pv as u8,
                part,
                digest,
            });
        }
        scored.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then(a.occurrence_id.cmp(&b.occurrence_id))
                .then(a.chunk_index.cmp(&b.chunk_index))
        });
        // Phase 2: load bodies only for a bounded probe window of the best
        // candidates (one batched `IN (...)` query per 500 blobs), then keep
        // the top `pool` candidates that also pass the hard-token safety
        // filter. Dropping a candidate is fail-closed (safety), and the probe
        // window only bounds recall beyond `pool * 8` semantic near-ties.
        let probe = pool.saturating_mul(8).min(scored.len());
        let mut bodies: BTreeMap<String, String> = BTreeMap::new();
        if probe > 0 {
            let mut seen: BTreeSet<&str> = BTreeSet::new();
            let unique: Vec<&str> = scored[..probe]
                .iter()
                .map(|s| s.blob.as_str())
                .filter(|b| seen.insert(*b))
                .collect();
            for group in unique.chunks(500) {
                let placeholders = group.iter().map(|_| "?").collect::<Vec<_>>().join(",");
                let sql = format!(
                    "SELECT blob_hash, body FROM blobs WHERE blob_hash IN ({placeholders})"
                );
                let mut stmt = self.conn.prepare(&sql)?;
                let params: Vec<&dyn rusqlite::types::ToSql> = group
                    .iter()
                    .map(|b| b as &dyn rusqlite::types::ToSql)
                    .collect();
                let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })?;
                for row in rows {
                    let (hash, body) = row?;
                    bodies.insert(hash, body);
                }
            }
        }
        let mut cands: Vec<VectorCand> = Vec::new();
        for s in scored {
            if cands.len() >= pool {
                break;
            }
            let Some(body) = bodies.get(&s.blob).cloned() else {
                continue;
            };
            if !span_has_hard_tokens(&body, s.span.0, s.span.1, hard) {
                continue;
            }
            cands.push(VectorCand {
                occurrence_id: s.occurrence_id,
                span: s.span,
                score: s.score,
                projection: ProjectionId {
                    version: s.version,
                    source: s.blob.clone(),
                    part: s.part,
                    digest: s.digest,
                },
                blob: s.blob,
                body,
            });
        }
        Ok(cands)
    }

    /// Pure vector search over eligible persisted embeddings for one account
    /// (same scoping as [`NativeStore::search_hybrid`]; no lexical channel, no
    /// query text, so no hard-token filter). The query vector is validated
    /// fail-closed (finite, non-zero) and L2-normalized before use.
    pub fn search_vectors(
        &self,
        account_id: &str,
        encoder_id: &str,
        query_vec: &[f32],
        limit: usize,
    ) -> Result<Vec<HybridHit>> {
        let limit = if limit == 0 {
            passages::MAX_RESULTS
        } else {
            limit
        };
        if account_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "account_id must not be empty.".into(),
            ));
        }
        if encoder_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "encoder_id must not be empty.".into(),
            ));
        }
        let q = normalize_vector(query_vec)?;
        let pool = limit.saturating_mul(4).clamp(8, 64);
        let cands = self.vector_candidates(account_id, encoder_id, &q, pool, &[])?;
        Ok(cands
            .into_iter()
            .enumerate()
            .map(|(i, c)| {
                let rank = i + 1;
                HybridHit {
                    account_id: account_id.to_string(),
                    occurrence_id: c.occurrence_id.clone(),
                    passage: c.passage(),
                    lexical_rank: None,
                    vector_rank: Some(rank),
                    vector_score: Some(c.score),
                    rrf_score: 1.0 / (RRF_K + rank as f64),
                }
            })
            .take(limit)
            .collect())
    }

    /// Hybrid retrieval for one account: FTS5 lexical retrieval (the same
    /// exact-span window ranker as [`NativeStore::search_passages`]) fused with
    /// exact cosine similarity over eligible persisted vectors via
    /// deterministic RRF (`1 / (RRF_K + rank)`, `k = 60`).
    ///
    /// - Scoped strictly to `account_id`, `reviewed = 1`, `deleted = 0` and
    ///   current `body_sha256 == blobs.body_sha256`.
    /// - `query_vec == None`, or no eligible embeddings for `encoder_id`,
    ///   degrades gracefully to pure FTS5 (`vector_rank`/`vector_score` are
    ///   `None`).
    /// - `query_vec == Some(v)` is validated fail-closed (finite, non-zero,
    ///   L2-normalized) and enables zero-lexical-overlap semantic retrieval
    ///   when the query has no digit-bearing hard token.
    /// - **Hard-token safety:** when the query contains a digit-bearing
    ///   compound identifier, vector hits whose span lacks the exact token are
    ///   dropped — semantic similarity never pulls in wrong-ID evidence.
    /// - Every hit's `passage.locator` resolves via
    ///   [`NativeStore::resolve_locator`].
    ///
    /// `limit == 0` selects the default bound.
    pub fn search_hybrid(
        &self,
        account_id: &str,
        query: &str,
        encoder_id: &str,
        query_vec: Option<&[f32]>,
        limit: usize,
    ) -> Result<Vec<HybridHit>> {
        let limit = if limit == 0 {
            passages::MAX_RESULTS
        } else {
            limit
        };
        if account_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "account_id must not be empty.".into(),
            ));
        }
        if encoder_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "encoder_id must not be empty.".into(),
            ));
        }
        // Lexical channel: same ranker as search_passages, over a wider pool
        // so RRF sees the candidates the lexical ranker produced.
        let pool = limit.saturating_mul(4).clamp(8, 64);
        let lexical_hits = self.search_passages(account_id, query, pool)?;
        let mut lexical: BTreeMap<String, (usize, Passage)> = BTreeMap::new();
        for (i, h) in lexical_hits.into_iter().enumerate() {
            lexical.insert(h.occurrence_id, (i + 1, h.passage));
        }

        // Vector channel (validated fail-closed when present). Candidates are
        // rank-ordered, so the first sighting of an occurrence is its best.
        let mut vector: BTreeMap<String, (usize, VectorCand)> = BTreeMap::new();
        if let Some(qv) = query_vec {
            let q = normalize_vector(qv)?;
            let hard = hard_tokens(query);
            let cands = self.vector_candidates(account_id, encoder_id, &q, pool, &hard)?;
            for (i, c) in cands.into_iter().enumerate() {
                vector.entry(c.occurrence_id.clone()).or_insert((i + 1, c));
            }
        }

        // Deterministic RRF fusion over the union of channels, keyed by
        // occurrence. The lexical passage keeps the passage slot when both
        // channels hit (it is the window the ranker chose); otherwise the
        // vector chunk's span is used.
        let mut fused: BTreeMap<String, HybridHit> = BTreeMap::new();
        for (occ, (rank, passage)) in &lexical {
            fused.insert(
                occ.clone(),
                HybridHit {
                    account_id: account_id.to_string(),
                    occurrence_id: occ.clone(),
                    passage: passage.clone(),
                    lexical_rank: Some(*rank),
                    vector_rank: None,
                    vector_score: None,
                    rrf_score: 1.0 / (RRF_K + *rank as f64),
                },
            );
        }
        for (occ, (rank, cand)) in &vector {
            let entry = fused.entry(occ.clone()).or_insert_with(|| HybridHit {
                account_id: account_id.to_string(),
                occurrence_id: occ.clone(),
                passage: cand.passage(),
                lexical_rank: None,
                vector_rank: None,
                vector_score: None,
                rrf_score: 0.0,
            });
            entry.rrf_score += 1.0 / (RRF_K + *rank as f64);
            entry.vector_rank = Some(*rank);
            entry.vector_score = Some(cand.score);
            if entry.lexical_rank.is_none() {
                entry.passage = cand.passage();
            }
        }
        let mut hits: Vec<HybridHit> = fused.into_values().collect();
        hits.sort_by(|a, b| {
            b.rrf_score
                .total_cmp(&a.rrf_score)
                .then(a.occurrence_id.cmp(&b.occurrence_id))
        });
        hits.truncate(limit);
        Ok(hits)
    }
}

// ---------------------------------------------------------------------------
// Unit tests (all mail synthetic)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::occurrence_id_for;
    use std::path::PathBuf;

    struct TempStore {
        dir: PathBuf,
    }

    impl TempStore {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vestrum-vectors-test-{}-{name}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempStore { dir }
        }
        fn open(&self) -> NativeStore {
            NativeStore::open(&self.dir.join("store.db"), "test-passphrase-vectors").unwrap()
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn mail(mid: &str, subject: &str, body: &str) -> Vec<u8> {
        format!(
            "From: Desk <desk@example.test>\nMessage-ID: <{mid}@example.test>\nSubject: {subject}\nDate: Mon, 05 Jan 2026 10:00:00 +0000\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
        )
        .into_bytes()
    }

    /// Deterministic finite non-zero 256-dim vector (the store never computes
    /// embeddings — tests synthesize them).
    fn vec256(seed: usize) -> Vec<f32> {
        (0..256)
            .map(|i| (((i + seed) % 11) as f32 - 5.0) / 8.0)
            .collect()
    }

    fn blob_body(store: &NativeStore, occurrence_id: &str) -> String {
        store
            .conn
            .query_row(
                "SELECT b.body FROM blobs b JOIN occurrences o ON o.blob_hash = b.blob_hash
                 WHERE o.occurrence_id = ?1",
                params![occurrence_id],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn blob_projection(store: &NativeStore, occurrence_id: &str) -> (String, ProjectionId) {
        store
            .conn
            .query_row(
                "SELECT b.blob_hash, b.projection_version, b.body_part, b.body_sha256
                 FROM blobs b JOIN occurrences o ON o.blob_hash = b.blob_hash
                 WHERE o.occurrence_id = ?1",
                params![occurrence_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        ProjectionId {
                            version: r.get::<_, i64>(1)? as u8,
                            source: r.get::<_, String>(0)?,
                            part: r.get::<_, String>(2)?,
                            digest: r.get::<_, String>(3)?,
                        },
                    ))
                },
            )
            .unwrap()
    }

    /// Assert the structural invariants every chunk list must satisfy.
    fn assert_chunk_invariants(body: &str, chunks: &[OccurrenceChunk]) {
        let n = body.len();
        assert!(!chunks.is_empty());
        for (i, c) in chunks.iter().enumerate() {
            assert_eq!(c.chunk_index as usize, i);
            assert!(c.span_start < c.span_end, "chunk {i} must be non-empty");
            assert!(c.span_end <= n, "chunk {i} past end of body");
            assert!(
                c.span_end - c.span_start <= passages::WINDOW_CAP,
                "chunk {i} exceeds the locator window cap"
            );
            assert!(body.is_char_boundary(c.span_start));
            assert!(body.is_char_boundary(c.span_end));
            assert_eq!(&body[c.span_start..c.span_end], c.text, "chunk {i} text");
        }
        assert_eq!(chunks[0].span_start, 0);
        // Deterministic overlap: each next start is at or before the previous
        // end, at most CHUNK_OVERLAP_BYTES (+3 for boundary re-alignment)
        // behind it, and starts strictly increase.
        for w in chunks.windows(2) {
            let (a, b) = (&w[0], &w[1]);
            assert!(b.span_start > a.span_start, "starts must strictly increase");
            if a.span_end < n {
                assert!(
                    b.span_start <= a.span_end,
                    "expected overlap or a clean cut"
                );
                assert!(
                    a.span_end - b.span_start <= CHUNK_OVERLAP_BYTES + 3,
                    "overlap larger than expected"
                );
            }
        }
    }

    #[test]
    fn chunk_body_utf8_safe_exact_and_deterministic() {
        // Multibyte Dutch/accented text plus astral emoji: spans must land on
        // char boundaries and slice back to exactly the chunk text.
        let mut body = String::new();
        for i in 0..120 {
            body.push_str(&format!(
                "Regel {i} met äccénten, naïve café, — dash, en emoji 🎉🚀 plus frühen über.  "
            ));
        }
        assert!(body.len() > 5000);
        let chunks = chunk_body(&body);
        assert!(chunks.len() > 1);
        assert_chunk_invariants(&body, &chunks);
        // Full coverage: the last chunk reaches the end of the body.
        assert_eq!(chunks.last().unwrap().span_end, body.len());
        // Windows stay at the ~900-byte target (never above it here because
        // the 64-chunk cap is not hit).
        for c in &chunks {
            assert!(c.span_end - c.span_start <= CHUNK_TARGET_BYTES);
        }
        // Pure function: identical input, identical output.
        assert_eq!(chunks, chunk_body(&body));
    }

    #[test]
    fn chunk_body_prefers_latest_boundary_and_overlaps() {
        let para = "alpha beta gamma.\n\n";
        let body = para.repeat(200); // ~4800 bytes, paragraph breaks every 24
        let chunks = chunk_body(&body);
        assert_chunk_invariants(&body, &chunks);
        assert_eq!(chunks.last().unwrap().span_end, body.len());
        // With dense whitespace the chosen break is the latest one inside the
        // window, so windows come out close to the target size.
        assert!(chunks[0].span_end >= CHUNK_TARGET_BYTES - 32);
    }

    #[test]
    fn chunk_body_hard_cuts_one_huge_word() {
        // No whitespace inside the window: hard cut at the (boundary-aligned)
        // target instead of degenerate tiny chunks.
        let body = format!("x {}{}", "y".repeat(5000), " tail");
        let chunks = chunk_body(&body);
        assert_chunk_invariants(&body, &chunks);
        assert!(chunks.len() >= 5);
        assert_eq!(chunks.last().unwrap().span_end, body.len());
        assert_eq!(
            chunks[0].span_end - chunks[0].span_start,
            CHUNK_TARGET_BYTES
        );
        for c in &chunks {
            assert!(c.span_end - c.span_start <= CHUNK_TARGET_BYTES);
        }
    }

    #[test]
    fn chunk_body_caps_at_max_chunks() {
        let body = "word ".repeat(60_000); // ~300 KB
        let chunks = chunk_body(&body);
        assert_eq!(chunks.len(), MAX_OCCURRENCE_CHUNKS);
        assert_chunk_invariants(&body, &chunks);
    }

    #[test]
    fn chunk_body_short_and_empty_bodies() {
        assert!(chunk_body("").is_empty());
        let one = chunk_body("hello world");
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].span_start, 0);
        assert_eq!(one[0].span_end, 11);
        assert_eq!(one[0].text, "hello world");
    }

    #[test]
    fn chunk_occurrence_text_fail_closed_eligibility() {
        let t = TempStore::new("eligibility");
        let mut store = t.open();
        let occ = occurrence_id_for("acct", "m1");
        store
            .ingest_eml("acct", "m1", &mail("m1", "Onderwerp", "Body one."), false)
            .unwrap();
        // Unreviewed mail is never chunked — fail closed.
        let err = store.chunk_occurrence_text(&occ).unwrap_err();
        assert!(matches!(err, StoreError::InvalidInput(_)), "got {err:?}");
        // Unknown occurrence fails closed too.
        assert!(matches!(
            store.chunk_occurrence_text("occ:nope").unwrap_err(),
            StoreError::InvalidInput(_)
        ));
        // After review the chunks match the live blob body verbatim.
        assert!(store.set_reviewed(&occ, true).unwrap());
        let got = store.chunk_occurrence_text(&occ).unwrap();
        assert_eq!(got.occurrence_id, occ);
        assert_eq!(got.subject, "Onderwerp");
        let body = blob_body(&store, &occ);
        assert_eq!(got.chunks.len(), 1);
        assert_eq!(
            &body[got.chunks[0].span_start..got.chunks[0].span_end],
            got.chunks[0].text
        );
        // Deleted occurrences fail closed.
        store.delete_occurrence(&occ).unwrap();
        assert!(matches!(
            store.chunk_occurrence_text(&occ).unwrap_err(),
            StoreError::InvalidInput(_)
        ));
    }

    #[test]
    fn chunk_occurrence_text_spans_resolve_verbatim() {
        let t = TempStore::new("resolve");
        let mut store = t.open();
        let mut body = String::new();
        for i in 0..400 {
            body.push_str(&format!("Zin nummer {i} metueller tekst enCIAL 🎉. "));
        }
        let occ = occurrence_id_for("acct", "big1");
        store
            .ingest_eml("acct", "big1", &mail("big1", "Groot bericht", &body), true)
            .unwrap();
        let got = store.chunk_occurrence_text(&occ).unwrap();
        assert!(got.chunks.len() > 1);
        let stored = blob_body(&store, &occ);
        assert_chunk_invariants(&stored, &got.chunks);
        let (blob_hash, projection) = blob_projection(&store, &occ);
        for c in &got.chunks {
            // The exact span is the blob slice...
            assert_eq!(&stored[c.span_start..c.span_end], c.text);
            // ...and resolves through the versioned locator verbatim.
            let loc = Locator {
                source: blob_hash.clone(),
                projection: projection.clone(),
                start: c.span_start,
                end: c.span_end,
            };
            let resolved = store.resolve_locator(&occ, &loc).unwrap();
            assert_eq!(resolved.span.text, c.text);
        }
    }

    #[test]
    fn enqueue_missing_embeddings_scoping_and_idempotency() {
        let t = TempStore::new("enqueue");
        let mut store = t.open();
        let enc = "embeddinggemma-2-text-270m@256d";
        for i in 0..3 {
            store
                .ingest_eml(
                    "acct",
                    &format!("e{i}"),
                    &mail(&format!("e{i}"), "s", "body"),
                    true,
                )
                .unwrap();
        }
        // Unreviewed and other-account occurrences are excluded.
        store
            .ingest_eml("acct", "unrev", &mail("unrev", "s", "body"), false)
            .unwrap();
        store
            .ingest_eml("other", "o1", &mail("o1", "s", "body"), true)
            .unwrap();
        assert_eq!(store.enqueue_missing_embeddings("acct", enc).unwrap(), 3);
        // Idempotent: second call enqueues nothing new.
        assert_eq!(store.enqueue_missing_embeddings("acct", enc).unwrap(), 0);
        assert_eq!(store.pending_embedding_jobs(enc, 100).unwrap().len(), 3);
        // Empty identifiers fail closed.
        assert!(matches!(
            store.enqueue_missing_embeddings("", enc).unwrap_err(),
            StoreError::InvalidInput(_)
        ));
        assert!(matches!(
            store.enqueue_missing_embeddings("acct", "").unwrap_err(),
            StoreError::InvalidInput(_)
        ));
        // Once an occurrence has an up-to-date embedding it is no longer
        // eligible, but the still-pending others are not re-counted.
        let occ0 = occurrence_id_for("acct", "e0");
        let body = blob_body(&store, &occ0);
        store
            .put_embedding(&occ0, 0, enc, 0, body.len(), &vec256(1))
            .unwrap();
        assert_eq!(store.enqueue_missing_embeddings("acct", enc).unwrap(), 0);
        assert_eq!(store.pending_embedding_jobs(enc, 100).unwrap().len(), 2);
        // A different encoder is a different model space: every occurrence
        // lacks up-to-date embeddings for it, so all are (re-)enqueued.
        let enc2 = "embeddinggemma-2-text-270m@512d";
        assert_eq!(store.enqueue_missing_embeddings("acct", enc2).unwrap(), 3);
    }

    #[test]
    fn enqueue_missing_embeddings_reenqueue_after_body_change() {
        let t = TempStore::new("reenqueue");
        let mut store = t.open();
        let enc = "embeddinggemma-2-text-270m@256d";
        let occ = occurrence_id_for("acct", "r1");
        store
            .ingest_eml(
                "acct",
                "r1",
                &mail("r1", "s", "eerste versie van de body"),
                true,
            )
            .unwrap();
        assert_eq!(store.enqueue_missing_embeddings("acct", enc).unwrap(), 1);
        let body = blob_body(&store, &occ);
        store
            .put_embedding(&occ, 0, enc, 0, body.len(), &vec256(2))
            .unwrap();
        assert_eq!(store.enqueue_missing_embeddings("acct", enc).unwrap(), 0);
        // Re-ingest changed bytes under the same external id: the ingest path
        // purges the stale vectors in the same transaction.
        let out = store
            .ingest_eml(
                "acct",
                "r1",
                &mail("r1", "s", "tweede versie van de body, anders"),
                true,
            )
            .unwrap();
        assert_eq!(out.embeddings_purged, 1);
        assert!(out.embedding_jobs_enqueued >= 1);
        // The occurrence lacks an up-to-date embedding again and is queued.
        assert!(
            store
                .pending_embedding_jobs(enc, 100)
                .unwrap()
                .iter()
                .any(|j| j.occurrence_id == occ)
        );
        // A failed job for a now-missing embedding is re-enqueued by this op.
        assert!(store.fail_embedding_job(&occ, enc).unwrap());
        assert_eq!(store.enqueue_missing_embeddings("acct", enc).unwrap(), 1);
        assert_eq!(store.enqueue_missing_embeddings("acct", enc).unwrap(), 0);
        // Storing the fresh embedding makes it up-to-date again.
        let body2 = blob_body(&store, &occ);
        store
            .put_embedding(&occ, 0, enc, 0, body2.len(), &vec256(3))
            .unwrap();
        assert_eq!(store.enqueue_missing_embeddings("acct", enc).unwrap(), 0);
        assert!(
            !store
                .pending_embedding_jobs(enc, 100)
                .unwrap()
                .iter()
                .any(|j| j.occurrence_id == occ)
        );
    }

    #[test]
    fn chunked_spans_are_put_embedding_compatible() {
        // Every chunk the chunker emits must be accepted by put_embedding
        // (span non-empty, in-body, boundary-aligned, within the window cap).
        let t = TempStore::new("put-compat");
        let mut store = t.open();
        let enc = "embeddinggemma-2-text-270m@256d";
        let mut body = String::new();
        for i in 0..300 {
            body.push_str(&format!(
                "Afdeling {i}: rapport met cijfers 7741 en emoji 🚀. "
            ));
        }
        let occ = occurrence_id_for("acct", "c1");
        store
            .ingest_eml("acct", "c1", &mail("c1", "Rapport", &body), true)
            .unwrap();
        let got = store.chunk_occurrence_text(&occ).unwrap();
        assert!(got.chunks.len() > 1);
        for c in &got.chunks {
            store
                .put_embedding(
                    &occ,
                    c.chunk_index,
                    enc,
                    c.span_start,
                    c.span_end,
                    &vec256(9),
                )
                .unwrap();
        }
        assert_eq!(
            store.embedding_count_for(&occ).unwrap(),
            got.chunks.len() as i64
        );
        // And the hybrid vector channel sees the chunks.
        let hits = store.search_vectors("acct", enc, &vec256(9), 8).unwrap();
        assert!(!hits.is_empty());
    }
}
