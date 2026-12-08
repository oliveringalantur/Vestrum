//! Rust-owned incremental multimodal evidence index and the reachable
//! hybrid search slice on top of it.
//!
//! Ownership and visibility stay in Rust. The index keys every item by its
//! source *occurrence* (`owner/local_id` referencing a shared blob digest),
//! mirrors review state as occurrence-level revocation, and fails closed at
//! search time.
//!
//! Occurrence authority boundary:
//! - Revocation is an *occurrence-level* fact, kept in a registry, so it
//!   holds even before the first item of the occurrence arrives
//!   (revoke-before-first-item) and survives deletion of the items. Only
//!   an explicit `unrevoke` — the canonical user reauthorization — lifts
//!   it. An `upsert` never grants visibility: a record whose occurrence is
//!   revoked is born revoked, no matter which span it carries.
//! - Owner and local id are single path segments (no `/`), so the
//!   occurrence string determines the owner uniquely; overlapping owner
//!   ids cannot collide into one occurrence. Structural edges are keyed by
//!   `(owner, …)` pairs only, so graph expansion can never bridge owners.
//! - External vector completions are admitted only when they match the
//!   current original (record digest), owner, indexed epoch, model space
//!   digest, projection digest, role and values; stale or reordered
//!   delayed completions are rejected, and a vector never changes an
//!   item's visibility.
//!
//! Incremental semantics:
//! - Ingestion upserts records; an unchanged record digest is a no-op, a
//!   changed digest replaces the item and re-queues one external encode
//!   job stamped with the new digest and epoch.
//! - The index never computes embeddings. Vectors enter only through
//!   [`MmIndex::submit_vector`] (an external job, e.g. an on-device
//!   EmbeddingGemma2 run by the host) admitted under full provenance
//!   checks; the deterministic synthetic encoder exists in tests only, so
//!   a product without an adapter searches lexical/graph and never
//!   token-hash masquerading as semantic.
//! - Lexical statistics (document frequency, lengths) are maintained
//!   incrementally on commit / revoke / delete, not recomputed per search.
//! - The vector space is declared by [`MmIndex::register_space`]. A space
//!   that declares the current one compatible keeps existing embeddings;
//!   anything else invalidates all vectors and re-queues every item.
//!
//! Hybrid search fuses three channels over eligible (owned, non-revoked)
//! items only: original lexical BM25, real dense cosine over externally
//! admitted vectors (when a model space is registered and a query vector
//! is supplied), and bounded structural edges (reply / same-reference,
//! same owner, at most [`STRUCTURAL_BUDGET`] traversals) via reciprocal
//! rank fusion. Every hit reports its channels, exact anchors and dense
//! similarity for audit. Dense similarity only ever *suggests* candidates:
//! hits are `role: "candidate"`, and the contract has no entity-merge or
//! fact/authority operation.
mod contract;
mod vector;

