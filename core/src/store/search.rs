//! FTS5 lexical search over reviewed, non-deleted occurrences of one account,
//! returning exact UTF-8 byte spans with versioned locators, plus fail-closed
//! locator resolution scoped to an occurrence.
use super::{NativeStore, Result, StoreError};
use crate::locator::{Locator, ProjectionId, Resolved};
use crate::passages::{self, Passage, PassageDoc};
use crate::source::{Source, Summary};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

/// One search hit: the occurrence it belongs to plus the passage (exact byte
/// span and versioned locator; `passage.locator.source` is the blob hash).
#[derive(Clone, Debug, Serialize)]
pub struct SearchPassage {
    pub account_id: String,
    pub occurrence_id: String,
    pub passage: Passage,
}

/// Row counts useful for verification and the CLI `stats`.
#[derive(Clone, Debug, Serialize)]
pub struct Counts {
    pub blobs: i64,
    pub occurrences: i64,
    pub live_occurrences: i64,
    pub fts_rows: i64,
    pub corrections: i64,
    pub orphaned_corrections: i64,
    pub embeddings: i64,
    pub embedding_jobs: i64,
}

/// FTS5 phrase for one compound token: its alphanumeric parts in order
/// ("hx-7028" -> `"hx 7028"`), which is how unicode61 tokenizes the compound.
fn phrase_expr(tok: &str) -> String {
    let inner = passages::parts(tok).collect::<Vec<_>>().join(" ");
    format!("\"{inner}\"")
}

/// Build an FTS5 MATCH expression that mirrors the desk's compound-token
/// query semantics: AND across query tokens; hard (digit-bearing) tokens
/// match only the exact compound as a phrase; soft tokens additionally match
/// their joiner-stripped form and inner parts. Final exactness is enforced
/// later by the window ranker, which fails closed on hard-token mismatches.
fn fts_match_expr(qseq: &[String]) -> String {
    let mut clauses = Vec::with_capacity(qseq.len());
    for tok in qseq {
        let mut alts = vec![phrase_expr(tok)];
        if !tok.bytes().any(|b| b.is_ascii_digit()) {
            let bare = passages::stripped(tok);
            if !bare.is_empty() && bare != *tok {
                alts.push(format!("\"{bare}\""));
            }
            for p in passages::parts(tok) {
                if p != *tok {
                    alts.push(format!("\"{p}\""));
                }
            }
        }
        clauses.push(format!("({})", alts.join(" OR ")));
    }
    clauses.join(" AND ")
}

