//! Durable user corrections (docs/HANDOFF.md generalization item #6,
//! principle P11): independent, portable correction events targeting an
//! occurrence/field. Corrections are user authority, not derived state —
//! rebuilding the FTS5/projection indexes preserves them, and deleting the
//! underlying occurrence explicitly marks them `orphaned` (surfacing the
//! orphaned scope) instead of silently deleting them or fabricating
//! authority.
use super::{NativeStore, Result, StoreError, now_nanos, now_unix};
use crate::locator::sha256_hex;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct Correction {
    pub correction_id: String,
    pub occurrence_id: String,
    pub field: String,
    pub corrected_value: String,
    pub note: Option<String>,
    pub created_at: i64,
    /// Explicitly set when the underlying occurrence was deleted: the
    /// correction survives and its orphaned scope is surfaced, never
    /// silently dropped.
    pub orphaned: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct RebuildStats {
    pub fts_rows_rebuilt: i64,
    pub corrections_preserved: i64,
    /// `occurrence_embeddings` rows purged because their `body_sha256`
    /// disagrees with the blob's current projection, or their occurrence is
    /// gone/deleted (derived state only — never user authority).
    pub embeddings_purged: i64,
    /// `embedding_jobs` rows purged because their occurrence is gone/deleted.
    pub embedding_jobs_purged: i64,
}

fn correction_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<Correction> {
    Ok(Correction {
        correction_id: r.get(0)?,
        occurrence_id: r.get(1)?,
        field: r.get(2)?,
        corrected_value: r.get(3)?,
        note: r.get(4)?,
        created_at: r.get(5)?,
        orphaned: r.get::<_, i64>(6)? == 1,
    })
}

impl NativeStore {
    /// Record a user correction against one live occurrence. Fails closed on
    /// an unknown or deleted occurrence — a deleted occurrence's scope is
    /// orphaned, not correctable.
    pub fn add_correction(
        &mut self,
        occurrence_id: &str,
        field: &str,
        corrected_value: &str,
        note: Option<&str>,
    ) -> Result<Correction> {
        if field.trim().is_empty() {
            return Err(StoreError::InvalidInput(
                "Correction field must not be empty.".into(),
            ));
        }
        if corrected_value.is_empty() {
            return Err(StoreError::InvalidInput(
                "Corrected value must not be empty.".into(),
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
                return Err(StoreError::InvalidInput(
                    "Occurrence is deleted; its corrections are orphaned.".into(),
                ));
            }
            Some(_) => {}
        }
        let created_at = now_unix();
        let correction_id = format!(
            "cor:{}",
            sha256_hex(
                format!(
                    "{occurrence_id}\u{1f}{field}\u{1f}{corrected_value}\u{1f}{}\u{1f}{created_at}\u{1f}{}",
                    note.unwrap_or(""),
                    now_nanos()
                )
                .as_bytes()
            )
        );
        tx.execute(
            "INSERT INTO corrections
                (correction_id, occurrence_id, field, corrected_value, note, created_at, orphaned)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0)",
            params![
                &correction_id,
                occurrence_id,
                field,
                corrected_value,
                note,
                created_at
            ],
        )?;
        tx.commit()?;
        Ok(Correction {
            correction_id,
            occurrence_id: occurrence_id.into(),
            field: field.into(),
            corrected_value: corrected_value.into(),
            note: note.map(str::to_string),
            created_at,
            orphaned: false,
        })
    }

    pub fn corrections_for(&self, occurrence_id: &str) -> Result<Vec<Correction>> {
        let mut stmt = self.conn.prepare(
            "SELECT correction_id, occurrence_id, field, corrected_value, note, created_at, orphaned
             FROM corrections WHERE occurrence_id = ?1
             ORDER BY created_at, correction_id",
        )?;
        let rows = stmt.query_map(params![occurrence_id], correction_from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    pub fn all_corrections(&self) -> Result<Vec<Correction>> {
        let mut stmt = self.conn.prepare(
            "SELECT correction_id, occurrence_id, field, corrected_value, note, created_at, orphaned
             FROM corrections
             ORDER BY created_at, correction_id",
        )?;
        let rows = stmt.query_map([], correction_from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Rebuild every derived index (the FTS5 table) from the canonical
    /// blobs/occurrences, and purge derived embeddings whose `body_sha256`
    /// disagrees with the blob's current projection (or whose occurrence is
    /// gone/deleted) plus their encode jobs. User corrections are authority,
    /// not derived state: this never touches the corrections table, so
    /// corrections — including their orphaned marks — survive a rebuild
    /// exactly.
    pub fn rebuild_derived(&mut self) -> Result<RebuildStats> {
        let tx = self.conn.transaction()?;
        tx.execute("DELETE FROM mail_fts", [])?;
        let rows: Vec<(i64, String, String, String, String)> = {
            let mut stmt = tx.prepare(
                "SELECT o.rowid, o.occurrence_id, o.subject, o.sender, b.body
                 FROM occurrences o JOIN blobs b ON b.blob_hash = o.blob_hash
                 WHERE o.reviewed = 1 AND o.deleted = 0
                 ORDER BY o.occurrence_id",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        let mut rebuilt = 0i64;
        for (rowid, occ, subject, sender, body) in rows {
            tx.execute(
                "INSERT INTO mail_fts (rowid, occurrence_id, subject, sender, body)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![rowid, occ, subject, sender, body],
            )?;
            rebuilt += 1;
        }
        // Purge derived embeddings that no longer describe the current
        // projection (stale content updates) or whose occurrence is gone or
        // deleted — the same zero-leak invariant as delete_occurrence.
        let embeddings_purged = tx.execute(
            "DELETE FROM occurrence_embeddings WHERE occurrence_id IN (
                 SELECT e.occurrence_id FROM occurrence_embeddings e
                 LEFT JOIN occurrences o ON o.occurrence_id = e.occurrence_id
                 LEFT JOIN blobs b ON b.blob_hash = o.blob_hash
                 WHERE o.occurrence_id IS NULL OR o.deleted = 1
                    OR b.blob_hash IS NULL OR e.body_sha256 != b.body_sha256)",
            [],
        )? as i64;
        let embedding_jobs_purged = tx.execute(
            "DELETE FROM embedding_jobs WHERE occurrence_id IN (
                 SELECT j.occurrence_id FROM embedding_jobs j
                 LEFT JOIN occurrences o ON o.occurrence_id = j.occurrence_id
                 WHERE o.occurrence_id IS NULL OR o.deleted = 1)",
            [],
        )? as i64;
        let corrections: i64 = tx.query_row("SELECT count(*) FROM corrections", [], |r| {
            r.get::<_, i64>(0)
        })?;
        tx.commit()?;
        Ok(RebuildStats {
            fts_rows_rebuilt: rebuilt,
            corrections_preserved: corrections,
            embeddings_purged,
            embedding_jobs_purged,
        })
    }
}