use crate::passages::tokenize;
pub use contract::{
    Anchors, DEFAULT_K, DESK_OWNER, INDEX_SCHEMA_VERSION, MAX_JOB_LIMIT, MAX_K, MAX_VECTOR_DIM,
    MmRecord, Modality, ModelRef, ModelSpace, Operation, QUERY_CAP, QueryVector, RECORD_TEXT_CAP,
    STRUCTURAL_BUDGET, TypedSpan, VectorPayload, VectorRole, VectorSubmission, contract_schema,
    item_key, parse_operation,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Maximum indexed windows per ingested mail source.
pub const MAX_ITEMS_PER_SOURCE: usize = 12;

const MAX_QUERY_TERMS: usize = 32;
const LEXICAL_MAX: usize = 64;
const DENSE_MIN_SIM: f64 = 0.02;
const DENSE_MAX: usize = 16;
const SEED_CAP: usize = 16;
const RRF_K: f64 = 60.0;
const W_LEXICAL: f64 = 1.0;
const W_DENSE: f64 = 0.9;
const W_STRUCTURAL: f64 = 0.5;
const BM25_K1: f64 = 1.2;
const BM25_B: f64 = 0.75;
const STATUS_ITEM_SAMPLE: usize = 64;

/// An admitted external vector, with the provenance it was admitted under.
#[derive(Clone, Debug)]
pub struct StoredVector {
    pub values: Vec<f32>,
    pub role: VectorRole,
    pub space_digest: String,
    pub model_version: u32,
    pub digest: String,
    /// Record digest the vector was computed from.
    pub original_digest: String,
    /// `indexed_epoch` of the record version the vector was computed for.
    pub epoch: u64,
}

/// One pending external encode job: the host embeds the item's original
/// text and submits the result. Stamped with the record digest and epoch
/// it was created for, so a superseded job's late completion is rejected.
#[derive(Clone, Debug)]
struct PendingJob {
    digest: String,
    epoch: u64,
}

/// A committed index item.
#[derive(Clone, Debug)]
struct Item {
    record: MmRecord,
    digest: String,
    /// Index epoch at which this record version was committed.
    indexed_epoch: u64,
    vector: Option<StoredVector>,
    revoked: bool,
    /// Precomputed lexical term counts (the incremental part of the
    /// lexical channel).
    terms: BTreeMap<String, u32>,
    term_len: u32,
}

/// One ranked hybrid-search hit. Always a candidate suggestion.
pub struct Hit<'a> {
    pub key: &'a str,
    item: &'a Item,
    pub score: f64,
    pub channels: Vec<&'static str>,
    /// Dense cosine when the dense channel admitted the hit.
    pub similarity: Option<f64>,
}

impl Hit<'_> {
    pub fn record(&self) -> &MmRecord {
        &self.item.record
    }

    pub fn to_value(&self) -> Value {
        json!({
            "schema": INDEX_SCHEMA_VERSION,
            "key": self.key,
            "occurrence": self.item.record.occurrence,
            "owner": self.item.record.owner,
            "blob": self.item.record.blob,
            "modality": self.item.record.modality,
            "projection": self.item.record.projection,
            "span": self.item.record.span,
            "anchors": self.item.record.anchors,
            "digest": self.item.digest,
            "score": self.score,
            "channels": self.channels,
            "similarity": self.similarity,
            "role": "candidate",
        })
    }
}

