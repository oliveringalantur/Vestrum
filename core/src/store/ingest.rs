//! Ingestion, review and deletion of source occurrences over shared blobs.
//!
//! Every mutation runs in one explicit transaction that also synchronizes
//! the FTS5 index, so a crash can never leave the lexical index disagreeing
//! with the canonical tables.
use super::{NativeStore, Result, StoreError, now_unix};
use crate::locator::sha256_hex;
use crate::source::Source;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use rusqlite::{OptionalExtension, Transaction, params};

/// Stable occurrence identity for an (account, external_id) pair. Derived
/// deterministically so corrections and locators keep a stable target across
/// restarts and re-ingestion.
pub fn occurrence_id_for(account_id: &str, external_id: &str) -> String {
    format!(
        "occ:{}",
        sha256_hex(format!("{account_id}\u{1f}{external_id}").as_bytes())
    )
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct IngestOutcome {
    pub occurrence_id: String,
    pub blob_hash: String,
    pub blob_created: bool,
    pub occurrence_created: bool,
    /// True when a re-ingest of unchanged bytes kept the existing review
    /// state instead of applying the caller's flag.
    pub review_preserved: bool,
    /// True when the occurrence is currently in the FTS5 index (reviewed and
    /// not deleted).
    pub indexed: bool,
    /// Stale `occurrence_embeddings` rows purged because the occurrence moved
    /// to a different blob (new bytes under the same external id).
    pub embeddings_purged: i64,
    /// Fresh `pending` embedding jobs enqueued for the encoders that had jobs
    /// or embeddings for this occurrence before the content update.
    pub embedding_jobs_enqueued: i64,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct OccurrenceInfo {
    pub occurrence_id: String,
    pub account_id: String,
    pub external_id: String,
    pub blob_hash: String,
    pub subject: String,
    pub sender: String,
    pub address: String,
    pub msg_time: Option<i64>,
    pub reviewed: bool,
    pub deleted: bool,
    pub created_at: i64,
}

/// One non-deleted occurrence exported with its exact raw message bytes
/// (base64) and its review flag — the full state needed to rebuild a user's
/// vault in another host (e.g. the Android WebView desk) after a restart.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct ExportedEml {
    pub occurrence_id: String,
    pub external_id: String,
    pub reviewed: bool,
    pub raw_eml_base64: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct DeleteOutcome {
    pub existed: bool,
    pub already_deleted: bool,
    /// True when the last live occurrence of the blob was deleted and the
    /// orphaned canonical blob (plus its occurrence rows) was purged.
    pub blob_removed: bool,
    pub fts_rows_removed: i64,
    pub corrections_orphaned: i64,
    /// `occurrence_embeddings` rows deleted in the same transaction (the
    /// target occurrence's plus any purged tombstones'): zero-leak invariant.
    pub embeddings_removed: i64,
}

/// Synchronize one FTS5 row with an occurrence's index membership. The FTS
/// rowid is the occurrence rowid, so the mapping is exact.
pub(crate) fn sync_fts(
    tx: &Transaction,
    rowid: i64,
    index: bool,
    occurrence_id: &str,
    subject: &str,
    sender: &str,
    body: &str,
) -> Result<()> {
    tx.execute("DELETE FROM mail_fts WHERE rowid = ?1", params![rowid])?;
    if index {
        tx.execute(
            "INSERT INTO mail_fts (rowid, occurrence_id, subject, sender, body) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![rowid, occurrence_id, subject, sender, body],
        )?;
    }
    Ok(())
}

fn read_occurrence(tx: &Transaction, occurrence_id: &str) -> Result<Option<(i64, String, i64)>> {
    Ok(tx
        .query_row(
            "SELECT rowid, blob_hash, deleted FROM occurrences WHERE occurrence_id = ?1",
            params![occurrence_id],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)?,
                ))
            },
        )
        .optional()?)
}