impl NativeStore {
    /// Lexical passage search scoped to one account. Only reviewed,
    /// non-deleted occurrences of that account can ever be returned: the
    /// SQL filters on the occurrence row, and the FTS index itself only
    /// holds such rows. Results carry exact UTF-8 byte spans into the stored
    /// decoded body plus a versioned locator resolving via
    /// [`NativeStore::resolve_locator`]. `limit == 0` selects the default
    /// bound. Over-limit queries fail closed to an empty result.
    pub fn search_passages(
        &self,
        account_id: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SearchPassage>> {
        let limit = if limit == 0 {
            passages::MAX_RESULTS
        } else {
            limit
        };
        let Some(qseq) = passages::tokenize(query, passages::QUERY_CAP, passages::MAX_TERMS) else {
            return Ok(Vec::new());
        };
        if qseq.is_empty() {
            return Ok(Vec::new());
        }
        let expr = fts_match_expr(&qseq);
        let cand_limit = limit.saturating_mul(8).clamp(32, 256) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT o.occurrence_id, o.account_id, o.blob_hash, b.body,
                    b.projection_version, b.body_part, b.body_sha256
             FROM mail_fts f
             JOIN occurrences o ON o.rowid = f.rowid
             JOIN blobs b ON b.blob_hash = o.blob_hash
             WHERE mail_fts MATCH ?1 AND o.account_id = ?2 AND o.reviewed = 1 AND o.deleted = 0
             ORDER BY bm25(mail_fts), o.occurrence_id
             LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![&expr, account_id, cand_limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        let mut candidates = Vec::new();
        for row in rows {
            candidates.push(row?);
        }
        // One passage per distinct blob within the account (occurrences
        // sharing a blob have identical text); keep the first in bm25 order.
        let mut seen = std::collections::BTreeSet::new();
        let mut owned: Vec<(String, String, String, String, ProjectionId)> = Vec::new();
        for (occ, acc, blob, body, pv, part, digest) in candidates {
            if !seen.insert(blob.clone()) {
                continue;
            }
            let projection = ProjectionId {
                version: pv as u8,
                source: blob.clone(),
                part,
                digest,
            };
            owned.push((occ, acc, blob, body, projection));
        }
        let docs = owned
            .iter()
            .map(|(_, _, blob, body, projection)| PassageDoc {
                id: blob,
                projection,
                body,
            });
        let hits = passages::retrieve_docs(docs, query, limit);
        let by_blob: std::collections::BTreeMap<String, (String, String)> = owned
            .iter()
            .map(|(occ, acc, blob, _, _)| (blob.clone(), (occ.clone(), acc.clone())))
            .collect();
        Ok(hits
            .into_iter()
            .map(|passage| {
                let (occurrence_id, account_id) =
                    by_blob.get(&passage.source).cloned().unwrap_or_default();
                SearchPassage {
                    account_id,
                    occurrence_id,
                    passage,
                }
            })
            .collect())
    }

    /// Resolve a versioned locator against one occurrence, failing closed on
    /// a missing or deleted occurrence, a blob mismatch, an unreviewed
    /// occurrence, a stale projection (version/part/body digest) or an
    /// invalid span. On success returns the original message plus the
    /// validated highlight, exactly like the RAM desk's `Desk::resolve`.
    pub fn resolve_locator(&self, occurrence_id: &str, loc: &Locator) -> Result<Resolved> {
        if loc.source != loc.projection.source {
            return Err(StoreError::Parse("Mismatched source.".into()));
        }
        let row = self
            .conn
            .query_row(
                "SELECT o.blob_hash, o.subject, o.sender, o.address, o.msg_time, o.reviewed,
                        o.deleted, b.raw_eml, b.body, b.projection_version, b.body_part,
                        b.body_sha256
                 FROM occurrences o JOIN blobs b ON b.blob_hash = o.blob_hash
                 WHERE o.occurrence_id = ?1",
                params![occurrence_id],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, Option<i64>>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, i64>(6)?,
                        r.get::<_, Vec<u8>>(7)?,
                        r.get::<_, String>(8)?,
                        r.get::<_, i64>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                    ))
                },
            )
            .optional()?;
        let Some((
            blob_hash,
            subject,
            sender,
            address,
            msg_time,
            reviewed,
            deleted,
            raw_eml,
            body,
            pv,
            part,
            digest,
        )) = row
        else {
            return Err(StoreError::InvalidInput(
                "Occurrence no longer exists.".into(),
            ));
        };
        if deleted == 1 {
            return Err(StoreError::InvalidInput("Occurrence is deleted.".into()));
        }
        if blob_hash != loc.source {
            return Err(StoreError::Parse("Mismatched source.".into()));
        }
        let source = Source {
            meta: Summary {
                id: blob_hash.clone(),
                subject,
                sender,
                address,
                time: msg_time,
                reviewed: reviewed == 1,
            },
            raw: raw_eml,
            body,
            projection: ProjectionId {
                version: pv as u8,
                source: blob_hash,
                part,
                digest,
            },
            message_id: String::new(),
            parent: String::new(),
            reference: String::new(),
            title: String::new(),
            claims: Vec::new(),
            revision: false,
        };
        crate::locator::resolve(&source, loc).map_err(StoreError::Parse)
    }

    /// Total rows currently in the FTS5 index (verification helper).
    pub fn fts_row_count(&self) -> Result<i64> {
        Ok(self
            .conn
            .query_row("SELECT count(*) FROM mail_fts", [], |r| r.get(0))?)
    }

    /// Rows matching a raw FTS5 MATCH expression (verification helper for
    /// zero-stale-text checks; quote phrases yourself).
    pub fn fts_match_count(&self, expr: &str) -> Result<i64> {
        Ok(self.conn.query_row(
            "SELECT count(*) FROM mail_fts WHERE mail_fts MATCH ?1",
            params![expr],
            |r| r.get(0),
        )?)
    }

    pub fn counts(&self) -> Result<Counts> {
        let blobs = self
            .conn
            .query_row("SELECT count(*) FROM blobs", [], |r| r.get::<_, i64>(0))?;
        let occurrences = self
            .conn
            .query_row("SELECT count(*) FROM occurrences", [], |r| {
                r.get::<_, i64>(0)
            })?;
        let live_occurrences = self.conn.query_row(
            "SELECT count(*) FROM occurrences WHERE deleted = 0",
            [],
            |r| r.get::<_, i64>(0),
        )?;
        let fts_rows = self.fts_row_count()?;
        let corrections = self
            .conn
            .query_row("SELECT count(*) FROM corrections", [], |r| {
                r.get::<_, i64>(0)
            })?;
        let orphaned_corrections = self.conn.query_row(
            "SELECT count(*) FROM corrections WHERE orphaned = 1",
            [],
            |r| r.get::<_, i64>(0),
        )?;
        let embeddings = self.embedding_count()?;
        let embedding_jobs = self.embedding_job_count()?;
        Ok(Counts {
            blobs,
            occurrences,
            live_occurrences,
            fts_rows,
            corrections,
            orphaned_corrections,
            embeddings,
            embedding_jobs,
        })
    }
}