/// The incremental index. All mutations are deterministic; search results
/// are order-independent (score, then key).
#[derive(Default)]
pub struct MmIndex {
    epoch: u64,
    /// The declared external model space, if an adapter registered one.
    /// `None` means no dense channel at all (the product default).
    space: Option<ModelSpace>,
    items: BTreeMap<String, Item>,
    pending: BTreeMap<String, PendingJob>,
    /// Occurrence-level revocation registry. This is the authority:
    /// `revoke` records the occurrence here (even before its first item),
    /// `unrevoke` is the only way to lift it, and `delete` does not.
    revoked_occurrences: BTreeSet<String>,
    /// Incrementally maintained lexical statistics over active
    /// (committed, non-revoked) items.
    df: BTreeMap<String, usize>,
    total_term_len: usize,
    active: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpsertOutcome {
    /// New item or changed content: committed, external job queued.
    Changed,
    /// Same digest already committed: strict no-op (no epoch bump).
    Unchanged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpaceOutcome {
    Unchanged,
    /// First model space registered: every item is queued for external
    /// encoding.
    Registered,
    /// Compatible space change: embeddings kept verbatim.
    CompatibleKept,
    /// Incompatible change: every vector invalidated and re-queued.
    Requeued,
}

impl MmIndex {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn space(&self) -> Option<&ModelSpace> {
        self.space.as_ref()
    }

    fn term_counts(text: &str) -> (BTreeMap<String, u32>, u32) {
        let mut counts = BTreeMap::new();
        let mut len = 0_u32;
        if let Some(tokens) = tokenize(text, RECORD_TEXT_CAP, 4096) {
            for t in tokens {
                len += 1;
                *counts.entry(t).or_insert(0) += 1;
            }
        }
        (counts, len)
    }

    fn stats_add(&mut self, terms: &BTreeMap<String, u32>, term_len: u32) {
        for t in terms.keys() {
            *self.df.entry(t.clone()).or_insert(0) += 1;
        }
        self.total_term_len += term_len as usize;
        self.active += 1;
    }

    fn stats_remove(&mut self, terms: &BTreeMap<String, u32>, term_len: u32) {
        for t in terms.keys() {
            if let Some(e) = self.df.get_mut(t) {
                *e -= 1;
                if *e == 0 {
                    self.df.remove(t);
                }
            }
        }
        self.total_term_len = self.total_term_len.saturating_sub(term_len as usize);
        self.active = self.active.saturating_sub(1);
    }

    /// Is this occurrence revoked at the authority boundary?
    fn occurrence_revoked(&self, occurrence: &str) -> bool {
        self.revoked_occurrences.contains(occurrence)
    }

    /// Upsert one record. Idempotent: same key + same digest is a no-op and
    /// never changes visibility. A record whose occurrence is revoked is
    /// born revoked — an upsert never grants visibility.
    pub fn upsert(&mut self, record: MmRecord) -> Result<UpsertOutcome, String> {
        record.validate()?;
        let key = record.item_key();
        let digest = record.digest();
        if let Some(item) = self.items.get(&key)
            && item.digest == digest
        {
            return Ok(UpsertOutcome::Unchanged);
        }
        let (terms, term_len) = Self::term_counts(&record.text);
        let revoked = self.occurrence_revoked(&record.occurrence)
            || self.items.get(&key).map(|i| i.revoked).unwrap_or(false);
        if let Some(old) = self.items.remove(&key)
            && !old.revoked
        {
            self.stats_remove(&old.terms, old.term_len);
        }
        self.epoch += 1;
        let indexed_epoch = self.epoch;
        let item = Item {
            record,
            digest: digest.clone(),
            indexed_epoch,
            vector: None,
            revoked,
            terms,
            term_len,
        };
        if !item.revoked {
            self.stats_add(&item.terms, item.term_len);
        }
        self.items.insert(key.clone(), item);
        // The external encode job is (re)stamped with the new digest and
        // epoch, superseding any older pending job for this item.
        self.pending.insert(
            key,
            PendingJob {
                digest,
                epoch: indexed_epoch,
            },
        );
        Ok(UpsertOutcome::Changed)
    }

    /// Revoke one occurrence (review exclusion). Idempotent. Recorded in
    /// the occurrence registry even when the occurrence has no items yet,
    /// so a later upsert cannot resurrect it. Returns the number of items
    /// newly revoked.
    pub fn revoke(&mut self, occurrence: &str) -> usize {
        let mut changed = 0;
        let newly_registered = self.revoked_occurrences.insert(occurrence.to_string());
        let keys: Vec<String> = self
            .items
            .iter()
            .filter(|(_, i)| i.record.occurrence == occurrence && !i.revoked)
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            if let Some(item) = self.items.get_mut(&k) {
                item.revoked = true;
                let (terms, term_len) = (item.terms.clone(), item.term_len);
                self.stats_remove(&terms, term_len);
                changed += 1;
            }
        }
        if changed > 0 || newly_registered {
            self.epoch += 1;
        }
        changed
    }

    /// Lift a revocation — the canonical user reauthorization. Idempotent.
    /// Vectors are retained, so no new job is needed. Returns the number of
    /// items newly un-revoked.
    pub fn unrevoke(&mut self, occurrence: &str) -> usize {
        let mut changed = 0;
        let was_registered = self.revoked_occurrences.remove(occurrence);
        let keys: Vec<String> = self
            .items
            .iter()
            .filter(|(_, i)| i.record.occurrence == occurrence && i.revoked)
            .map(|(k, _)| k.clone())
            .collect();
        for k in keys {
            if let Some(item) = self.items.get_mut(&k) {
                item.revoked = false;
                let (terms, term_len) = (item.terms.clone(), item.term_len);
                self.stats_add(&terms, term_len);
                changed += 1;
            }
        }
        if changed > 0 || was_registered {
            self.epoch += 1;
        }
        changed
    }

    /// Hard-delete every item and pending job of one occurrence. Other
    /// occurrences of the same blob are untouched. The occurrence-level
    /// revocation is *kept*: deletion never lifts it, only `unrevoke` does,
    /// so a deleted occurrence cannot be resurrected by a later upsert.
    /// Idempotent.
    pub fn delete(&mut self, occurrence: &str) -> usize {
        let keys: Vec<String> = self
            .items
            .iter()
            .filter(|(_, i)| i.record.occurrence == occurrence)
            .map(|(k, _)| k.clone())
            .collect();
        let mut removed = 0;
        for k in &keys {
            if let Some(item) = self.items.remove(k) {
                if !item.revoked {
                    self.stats_remove(&item.terms, item.term_len);
                }
                removed += 1;
            }
            self.pending.remove(k);
        }
        if removed > 0 {
            self.epoch += 1;
        }
        removed
    }

    /// Declare the external model space (e.g. an on-device EmbeddingGemma2).
    /// The index never runs the model; it only records the space identity
    /// and admits externally computed vectors that prove they belong to
    /// it. A space that declares the current one compatible keeps every
    /// stored embedding (no re-queue); anything else invalidates all
    /// vectors and re-queues every item. Re-registering the identical
    /// space is a no-op.
    pub fn register_space(&mut self, space: ModelSpace) -> Result<SpaceOutcome, String> {
        space.validate()?;
        let outcome = match &self.space {
            None => SpaceOutcome::Registered,
            Some(cur) if cur.space_digest() == space.space_digest() => {
                return Ok(SpaceOutcome::Unchanged);
            }
            Some(cur) if space.accepts(cur) => SpaceOutcome::CompatibleKept,
            Some(_) => SpaceOutcome::Requeued,
        };
        self.space = Some(space.clone());
        self.epoch += 1;
        match outcome {
            SpaceOutcome::Registered | SpaceOutcome::Requeued => {
                let keys: Vec<String> = self.items.keys().cloned().collect();
                for k in keys {
                    if let Some(item) = self.items.get_mut(&k) {
                        item.vector = None;
                        self.pending.insert(
                            k,
                            PendingJob {
                                digest: item.digest.clone(),
                                epoch: item.indexed_epoch,
                            },
                        );
                    }
                }
            }
            SpaceOutcome::CompatibleKept => {
                // Embeddings stay verbatim; they are re-labeled into the
                // new space they were declared compatible with.
                let new_digest = space.space_digest();
                for item in self.items.values_mut() {
                    if let Some(v) = &mut item.vector {
                        v.space_digest = new_digest.clone();
                        v.model_version = space.version;
                    }
                }
            }
            SpaceOutcome::Unchanged => {}
        }
        Ok(outcome)
    }

    /// Admit one external encode-job completion. Every provenance field
    /// must match the current index state, otherwise the completion fails
    /// closed and the index is left untouched:
    /// - the item must exist (occurrence + projection digest + span) and
    ///   its record owner must equal the claimed owner;
    /// - the occurrence must not be revoked (no vector for revoked
    ///   occurrences; a vector never grants visibility anyway);
    /// - `original_digest` must equal the current record digest and
    ///   `epoch` the current `indexed_epoch`, so stale, reordered or
    ///   superseded delayed completions are rejected;
    /// - `space_digest` and the model ref must equal the current space,
    ///   and `projection_digest` the record's projection digest;
    /// - the role must be `document`;
    /// - the values must have exactly the space dim, be finite and
    ///   L2-normalized.
    pub fn submit_vector(&mut self, submission: &VectorSubmission) -> Result<Value, String> {
        let space = self
            .space
            .as_ref()
            .ok_or("No model space registered; register_space first.")?;
        let owner_prefix = format!("{}/", submission.owner);
        if !submission.occurrence.starts_with(&owner_prefix) {
            return Err(
                "Submission occurrence must be '{owner}/{local_id}' for the claimed owner.".into(),
            );
        }
        let key = item_key(
            &submission.occurrence,
            &submission.projection_digest,
            &submission.span,
        );
        let item = self
            .items
            .get(&key)
            .ok_or("Unknown item for this occurrence/projection/span.")?;
        if item.record.owner != submission.owner {
            return Err("Owner mismatch: submission owner is not the item's owner.".into());
        }
        if item.record.projection.digest != submission.projection_digest {
            return Err("Projection digest mismatch.".into());
        }
        if self.occurrence_revoked(&submission.occurrence) || item.revoked {
            return Err(
                "Occurrence is revoked; no vector is admitted for a revoked occurrence.".into(),
            );
        }
        let v = &submission.vector;
        if v.original_digest != item.digest {
            return Err(
                "Stale completion: original_digest does not match the current record version."
                    .into(),
            );
        }
        if v.epoch != item.indexed_epoch {
            return Err("Stale completion: epoch does not match the current indexed epoch.".into());
        }
        if v.projection_digest != item.record.projection.digest {
            return Err("Projection digest mismatch.".into());
        }
        if v.space_digest != space.space_digest() {
            return Err(
                "Incompatible space: space_digest does not match the registered model space."
                    .into(),
            );
        }
        if v.model.name != space.name || v.model.version != space.version {
            return Err(
                "Model mismatch: vector was not produced by the registered model version.".into(),
            );
        }
        if v.role != VectorRole::Document {
            return Err("Item vectors must have role 'document'; query vectors are only admitted by the search op.".into());
        }
        let values = vector::admit_values(&v.values, space.dim)?;
        let vd = vector::vector_digest(&values);
        let stored = StoredVector {
            values,
            role: v.role,
            space_digest: v.space_digest.clone(),
            model_version: space.version,
            digest: vd.clone(),
            original_digest: item.digest.clone(),
            epoch: item.indexed_epoch,
        };
        let item = self.items.get_mut(&key).expect("item exists");
        item.vector = Some(stored);
        self.pending.remove(&key);
        self.epoch += 1;
        Ok(json!({
            "key": key,
            "state": "admitted",
            "vector_digest": vd,
            "space_digest": space.space_digest(),
            "model_version": space.version,
            "epoch": item.indexed_epoch,
        }))
    }

    /// List up to `limit` pending external encode jobs (key order) for
    /// non-revoked items, with everything the host needs to run the model:
    /// the original text, projection digest, record digest and epoch.
    /// This is a listing, not an execution: the index never encodes.
    pub fn pending_jobs(&self, limit: usize) -> Vec<Value> {
        let limit = limit.clamp(1, MAX_JOB_LIMIT);
        self.pending
            .iter()
            .filter(|(k, _)| {
                self.items
                    .get(*k)
                    .map(|i| !i.revoked && !self.occurrence_revoked(&i.record.occurrence))
                    .unwrap_or(false)
            })
            .take(limit)
            .map(|(k, job)| {
                let i = &self.items[k];
                json!({
                    "key": k,
                    "occurrence": i.record.occurrence,
                    "owner": i.record.owner,
                    "blob": i.record.blob,
                    "modality": i.record.modality,
                    "projection_digest": i.record.projection.digest,
                    "span": i.record.span,
                    "text": i.record.text,
                    "original_digest": job.digest,
                    "epoch": job.epoch,
                })
            })
            .collect()
    }

    fn eligible<'a>(&'a self, owners: &[String]) -> Vec<(&'a String, &'a Item)> {
        self.items
            .iter()
            .filter(|(_, it)| {
                !it.revoked
                    && !self.occurrence_revoked(&it.record.occurrence)
                    && (owners.is_empty() || owners.iter().any(|o| o == &it.record.owner))
            })
            .collect()
    }