impl NativeStore {
    /// Ingest one raw EML message into `account_id` under `external_id`.
    /// The raw bytes are parsed with the desk parser, so the stored blob
    /// projection is identical to the in-RAM desk's. Identical bytes are
    /// deduplicated into one canonical blob; re-ingesting an unchanged
    /// (account, external_id) occurrence preserves its review state and
    /// revives a deleted one.
    pub fn ingest_eml(
        &mut self,
        account_id: &str,
        external_id: &str,
        raw_eml: &[u8],
        reviewed: bool,
    ) -> Result<IngestOutcome> {
        if account_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "account_id must not be empty.".into(),
            ));
        }
        if external_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "external_id must not be empty.".into(),
            ));
        }
        let doc = Source::parse(raw_eml.to_vec(), reviewed).map_err(StoreError::Parse)?;
        let blob_hash = doc.meta.id.clone();
        let occurrence_id = occurrence_id_for(account_id, external_id);
        let tx = self.conn.transaction()?;
        let blob_created = tx.query_row(
            "SELECT count(*) FROM blobs WHERE blob_hash = ?1",
            params![&blob_hash],
            |r| r.get::<_, i64>(0),
        )? == 0;
        let mut embeddings_purged = 0i64;
        let mut embedding_jobs_enqueued = 0i64;
        tx.execute(
            "INSERT OR IGNORE INTO blobs
                (blob_hash, raw_eml, body, projection_version, body_part, body_sha256, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                &blob_hash,
                raw_eml,
                &doc.body,
                doc.projection.version as i64,
                &doc.projection.part,
                &doc.projection.digest,
                now_unix()
            ],
        )?;
        let old: Option<(i64, String, i64)> = tx
            .query_row(
                "SELECT reviewed, blob_hash, deleted FROM occurrences WHERE occurrence_id = ?1",
                params![&occurrence_id],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )
            .optional()?;
        let occurrence_created = old.is_none();
        tx.execute(
            "INSERT INTO occurrences
                (occurrence_id, account_id, external_id, blob_hash, subject, sender, address,
                 msg_time, reviewed, deleted, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, 0, ?10)
             ON CONFLICT (account_id, external_id) DO UPDATE SET
               blob_hash = excluded.blob_hash,
               subject = excluded.subject,
               sender = excluded.sender,
               address = excluded.address,
               msg_time = excluded.msg_time,
               reviewed = CASE WHEN occurrences.deleted = 0 AND occurrences.blob_hash = excluded.blob_hash
                               THEN occurrences.reviewed ELSE excluded.reviewed END,
               deleted = 0",
            params![
                &occurrence_id,
                account_id,
                external_id,
                &blob_hash,
                &doc.meta.subject,
                &doc.meta.sender,
                &doc.meta.address,
                doc.meta.time,
                reviewed,
                now_unix()
            ],
        )?;
        let (rowid, _, deleted): (i64, String, i64) = read_occurrence(&tx, &occurrence_id)?
            .ok_or_else(|| StoreError::Sql(rusqlite::Error::QueryReturnedNoRows))?;
        let reviewed_now: i64 = tx.query_row(
            "SELECT reviewed FROM occurrences WHERE occurrence_id = ?1",
            params![&occurrence_id],
            |r| r.get(0),
        )?;
        let indexed = reviewed_now == 1 && deleted == 0;
        sync_fts(
            &tx,
            rowid,
            indexed,
            &occurrence_id,
            &doc.meta.subject,
            &doc.meta.sender,
            &doc.body,
        )?;
        // If this occurrence moved to a different blob (new bytes under the
        // same external id), purge its stale embeddings for the old projection
        // and enqueue a fresh pending job for every encoder that was registered
        // or requested for it, so stale vectors can never survive a content
        // update. All inside the same transaction.
        if let Some((_, old_blob, _)) = &old
            && *old_blob != blob_hash
        {
            let encoders: Vec<String> = {
                let mut stmt = tx.prepare(
                    "SELECT encoder_id FROM embedding_jobs WHERE occurrence_id = ?1
                     UNION
                     SELECT encoder_id FROM occurrence_embeddings WHERE occurrence_id = ?1
                     ORDER BY encoder_id",
                )?;
                let rows = stmt.query_map(params![&occurrence_id], |r| r.get::<_, String>(0))?;
                rows.collect::<std::result::Result<_, _>>()?
            };
            embeddings_purged = tx.execute(
                "DELETE FROM occurrence_embeddings WHERE occurrence_id = ?1",
                params![&occurrence_id],
            )? as i64;
            for encoder_id in &encoders {
                let job_id = format!(
                    "job:{}",
                    sha256_hex(
                        format!(
                            "{occurrence_id}\u{1f}{encoder_id}\u{1f}{}\u{1f}{}",
                            now_unix(),
                            super::now_nanos()
                        )
                        .as_bytes()
                    )
                );
                embedding_jobs_enqueued += tx.execute(
                    "INSERT INTO embedding_jobs (job_id, occurrence_id, encoder_id, state, attempts, updated_at)
                     VALUES (?1, ?2, ?3, 'pending', 0, ?4)
                     ON CONFLICT (occurrence_id, encoder_id) DO UPDATE SET
                       state = 'pending', attempts = 0, updated_at = ?4",
                    params![&job_id, &occurrence_id, encoder_id, now_unix()],
                )? as i64;
            }
            // If nothing references the old blob anymore, purge the orphaned
            // old blob in the same transaction.
            let refs: i64 = tx.query_row(
                "SELECT count(*) FROM occurrences WHERE blob_hash = ?1",
                params![old_blob],
                |r| r.get(0),
            )?;
            if refs == 0 {
                tx.execute("DELETE FROM blobs WHERE blob_hash = ?1", params![old_blob])?;
            }
        }
        tx.commit()?;
        let review_preserved = matches!(
            &old,
            Some((_, old_blob, 0)) if old_blob == &blob_hash
        );
        Ok(IngestOutcome {
            occurrence_id,
            blob_hash,
            blob_created,
            occurrence_created,
            review_preserved,
            indexed,
            embeddings_purged,
            embedding_jobs_enqueued,
        })
    }

    /// Set the review flag of one occurrence, synchronizing the FTS5 index in
    /// the same transaction. Returns false when the occurrence does not
    /// exist; fails closed on a deleted occurrence.
    pub fn set_reviewed(&mut self, occurrence_id: &str, reviewed: bool) -> Result<bool> {
        let tx = self.conn.transaction()?;
        let Some((rowid, blob_hash, deleted)) = read_occurrence(&tx, occurrence_id)? else {
            return Ok(false);
        };
        if deleted == 1 {
            return Err(StoreError::InvalidInput("Occurrence is deleted.".into()));
        }
        tx.execute(
            "UPDATE occurrences SET reviewed = ?1 WHERE occurrence_id = ?2",
            params![reviewed, occurrence_id],
        )?;
        let (subject, sender): (String, String) = tx.query_row(
            "SELECT subject, sender FROM occurrences WHERE occurrence_id = ?1",
            params![occurrence_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let body: String = tx.query_row(
            "SELECT body FROM blobs WHERE blob_hash = ?1",
            params![&blob_hash],
            |r| r.get(0),
        )?;
        sync_fts(
            &tx,
            rowid,
            reviewed,
            occurrence_id,
            &subject,
            &sender,
            &body,
        )?;
        tx.commit()?;
        Ok(true)
    }

    /// Delete one occurrence. The FTS5 row is removed in the same
    /// transaction (deleted occurrences are never searchable or resolvable),
    /// its corrections are explicitly marked orphaned, and when no live
    /// occurrence references the blob anymore the orphaned canonical blob,
    /// all of its tombstone occurrence rows and their FTS5 entries are purged.
    pub fn delete_occurrence(&mut self, occurrence_id: &str) -> Result<DeleteOutcome> {
        let tx = self.conn.transaction()?;
        let Some((rowid, blob_hash, deleted)) = read_occurrence(&tx, occurrence_id)? else {
            return Ok(DeleteOutcome {
                existed: false,
                already_deleted: false,
                blob_removed: false,
                fts_rows_removed: 0,
                corrections_orphaned: 0,
                embeddings_removed: 0,
            });
        };
        let mut out = DeleteOutcome {
            existed: true,
            already_deleted: deleted == 1,
            blob_removed: false,
            fts_rows_removed: 0,
            corrections_orphaned: 0,
            embeddings_removed: 0,
        };
        // Zero-leak invariant: the occurrence's embeddings and encode jobs are
        // deleted in the SAME transaction as the occurrence itself.
        out.embeddings_removed = tx.execute(
            "DELETE FROM occurrence_embeddings WHERE occurrence_id = ?1",
            params![occurrence_id],
        )? as i64;
        tx.execute(
            "DELETE FROM embedding_jobs WHERE occurrence_id = ?1",
            params![occurrence_id],
        )?;
        if deleted == 0 {
            tx.execute(
                "UPDATE occurrences SET deleted = 1 WHERE occurrence_id = ?1",
                params![occurrence_id],
            )?;
            out.fts_rows_removed =
                tx.execute("DELETE FROM mail_fts WHERE rowid = ?1", params![rowid])? as i64;
            out.corrections_orphaned = tx.execute(
                "UPDATE corrections SET orphaned = 1 WHERE occurrence_id = ?1 AND orphaned = 0",
                params![occurrence_id],
            )? as i64;
            let live: i64 = tx.query_row(
                "SELECT count(*) FROM occurrences WHERE blob_hash = ?1 AND deleted = 0",
                params![&blob_hash],
                |r| r.get(0),
            )?;
            if live == 0 {
                // The blob is orphaned: purge its tombstones and the blob
                // itself — including their embeddings and jobs — in the same
                // transaction. Corrections survive, explicitly orphaned.
                out.corrections_orphaned += tx.execute(
                    "UPDATE corrections SET orphaned = 1
                     WHERE occurrence_id IN (SELECT occurrence_id FROM occurrences WHERE blob_hash = ?1)
                       AND orphaned = 0",
                    params![&blob_hash],
                )? as i64;
                out.embeddings_removed += tx.execute(
                    "DELETE FROM occurrence_embeddings WHERE occurrence_id IN
                       (SELECT occurrence_id FROM occurrences WHERE blob_hash = ?1)",
                    params![&blob_hash],
                )? as i64;
                tx.execute(
                    "DELETE FROM embedding_jobs WHERE occurrence_id IN
                       (SELECT occurrence_id FROM occurrences WHERE blob_hash = ?1)",
                    params![&blob_hash],
                )?;
                tx.execute(
                    "DELETE FROM mail_fts WHERE rowid IN (SELECT rowid FROM occurrences WHERE blob_hash = ?1)",
                    params![&blob_hash],
                )?;
                tx.execute(
                    "DELETE FROM occurrences WHERE blob_hash = ?1",
                    params![&blob_hash],
                )?;
                tx.execute(
                    "DELETE FROM blobs WHERE blob_hash = ?1",
                    params![&blob_hash],
                )?;
                out.blob_removed = true;
            }
        }
        tx.commit()?;
        Ok(out)
    }

    pub fn get_occurrence(&self, occurrence_id: &str) -> Result<Option<OccurrenceInfo>> {
        Ok(self
            .conn
            .query_row(
                "SELECT occurrence_id, account_id, external_id, blob_hash, subject, sender,
                        address, msg_time, reviewed, deleted, created_at
                 FROM occurrences WHERE occurrence_id = ?1",
                params![occurrence_id],
                occurrence_from_row,
            )
            .optional()?)
    }

    pub fn list_occurrences(&self, account_id: &str) -> Result<Vec<OccurrenceInfo>> {
        let mut stmt = self.conn.prepare(
            "SELECT occurrence_id, account_id, external_id, blob_hash, subject, sender,
                    address, msg_time, reviewed, deleted, created_at
             FROM occurrences WHERE account_id = ?1
             ORDER BY created_at, occurrence_id",
        )?;
        let rows = stmt.query_map(params![account_id], occurrence_from_row)?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Export every non-deleted occurrence of `account_id` with its exact raw
    /// message bytes (base64-encoded from `blobs.raw_eml`) and its review
    /// flag, ordered by `created_at, occurrence_id`. Deleted occurrences are
    /// NEVER returned: a deleted message must not be resurrected by an
    /// export, and its blob is purged with its last live occurrence anyway.
    pub fn export_account_raw_emls(&self, account_id: &str) -> Result<Vec<ExportedEml>> {
        let mut stmt = self.conn.prepare(
            "SELECT o.occurrence_id, o.external_id, o.reviewed, b.raw_eml
             FROM occurrences o JOIN blobs b ON b.blob_hash = o.blob_hash
             WHERE o.account_id = ?1 AND o.deleted = 0
             ORDER BY o.created_at, o.occurrence_id",
        )?;
        let rows = stmt.query_map(params![account_id], |r| {
            Ok(ExportedEml {
                occurrence_id: r.get(0)?,
                external_id: r.get(1)?,
                reviewed: r.get::<_, i64>(2)? == 1,
                raw_eml_base64: STANDARD.encode(r.get::<_, Vec<u8>>(3)?),
            })
        })?;
        Ok(rows.collect::<std::result::Result<_, _>>()?)
    }

    /// Permanently delete everything belonging to `account_id` in ONE atomic
    /// transaction: all of its occurrences (live and tombstoned), their FTS5
    /// rows, embeddings, embedding jobs and corrections, plus every blob that
    /// no remaining occurrence references (orphan-blob cleanup). Returns the
    /// number of removed occurrence rows. Other accounts — including accounts
    /// sharing a blob with this one — are untouched. With
    /// `PRAGMA secure_delete = ON` the freed pages are zeroed, so no
    /// plaintext/blob residue lingers in the database file either.
    pub fn clear_account(&mut self, account_id: &str) -> Result<usize> {
        if account_id.is_empty() {
            return Err(StoreError::InvalidInput(
                "account_id must not be empty.".into(),
            ));
        }
        let tx = self.conn.transaction()?;
        // All derived/child state of the account's occurrences, removed while
        // the occurrence rows still exist so the subselects resolve.
        tx.execute(
            "DELETE FROM occurrence_embeddings WHERE occurrence_id IN
               (SELECT occurrence_id FROM occurrences WHERE account_id = ?1)",
            params![account_id],
        )?;
        tx.execute(
            "DELETE FROM embedding_jobs WHERE occurrence_id IN
               (SELECT occurrence_id FROM occurrences WHERE account_id = ?1)",
            params![account_id],
        )?;
        tx.execute(
            "DELETE FROM corrections WHERE occurrence_id IN
               (SELECT occurrence_id FROM occurrences WHERE account_id = ?1)",
            params![account_id],
        )?;
        // FTS5 rows are keyed by the occurrence rowid.
        tx.execute(
            "DELETE FROM mail_fts WHERE rowid IN
               (SELECT rowid FROM occurrences WHERE account_id = ?1)",
            params![account_id],
        )?;
        let removed = tx.execute(
            "DELETE FROM occurrences WHERE account_id = ?1",
            params![account_id],
        )?;
        // Orphan-blob cleanup: a blob whose last live occurrence belonged to
        // this account has no references left and is purged in the same
        // transaction (blobs shared with other accounts survive).
        tx.execute(
            "DELETE FROM blobs WHERE NOT EXISTS
               (SELECT 1 FROM occurrences o WHERE o.blob_hash = blobs.blob_hash)",
            [],
        )?;
        tx.commit()?;
        Ok(removed)
    }
}

fn occurrence_from_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<OccurrenceInfo> {
    Ok(OccurrenceInfo {
        occurrence_id: r.get(0)?,
        account_id: r.get(1)?,
        external_id: r.get(2)?,
        blob_hash: r.get(3)?,
        subject: r.get(4)?,
        sender: r.get(5)?,
        address: r.get(6)?,
        msg_time: r.get(7)?,
        reviewed: r.get::<_, i64>(8)? == 1,
        deleted: r.get::<_, i64>(9)? == 1,
        created_at: r.get(10)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    struct TempStore {
        dir: PathBuf,
    }

    impl TempStore {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("vestrum-ingest-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempStore { dir }
        }
        fn db(&self) -> PathBuf {
            self.dir.join("store.db")
        }
        fn open(&self) -> NativeStore {
            NativeStore::open(&self.db(), "unit-test-passphrase").unwrap()
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// Minimal synthetic RFC 822 message (never the public archive).
    fn eml(mid: &str, subject: &str, body: &str) -> Vec<u8> {
        format!(
            "From: Alice <alice@example.test>\r\n\
             To: Bob <bob@example.test>\r\n\
             Message-ID: <{mid}>\r\n\
             Subject: {subject}\r\n\
             Content-Type: text/plain; charset=\"utf-8\"\r\n\
             \r\n\
             {body}\r\n"
        )
        .into_bytes()
    }

    fn sorted(mut v: Vec<ExportedEml>) -> Vec<ExportedEml> {
        v.sort_by(|a, b| a.occurrence_id.cmp(&b.occurrence_id));
        v
    }

    #[test]
    fn export_round_trips_exact_bytes_review_flag_and_isolates_accounts() {
        let tmp = TempStore::new("export");
        let mut s = tmp.open();
        let raw_a1 = eml("a1@example.test", "Alpha one", "first body A1");
        let raw_a2 = eml("a2@example.test", "Alpha two", "second body A2");
        let raw_b1 = eml("b1@example.test", "Beta one", "body B1");
        let o1 = s
            .ingest_eml("acct-a", "ext-a1", &raw_a1, true)
            .unwrap()
            .occurrence_id;
        let o2 = s
            .ingest_eml("acct-a", "ext-a2", &raw_a2, false)
            .unwrap()
            .occurrence_id;
        s.ingest_eml("acct-b", "ext-b1", &raw_b1, true).unwrap();

        let exported = sorted(s.export_account_raw_emls("acct-a").unwrap());
        assert_eq!(exported.len(), 2);
        let (lo, hi) = if o1 <= o2 {
            (o1.clone(), o2.clone())
        } else {
            (o2.clone(), o1.clone())
        };
        assert_eq!(exported[0].occurrence_id, lo);
        assert_eq!(exported[1].occurrence_id, hi);
        // Exact raw bytes round-trip through the base64 export.
        let by_ext: std::collections::BTreeMap<&str, &ExportedEml> = exported
            .iter()
            .map(|e| (e.external_id.as_str(), e))
            .collect();
        assert_eq!(
            STANDARD
                .decode(by_ext["ext-a1"].raw_eml_base64.as_bytes())
                .unwrap(),
            raw_a1
        );
        assert_eq!(
            STANDARD
                .decode(by_ext["ext-a2"].raw_eml_base64.as_bytes())
                .unwrap(),
            raw_a2
        );
        // The exact review flags round-trip.
        assert!(by_ext["ext-a1"].reviewed);
        assert!(!by_ext["ext-a2"].reviewed);
        // Account isolation: acct-b sees only its own message.
        let exported_b = s.export_account_raw_emls("acct-b").unwrap();
        assert_eq!(exported_b.len(), 1);
        assert_eq!(exported_b[0].external_id, "ext-b1");
        assert_eq!(
            STANDARD
                .decode(exported_b[0].raw_eml_base64.as_bytes())
                .unwrap(),
            raw_b1
        );
        // Unknown account exports nothing.
        assert!(s.export_account_raw_emls("no-such").unwrap().is_empty());
    }

    #[test]
    fn export_never_returns_deleted_occurrences() {
        let tmp = TempStore::new("export-deleted");
        let mut s = tmp.open();
        let raw = eml("d1@example.test", "Doomed", "delete me");
        let occ = s
            .ingest_eml("acct-a", "ext-d1", &raw, true)
            .unwrap()
            .occurrence_id;
        assert_eq!(s.export_account_raw_emls("acct-a").unwrap().len(), 1);
        s.delete_occurrence(&occ).unwrap();
        // Deleted occurrences are never exported, even though the tombstone
        // row still exists until the blob is purged.
        assert!(s.export_account_raw_emls("acct-a").unwrap().is_empty());
        assert_eq!(s.list_occurrences("acct-a").unwrap().len(), 0);
    }

    #[test]
    fn clear_account_wipes_every_trace_and_leaves_other_accounts_untouched() {
        let tmp = TempStore::new("clear");
        let mut s = tmp.open();
        let raw_shared = eml(
            "shared@example.test",
            "Shared blob",
            "same bytes both accounts",
        );
        let raw_a = eml("a-only@example.test", "Only A", "body only in A");
        // acct-a: one reviewed occurrence with an embedding, a job and a
        // correction, plus one sharing a blob with acct-b.
        let occ_a = s
            .ingest_eml("acct-a", "ext-a", &raw_a, true)
            .unwrap()
            .occurrence_id;
        let occ_shared_a = s
            .ingest_eml("acct-a", "ext-shared", &raw_shared, true)
            .unwrap()
            .occurrence_id;
        let occ_b = s
            .ingest_eml("acct-b", "ext-shared", &raw_shared, false)
            .unwrap()
            .occurrence_id;
        // Per-account occurrence identity over one shared blob.
        assert_ne!(occ_shared_a, occ_b);
        s.put_embedding(&occ_a, 0, "enc-test", 0, 5, &[0.1, 0.2, 0.3])
            .unwrap();
        s.enqueue_embedding_job(&occ_a, "enc-test").unwrap();
        s.add_correction(&occ_a, "Amount", "EUR 1,00", Some("note"))
            .unwrap();
        s.set_reviewed(&occ_a, true).unwrap();
        assert_eq!(s.fts_row_count().unwrap(), 2); // both acct-a occurrences reviewed
        assert_eq!(s.embedding_count_for(&occ_a).unwrap(), 1);
        assert_eq!(s.corrections_for(&occ_a).unwrap().len(), 1);

        let removed = s.clear_account("acct-a").unwrap();
        assert_eq!(removed, 2);

        // Zero residue for acct-a: no occurrences, no export, no FTS rows, no
        // embeddings, no jobs, no corrections.
        assert!(s.list_occurrences("acct-a").unwrap().is_empty());
        assert!(s.export_account_raw_emls("acct-a").unwrap().is_empty());
        assert_eq!(s.fts_row_count().unwrap(), 0);
        assert_eq!(s.embedding_count().unwrap(), 0);
        assert_eq!(s.embedding_job_count().unwrap(), 0);
        assert_eq!(s.embedding_count_for(&occ_a).unwrap(), 0);
        assert!(s.corrections_for(&occ_a).unwrap().is_empty());
        let counts = s.counts().unwrap();
        assert_eq!(counts.occurrences, 1);
        // The shared blob survives because acct-b still references it; the
        // acct-a-only blob is purged as an orphan.
        assert_eq!(counts.blobs, 1);

        // The other account is completely untouched, review flag included.
        let exported_b = s.export_account_raw_emls("acct-b").unwrap();
        assert_eq!(exported_b.len(), 1);
        assert_eq!(exported_b[0].occurrence_id, occ_b);
        assert!(!exported_b[0].reviewed);
        assert_eq!(
            STANDARD
                .decode(exported_b[0].raw_eml_base64.as_bytes())
                .unwrap(),
            raw_shared
        );

        // The wipe is durable across a reopen (restart): zero residue again.
        drop(s);
        let s2 = tmp.open();
        assert!(s2.export_account_raw_emls("acct-a").unwrap().is_empty());
        assert_eq!(s2.list_occurrences("acct-a").unwrap().len(), 0);
        assert_eq!(s2.fts_row_count().unwrap(), 0);
        assert_eq!(s2.counts().unwrap().occurrences, 1);
        assert_eq!(s2.export_account_raw_emls("acct-b").unwrap().len(), 1);
    }

    #[test]
    fn clear_account_on_unknown_account_is_a_noop() {
        let tmp = TempStore::new("clear-unknown");
        let mut s = tmp.open();
        let raw = eml("k@example.test", "Keeper", "stays");
        s.ingest_eml("acct-a", "ext-k", &raw, true).unwrap();
        assert_eq!(s.clear_account("no-such-account").unwrap(), 0);
        assert_eq!(s.list_occurrences("acct-a").unwrap().len(), 1);
        assert_eq!(s.export_account_raw_emls("acct-a").unwrap().len(), 1);
        assert!(s.clear_account("").is_err());
    }
}