    /// Admit a query vector for the dense channel. Same space/dim/finite/
    /// normalized checks as item vectors, plus role `query`: a query
    /// vector only ever meets document vectors, never another query or a
    /// document-role vector.
    fn admit_query_vector(&self, qv: &QueryVector) -> Result<Vec<f32>, String> {
        let space = self
            .space
            .as_ref()
            .ok_or("No model space registered; register_space first.")?;
        if qv.space_digest != space.space_digest() {
            return Err("Incompatible space: query vector space_digest does not match the registered model space.".into());
        }
        if qv.model.name != space.name || qv.model.version != space.version {
            return Err(
                "Model mismatch: query vector was not produced by the registered model version."
                    .into(),
            );
        }
        if qv.role != VectorRole::Query {
            return Err("query_vector must have role 'query'.".into());
        }
        vector::admit_values(&qv.values, space.dim)
    }

    /// Hybrid search: fuse lexical + dense + bounded structural channels
    /// over eligible items via reciprocal rank fusion. The dense channel
    /// runs only when a model space is registered and a valid query vector
    /// is supplied; without an adapter the product searches lexical and
    /// graph only. Similarity only suggests candidates; every hit is
    /// `role: "candidate"`.
    pub fn search(
        &self,
        query: &str,
        k: usize,
        owners: &[String],
        query_vector: Option<&QueryVector>,
    ) -> Result<Vec<Hit<'_>>, String> {
        let k = k.clamp(1, MAX_K);
        let qtokens = tokenize(query, QUERY_CAP, MAX_QUERY_TERMS).unwrap_or_default();
        if qtokens.is_empty() {
            return Ok(Vec::new());
        }
        let qset: BTreeSet<&str> = qtokens.iter().map(String::as_str).collect();

        // Lexical channel: BM25 over precomputed item term counts.
        let filtered = !owners.is_empty();
        let (n, df, total_len) = if filtered {
            let mut df = BTreeMap::new();
            let mut n = 0usize;
            let mut total = 0usize;
            for (_, it) in self.eligible(owners) {
                n += 1;
                total += it.term_len as usize;
                for t in it.terms.keys() {
                    *df.entry(t.clone()).or_insert(0) += 1;
                }
            }
            (n, df, total)
        } else {
            (self.active, self.df.clone(), self.total_term_len)
        };
        let avg = total_len as f64 / n.max(1) as f64;
        let mut lexical: Vec<(&str, f64)> = Vec::new();
        for (key, it) in self.eligible(owners) {
            let mut score = 0.0f64;
            for t in &qset {
                let Some(c) = it.terms.get(*t) else { continue };
                let freq = *df.get(*t).unwrap_or(&0) as f64;
                let tf = *c as f64;
                score += ((n as f64 - freq + 0.5) / (freq + 0.5) + 1.0).ln() * tf * (BM25_K1 + 1.0)
                    / (tf + BM25_K1 * (1.0 - BM25_B + BM25_B * it.term_len as f64 / avg.max(1.0)));
            }
            if score > 0.0 {
                lexical.push((key.as_str(), score));
            }
        }
        lexical.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
        lexical.truncate(LEXICAL_MAX);

        // Dense channel: real cosine over externally admitted vectors.
        // Only document-role vectors of the current space whose epoch still
        // matches the committed record version are comparable; a query
        // vector only ever meets document vectors.
        let mut dense: Vec<(&str, f64)> = Vec::new();
        if let Some(qv) = query_vector {
            let q = self.admit_query_vector(qv)?;
            let space_digest = self
                .space
                .as_ref()
                .map(|s| s.space_digest())
                .unwrap_or_default();
            for (key, it) in self.eligible(owners) {
                if let Some(v) = &it.vector {
                    if v.role != VectorRole::Document
                        || v.space_digest != space_digest
                        || v.epoch != it.indexed_epoch
                        || v.original_digest != it.digest
                    {
                        continue;
                    }
                    let sim = vector::cosine(&q, &v.values);
                    if sim >= DENSE_MIN_SIM {
                        dense.push((key.as_str(), sim));
                    }
                }
            }
            dense.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
            dense.truncate(DENSE_MAX);
        }

        // Bounded structural channel: reply / same-reference edges, same
        // owner only, at most STRUCTURAL_BUDGET traversals from the seeds.
        let structural = self.structural(owners, &lexical, &dense);

        // Reciprocal rank fusion over eligible items only.
        fn admit<'x>(
            fused: &mut BTreeMap<&'x str, (f64, Vec<&'static str>, Option<f64>)>,
            key: &'x str,
            channel: &'static str,
            rank: usize,
            sim: Option<f64>,
        ) {
            let w = match channel {
                "lexical" => W_LEXICAL,
                "dense" => W_DENSE,
                _ => W_STRUCTURAL,
            };
            let e = fused.entry(key).or_insert((0.0, Vec::new(), None));
            e.0 += w / (RRF_K + rank as f64 + 1.0);
            if !e.1.contains(&channel) {
                e.1.push(channel);
            }
            if sim.is_some() {
                e.2 = sim;
            }
        }
        let mut fused: BTreeMap<&str, (f64, Vec<&'static str>, Option<f64>)> = BTreeMap::new();
        for (rank, (key, _)) in lexical.iter().enumerate() {
            admit(&mut fused, key, "lexical", rank, None);
        }
        for (rank, (key, sim)) in dense.iter().enumerate() {
            admit(&mut fused, key, "dense", rank, Some(*sim));
        }
        for (rank, (key, _hop)) in structural.iter().enumerate() {
            admit(&mut fused, key, "structural", rank, None);
        }
        let mut ranked: Vec<(&str, f64, Vec<&'static str>, Option<f64>)> = fused
            .into_iter()
            .map(|(k, (s, ch, sim))| (k, s, ch, sim))
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
        Ok(ranked
            .into_iter()
            .take(k)
            .map(|(key, score, channels, similarity)| Hit {
                key,
                item: &self.items[key],
                score,
                channels,
                similarity,
            })
            .collect())
    }

    /// BFS over same-owner structural edges from the lexical/dense seeds,
    /// bounded by [`STRUCTURAL_BUDGET`] traversals. Every adjacency map is
    /// keyed by `(owner, …)`, so expansion can never bridge owners even
    /// when anchors or occurrence strings look alike. Returns (key, hop)
    /// in deterministic discovery order (hop, then key).
    fn structural<'a>(
        &'a self,
        owners: &[String],
        lexical: &[(&'a str, f64)],
        dense: &[(&'a str, f64)],
    ) -> Vec<(&'a str, u32)> {
        let eligible: BTreeSet<&str> = self
            .eligible(owners)
            .into_iter()
            .map(|(k, _)| k.as_str())
            .collect();
        if eligible.is_empty() {
            return Vec::new();
        }
        // Adjacency maps, same owner only by construction.
        let mut by_msg: BTreeMap<(&str, &str), Vec<&str>> = BTreeMap::new();
        let mut by_ref: BTreeMap<(&str, &str), Vec<&str>> = BTreeMap::new();
        let mut by_occ: BTreeMap<(&str, &str), Vec<&str>> = BTreeMap::new();
        for (key, it) in self.eligible(owners) {
            let owner = it.record.owner.as_str();
            let a = &it.record.anchors;
            if !a.message_id.is_empty() {
                by_msg
                    .entry((owner, a.message_id.as_str()))
                    .or_default()
                    .push(key);
            }
            if !a.reference.is_empty() {
                by_ref
                    .entry((owner, a.reference.as_str()))
                    .or_default()
                    .push(key);
            }
            by_occ
                .entry((owner, it.record.occurrence.as_str()))
                .or_default()
                .push(key);
        }
        let neighbors = |key: &str| -> Vec<&str> {
            let it = &self.items[key];
            let owner = it.record.owner.as_str();
            let a = &it.record.anchors;
            let mut out: Vec<&str> = Vec::new();
            if !a.parent.is_empty() {
                if let Some(v) = by_msg.get(&(owner, a.parent.as_str())) {
                    out.extend(v.iter().copied());
                }
                if let Some(v) = by_occ.get(&(owner, a.parent.as_str())) {
                    out.extend(v.iter().copied());
                }
            }
            if !a.reference.is_empty()
                && let Some(v) = by_ref.get(&(owner, a.reference.as_str()))
            {
                out.extend(v.iter().copied());
            }
            out.into_iter()
                .filter(|k| *k != key && eligible.contains(k))
                .collect()
        };
        // Seeds: lexical + dense hits, ranked by best channel rank.
        let mut seed_rank: BTreeMap<&str, usize> = BTreeMap::new();
        for (rank, (key, _)) in lexical.iter().enumerate() {
            seed_rank.entry(key).or_insert(rank);
        }
        for (rank, (key, _)) in dense.iter().enumerate() {
            seed_rank
                .entry(key)
                .and_modify(|r| *r = (*r).min(rank))
                .or_insert(rank);
        }
        let mut seeds: Vec<&str> = seed_rank.keys().copied().collect();
        seeds.sort_by_key(|k| (seed_rank[k], *k));
        seeds.truncate(SEED_CAP);
        let mut visited: BTreeSet<&str> = seeds.iter().copied().collect();
        let mut out: Vec<(&str, u32)> = Vec::new();
        let mut budget = STRUCTURAL_BUDGET;
        let mut queue: VecDeque<(&str, u32)> = seeds.iter().map(|k| (*k, 0)).collect();
        while let Some((key, hop)) = queue.pop_front() {
            let mut next_hop: Vec<&str> = neighbors(key);
            next_hop.sort_unstable();
            for nb in next_hop {
                if budget == 0 {
                    break;
                }
                if visited.contains(nb) {
                    continue;
                }
                visited.insert(nb);
                budget -= 1;
                out.push((nb, hop + 1));
                queue.push_back((nb, hop + 1));
            }
        }
        out.sort_by(|a, b| a.1.cmp(&b.1).then(a.0.cmp(b.0)));
        out
    }

    /// Adapter-visible status: schema version, epoch, model space, counts,
    /// revoked occurrences, the pending external job queue, an item sample
    /// and the auditable fusion configuration.
    pub fn status(&self) -> Value {
        let pending = self
            .pending
            .iter()
            .filter(|(k, _)| {
                self.items
                    .get(*k)
                    .map(|i| !i.revoked && !self.occurrence_revoked(&i.record.occurrence))
                    .unwrap_or(false)
            })
            .count();
        let revoked = self.items.values().filter(|i| i.revoked).count();
        let vectors = self.items.values().filter(|i| i.vector.is_some()).count();
        let jobs: Vec<Value> = self
            .pending
            .iter()
            .filter(|(k, _)| {
                self.items
                    .get(*k)
                    .map(|i| !i.revoked && !self.occurrence_revoked(&i.record.occurrence))
                    .unwrap_or(false)
            })
            .take(STATUS_ITEM_SAMPLE)
            .map(|(k, j)| {
                json!({
                    "key": k,
                    "state": "pending",
                    "original_digest": j.digest,
                    "epoch": j.epoch,
                })
            })
            .collect();
        let items: Vec<Value> = self
            .items
            .iter()
            .take(STATUS_ITEM_SAMPLE)
            .map(|(k, i)| {
                json!({
                    "key": k,
                    "occurrence": i.record.occurrence,
                    "owner": i.record.owner,
                    "blob": i.record.blob,
                    "modality": i.record.modality,
                    "span": i.record.span,
                    "digest": i.digest,
                    "indexed_epoch": i.indexed_epoch,
                    "revoked": i.revoked,
                    "vector": i.vector.is_some(),
                    "vector_digest": i.vector.as_ref().map(|v| v.digest.clone()).unwrap_or_default(),
                    "vector_space_digest": i.vector.as_ref().map(|v| v.space_digest.clone()).unwrap_or_default(),
                    "vector_role": i.vector.as_ref().map(|v| v.role),
                    "vector_epoch": i.vector.as_ref().map(|v| v.epoch).unwrap_or(0),
                    "term_len": i.term_len,
                })
            })
            .collect();
        json!({
            "schema": INDEX_SCHEMA_VERSION,
            "epoch": self.epoch,
            "space": self.space.as_ref().map(|s| json!({
                "name": s.name,
                "version": s.version,
                "dim": s.dim,
                "normalization": s.normalization,
                "compatible_with": s.compatible_with,
                "space_digest": s.space_digest(),
            })),
            "items": self.items.len(),
            "active": self.active,
            "revoked": revoked,
            "revoked_occurrences": self.revoked_occurrences.iter().collect::<Vec<_>>(),
            "vectors": vectors,
            "df_terms": self.df.len(),
            "pending": pending,
            "jobs": jobs,
            "items_sample": items,
            "fusion": {
                "channels": ["lexical", "dense", "structural"],
                "rrf_k": RRF_K,
                "weights": {"lexical": W_LEXICAL, "dense": W_DENSE, "structural": W_STRUCTURAL},
                "dense_min_sim": DENSE_MIN_SIM,
                "dense_max": DENSE_MAX,
                "lexical_max": LEXICAL_MAX,
                "seed_cap": SEED_CAP,
                "structural_budget": STRUCTURAL_BUDGET,
                "eligible": "owned, non-revoked items of the searched owners only; dense requires a registered model space and an admitted query vector",
            },
        })
    }
}
