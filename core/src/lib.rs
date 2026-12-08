//! All evidence decisions are local. The WASM adapter has no network or disk capabilities.
mod answer;
pub mod audit;
mod locator;
pub mod mm_index;
mod passages;
mod search;
mod source;
pub mod splash;
/// Native persistent encrypted context store (VADR-002/005/013). Only
/// compiled off-wasm: the WASM host has no disk and keeps the RAM desk.
#[cfg(not(target_arch = "wasm32"))]
pub mod store;
pub use answer::{Answer, Row};
use base64::{Engine as _, engine::general_purpose::STANDARD};
pub use locator::{
    Locator, NO_BODY_PART, PROJECTION_VERSION, ProjectionId, Resolved, ResolvedSpan,
};
use mail_parser::mailbox::mbox::MessageIterator;
pub use mm_index::MmIndex;
pub use passages::{Passage, WINDOW_CAP};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use source::{Source, Span};
use std::collections::BTreeMap;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub struct Desk {
    sources: BTreeMap<String, Source>,
    /// Monotonic desk generation. Every mutation bumps it so a Splash reply
    /// prepared against an older review state is recognized as stale.
    epoch: u64,
    /// Pinned on-device engine identity, set by the host (default: the Mac
    /// resident model). Every prepare/models/commit check uses this pin.
    engine_pin: Option<splash::EnginePin>,
    /// Rust-owned incremental multimodal evidence index. Mail ingestion
    /// upserts one bounded item per body window; review exclusion revokes
    /// the occurrence, removal deletes it, restore rebuilds it.
    mm: mm_index::MmIndex,
}

impl Default for Desk {
    fn default() -> Self {
        Desk {
            sources: BTreeMap::new(),
            epoch: 0,
            engine_pin: None,
            mm: mm_index::MmIndex::new(),
        }
    }
}

impl Desk {
    fn touch(&mut self) {
        self.epoch += 1;
    }

    /// The pinned engine identity for this desk (default when unset).
    pub fn engine_pin(&self) -> splash::EnginePin {
        self.engine_pin
            .clone()
            .unwrap_or_else(splash::EnginePin::default_pin)
    }

    /// Pin the on-device engine identity (`{"model":..., "sha256"?:...}`).
    /// Called by the host only — a native Android host passes the identity of
    /// the model file it verified against its provenance manifest; the web
    /// host leaves the default Mac pin. Not part of the archive format.
    pub fn set_engine_pin(&mut self, pin_json: &str) -> Result<(), String> {
        let pin: splash::EnginePin =
            serde_json::from_str(pin_json).map_err(|_| "Invalid engine pin.".to_string())?;
        splash::EnginePin::validate(&pin.model, &pin.sha256)?;
        self.engine_pin = Some(pin);
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Archive {
    version: u8,
    sources: Vec<Item>,
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Item {
    eml: String,
    reviewed: bool,
}

impl Desk {
    pub fn import(&mut self, data: &[u8], mbox: bool, reviewed: bool) -> Result<usize, String> {
        if data.len() > 8 * 1024 * 1024 {
            return Err("Import limit is 8 MiB.".into());
        }
        let mut batch = BTreeMap::new();
        let mut stage = |raw: Vec<u8>| -> Result<(), String> {
            let doc = Source::parse(raw, reviewed)?;
            if !self.sources.contains_key(&doc.meta.id) {
                batch.insert(doc.meta.id.clone(), doc);
            }
            if self.sources.len() + batch.len() > 256 {
                return Err("Reference vault limit is 256 messages.".into());
            }
            Ok(())
        };
        if mbox {
            if !data.starts_with(b"From ") {
                return Err("Missing mbox envelope.".into());
            }
            for item in MessageIterator::new(data) {
                stage(item.map_err(|e| e.to_string())?.contents().to_vec())?;
            }
        } else {
            stage(data.to_vec())?;
        }
        let bytes: usize = self
            .sources
            .values()
            .chain(batch.values())
            .map(|s| s.raw.len())
            .sum();
        if bytes > 12 * 1024 * 1024 {
            return Err("Reference vault limit is 12 MiB.".into());
        }
        let added = batch.len();
        // Index before append: `append` drains `batch`.
        for doc in batch.values() {
            self.index_source(doc);
        }
        self.sources.append(&mut batch);
        self.touch();
        Ok(added)
    }
    /// Upsert the bounded body windows of one parsed source into the
    /// multimodal index under its own occurrence (`desk/<source hash>`).
    /// Records derived from a parsed source always validate; a failure here
    /// is a bug and panics loudly instead of dropping evidence silently.
    fn index_source(&mut self, doc: &Source) {
        let occurrence = format!("{}/{}", mm_index::DESK_OWNER, doc.meta.id);
        let mut records = Vec::new();
        passages::each_window(&doc.body, &mut |start, end| {
            if records.len() >= mm_index::MAX_ITEMS_PER_SOURCE {
                return;
            }
            let text = doc.body[start..end].trim().to_string();
            if text.is_empty() {
                return;
            }
            records.push(mm_index::MmRecord {
                schema: mm_index::INDEX_SCHEMA_VERSION,
                occurrence: occurrence.clone(),
                owner: mm_index::DESK_OWNER.into(),
                blob: doc.meta.id.clone(),
                modality: mm_index::Modality::Text,
                projection: doc.projection.clone(),
                span: mm_index::TypedSpan::Utf8 { start, end },
                text,
                anchors: mm_index::Anchors {
                    reference: doc.reference.clone(),
                    message_id: doc.message_id.clone(),
                    parent: doc.parent.clone(),
                },
            });
        });
        for r in records {
            self.mm.upsert(r).expect("derived record must validate");
        }
        // Mirror the canonical review state into the index's occurrence
        // authority: an unreviewed import starts revoked, a reviewed one is
        // un-revoked (the only way to lift a revocation).
        if doc.meta.reviewed {
            self.mm.unrevoke(&occurrence);
        } else {
            self.mm.revoke(&occurrence);
        }
    }
    /// Hybrid search over the multimodal index, failing closed against the
    /// current source set: mail-derived hits must still resolve via
    /// [`Desk::resolve_locator`], excluded or removed sources never appear.
    /// A hit is treated as mail-derived only when it is genuinely desk-owned
    /// (`owner == "desk"` and `occurrence == "desk/{blob}"`); anything else
    /// is a self-contained adapter record and never borrows desk evidence.
    fn run_mm_search(
        &mut self,
        query: &str,
        k: usize,
        owners: &[String],
        query_vector: Option<&mm_index::QueryVector>,
    ) -> Result<Value, String> {
        let hits = self.mm.search(query, k, owners, query_vector)?;
        let mut out = Vec::new();
        for h in &hits {
            let rec = h.record();
            let desk_occ = rec.owner == mm_index::DESK_OWNER
                && rec.occurrence == format!("{}/{}", mm_index::DESK_OWNER, rec.blob);
            match self.sources.get(&rec.blob) {
                Some(src) if desk_occ && src.meta.reviewed => {
                    let mut v = h.to_value();
                    if let mm_index::TypedSpan::Utf8 { start, end } = &rec.span {
                        v["desk_locator"] = json!(Locator {
                            source: src.meta.id.clone(),
                            projection: src.projection.clone(),
                            start: *start,
                            end: *end,
                        });
                    }
                    out.push(v);
                }
                // Desk-owned but the source is gone or excluded: fail closed
                // and drop the hit.
                _ if desk_occ => continue,
                // Adapter-submitted record: self-contained, no desk source to
                // check, never carries a desk locator.
                _ => out.push(h.to_value()),
            }
        }
        Ok(json!(out))
    }
    fn docs(&self, scope: &str) -> Vec<&Source> {
        let mut docs: Vec<_> = self
            .sources
            .values()
            .filter(|d| d.meta.reviewed && !d.reference.is_empty() && d.scope() == scope)
            .collect();
        docs.sort_by_key(|s| (s.meta.time, &s.meta.id));
        docs
    }
    pub fn answer(&self, scope: &str, q: &str, tier: &str) -> Answer {
        answer::ask(&self.docs(scope), q, tier)
    }
    /// General-purpose correspondence audit over reviewed sources: explicit
    /// requests with answered / unresolved / uncertain status and original
    /// evidence spans carrying versioned locators. `filter` selects threads
    /// by keyword; `question` adapts the answer to still-needing-a-reply
    /// (unresolved + uncertain) / answered / all items.
    pub fn audit_report(&self, filter: &str, question: &str) -> audit::Audit {
        let docs: Vec<&Source> = self.sources.values().collect();
        audit::run(&docs, filter, question)
    }
    /// Latest-message and lexical BM25 baselines over the same reviewed sources.
    pub fn audit_baselines(&self) -> audit::Baselines {
        let docs: Vec<&Source> = self.sources.values().collect();
        audit::baselines(&docs)
    }
    /// Typed locator resolution against the current reviewed source.
    /// Fails closed on removal, exclusion, stale projection identity or an
    /// invalid span; on success returns the original source plus the
    /// validated highlight.
    pub fn resolve_locator(&self, loc: &Locator) -> Result<Resolved, String> {
        if loc.source != loc.projection.source {
            return Err("Mismatched source.".into());
        }
        let d = self
            .sources
            .get(&loc.projection.source)
            .ok_or("Source no longer exists.")?;
        locator::resolve(d, loc)
    }
    pub fn snapshot(&self) -> Value {
        let mut sources: Vec<_> = self.sources.values().map(|d| &d.meta).collect();
        sources.sort_by_key(|s| (std::cmp::Reverse(s.time), &s.id));
        let mut grouped: BTreeMap<String, Vec<&Source>> = BTreeMap::new();
        for d in self
            .sources
            .values()
            .filter(|d| d.meta.reviewed && !d.reference.is_empty())
        {
            grouped.entry(d.scope()).or_default().push(d);
        }
        let mut files:Vec<_> = grouped.into_iter().map(|(key,mut docs)|{
            docs.sort_by_key(|d|(d.meta.time,&d.meta.id));
            let first=docs[0];
            let title=docs.iter().find(|d|!d.title.is_empty()).map(|d|d.title.as_str()).unwrap_or(first.meta.subject.as_str());
            json!({"key":key,"title":title,"reference":first.reference,"sender":first.meta.sender,"count":docs.len(),"updated":docs.last().unwrap().meta.time,"rows":answer::rows(&docs)})
        }).collect();
        files.sort_by_key(|f| std::cmp::Reverse(f["updated"].as_i64()));
        json!({"version":1,"sources":sources,"files":files})
    }
}
#[wasm_bindgen]
impl Desk {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Desk {
        Desk::default()
    }
    pub fn ingest(&mut self, data: &[u8], mbox: bool, reviewed: bool) -> Result<usize, String> {
        self.import(data, mbox, reviewed)
    }
    pub fn search(&self, query: &str) -> String {
        let docs = search::rank(self.sources.values(), query);
        serde_json::to_string(&docs.iter().map(|d| &d.meta).collect::<Vec<_>>()).unwrap()
    }
    /// Exact supporting passages from reviewed bodies, as JSON
    /// `[{"source","start","end","text","locator"}]` with UTF-8 byte
    /// intervals into the decoded body. Each `locator` carries the projection
    /// identity (source, version, MIME part, body digest) plus the span, and
    /// resolves only via [`Desk::resolve`]. Unlike [`Desk::search`], sources
    /// without a Reference or structured fields participate.
    pub fn passages(&self, query: &str) -> String {
        serde_json::to_string(&passages::retrieve(self.sources.values(), query)).unwrap()
    }
    /// Correspondence audit as JSON: requests with status, reason and reply
    /// evidence, each carrying a versioned locator that resolves only via
    /// [`Desk::resolve`] against the current reviewed source. Only reviewed
    /// sources participate.
    pub fn audit(&self, filter: &str, question: &str) -> String {
        serde_json::to_string(&self.audit_report(filter, question)).unwrap()
    }
    /// Resolve a versioned passage locator (JSON) against the current
    /// reviewed source. Returns `{"meta","body","eml","span"}` — the
    /// original source for the reader plus the validated highlight — or an
    /// error when the locator is stale, invalid, or its source is gone or
    /// excluded. Deliberate source inspection without a locator stays on
    /// [`Desk::read`].
    pub fn resolve(&self, locator: &str) -> Result<String, String> {
        let loc: Locator =
            serde_json::from_str(locator).map_err(|_| "Invalid locator.".to_string())?;
        let resolved = self.resolve_locator(&loc)?;
        Ok(serde_json::to_string(&resolved).unwrap())
    }
    pub fn overview(&self) -> String {
        self.snapshot().to_string()
    }
    pub fn query(&self, scope: &str, q: &str, tier: &str) -> String {
        serde_json::to_string(&self.answer(scope, q, tier)).unwrap()
    }
    pub fn read(&self, id: &str) -> Result<String, String> {
        let d = self.sources.get(id).ok_or("Source no longer exists.")?;
        Ok(json!({"meta":d.meta,"body":d.body,"eml":STANDARD.encode(&d.raw)}).to_string())
    }
    pub fn review(&mut self, id: &str, include: bool) -> Result<(), String> {
        self.sources
            .get_mut(id)
            .ok_or("Unknown source.")?
            .meta
            .reviewed = include;
        let occurrence = format!("{}/{}", mm_index::DESK_OWNER, id);
        if include {
            self.mm.unrevoke(&occurrence);
        } else {
            self.mm.revoke(&occurrence);
        }
        self.touch();
        Ok(())
    }
    pub fn remove(&mut self, id: &str) {
        self.sources.remove(id);
        self.mm.delete(&format!("{}/{}", mm_index::DESK_OWNER, id));
        self.touch();
    }
    /// Reachable hybrid search over the multimodal evidence index (JSON
    /// array of candidate hits; mail-derived hits carry a `desk_locator`
    /// that resolves via [`Desk::resolve`]). `k == 0` selects the default
    /// bound. Without a registered model space this is lexical + bounded
    /// graph only — never a token-hash dense channel. Fails closed to `[]`.
    pub fn mm_search(&mut self, query: &str, k: u32) -> String {
        let k = if k == 0 {
            mm_index::DEFAULT_K
        } else {
            k as usize
        };
        self.run_mm_search(query, k, &[], None)
            .map(|v| v.to_string())
            .unwrap_or_else(|_| "[]".to_string())
    }
    /// Typed adapter record/operation contract of the multimodal index:
    /// `status`, `schema`, `upsert`, `revoke`, `unrevoke`, `delete`,
    /// `register_space`, `submit_vector`, `pending_jobs`, `search` (with an
    /// optional `query_vector`). Strict JSON in, typed JSON out; every
    /// failure is an Err, never a partial record.
    pub fn mm_operate(&mut self, op: &str) -> Result<String, String> {
        use mm_index::Operation;
        match mm_index::parse_operation(op)? {
            Operation::Status => Ok(self.mm.status().to_string()),
            Operation::Schema => Ok(mm_index::contract_schema().to_string()),
            Operation::Upsert { record } => {
                let outcome = self.mm.upsert(*record)?;
                Ok(json!({"outcome": match outcome {
                    mm_index::UpsertOutcome::Changed => "changed",
                    mm_index::UpsertOutcome::Unchanged => "unchanged",
                }})
                .to_string())
            }
            Operation::Revoke { occurrence } => {
                Ok(json!({"revoked": self.mm.revoke(&occurrence)}).to_string())
            }
            Operation::Unrevoke { occurrence } => {
                Ok(json!({"unrevoked": self.mm.unrevoke(&occurrence)}).to_string())
            }
            Operation::Delete { occurrence } => {
                Ok(json!({"deleted": self.mm.delete(&occurrence)}).to_string())
            }
            Operation::RegisterSpace { space } => {
                let outcome = self.mm.register_space(space)?;
                Ok(json!({
                    "outcome": match outcome {
                        mm_index::SpaceOutcome::Unchanged => "unchanged",
                        mm_index::SpaceOutcome::Registered => "registered",
                        mm_index::SpaceOutcome::CompatibleKept => "compatible-kept",
                        mm_index::SpaceOutcome::Requeued => "requeued",
                    },
                    "space_digest": self.mm.space().map(|s| s.space_digest()),
                })
                .to_string())
            }
            Operation::SubmitVector { submission } => {
                Ok(self.mm.submit_vector(&submission)?.to_string())
            }
            Operation::PendingJobs { limit } => {
                Ok(json!({"jobs": self.mm.pending_jobs(limit)}).to_string())
            }
            Operation::Search {
                query,
                k,
                owners,
                query_vector,
            } => Ok(self
                .run_mm_search(&query, k, &owners, query_vector.as_ref())?
                .to_string()),
        }
    }
    pub fn archive(&self) -> String {
        serde_json::to_string(&Archive {
            version: 1,
            sources: self
                .sources
                .values()
                .map(|s| Item {
                    eml: STANDARD.encode(&s.raw),
                    reviewed: s.meta.reviewed,
                })
                .collect(),
        })
        .unwrap()
    }
    /// Prepare a bounded Splash request (JSON) for `question` at the named
    /// effort level ("instant" | "default" | "think"): filtered question,
    /// eligible reviewed excerpts with versioned locators, exact prompt,
    /// effort-bounded sampling parameters and the current desk epoch.
    pub fn splash_prepare(&self, question: &str, effort: &str) -> Result<String, String> {
        splash::prepare(self, question, effort, None)
    }
    /// Same as [`Desk::splash_prepare`], plus a bounded prior conversation of
    /// the same thread (`history_json`: a JSON array of
    /// `{"role": "user"|"assistant", "content": ...}`; `""` means no history).
    /// The history is carried in the prompt as context marked NOT evidence —
    /// the EXCERPTS stay the sole evidence pool — and is capped/truncated in
    /// Rust (last 3 turns, 1,500 bytes total, dropped first under the prompt
    /// cap). Malformed history fails closed.
    pub fn splash_prepare_history(
        &self,
        question: &str,
        effort: &str,
        history_json: &str,
    ) -> Result<String, String> {
        splash::prepare(self, question, effort, Some(history_json))
    }
    /// Same as [`Desk::splash_prepare_history`], plus retrieval hints
    /// (`hint_ids_json`: a JSON array of source ids — e.g. the reviewed
    /// external ids the Android host's on-device hybrid vault search
    /// returned for this question; ING-598 / VADR-018). Hints only merge
    /// CURRENT reviewed desk sources into the candidate excerpt pool:
    /// unknown/unreviewed ids are ignored, every excerpt keeps its exact
    /// versioned locator, and `splash_commit` re-derives and verifies the
    /// identical list. `""` means no hints (identical to
    /// `splash_prepare_history`). Malformed hints fail closed.
    pub fn splash_prepare_with_hints(
        &self,
        question: &str,
        effort: &str,
        history_json: &str,
        hint_ids_json: &str,
    ) -> Result<String, String> {
        splash::prepare_with_hints(
            self,
            question,
            effort,
            Some(history_json),
            Some(hint_ids_json),
        )
    }
    /// Typed plan (JSON) for the single allowed query-only vocabulary
    /// expansion. Only succeeds while the original retrieval for the
    /// validated question is empty; carries no excerpts and no mail text.
    pub fn splash_expand_prepare(&self, question: &str) -> Result<String, String> {
        splash::expand_prepare(self, question, None)
    }
    /// Same as [`Desk::splash_expand_prepare`], plus the bounded prior
    /// conversation of the same thread (`history_json`; `""` means none) so
    /// the expander can resolve coreference ("that", "the Middle East one")
    /// into clean search terms. The plan still carries no excerpts and no
    /// mail text — the history is context for the rewrite only.
    pub fn splash_expand_prepare_history(
        &self,
        question: &str,
        history_json: &str,
    ) -> Result<String, String> {
        splash::expand_prepare(self, question, Some(history_json))
    }
    /// Validate a raw expansion reply against its typed plan and the current
    /// desk and return the final Prepared answer request (JSON), or Err —
    /// every failure fails closed.
    pub fn splash_expand_commit(&self, plan: &str, raw: &str) -> Result<String, String> {
        splash::expand_commit(self, plan, raw)
    }
    /// Verify a raw Splash reply against the prepared request and the
    /// current desk. Returns a typed result JSON; hard argument errors are
    /// Err, every engine-side failure is a typed status inside the JSON.
    pub fn splash_commit(&self, prepared: &str, raw: &str) -> Result<String, String> {
        splash::commit(self, prepared, raw)
    }
    /// Validate a `/v1/models` listing against the pinned engine identity;
    /// Ok(pinned model id) only when that exact model (and provenance digest,
    /// when pinned) is served.
    pub fn splash_models(&self, models: &str) -> Result<String, String> {
        splash::check_models(self, models)
    }
    /// Pin the on-device engine identity (host-supplied; see
    /// [`Desk::set_engine_pin`]).
    pub fn splash_set_engine_pin(&mut self, pin: &str) -> Result<(), String> {
        self.set_engine_pin(pin)
    }
    pub fn restore(&mut self, archive: &str) -> Result<(), String> {
        if archive.len() > 18 * 1024 * 1024 {
            return Err("Archive too large.".into());
        }
        let a: Archive = serde_json::from_str(archive).map_err(|_| "Invalid archive.")?;
        if a.version != 1 || a.sources.len() > 256 {
            return Err("Unsupported archive.".into());
        }
        let mut staged = Desk::default();
        for item in a.sources {
            staged.import(
                &STANDARD
                    .decode(item.eml)
                    .map_err(|_| "Invalid source encoding.")?,
                false,
                item.reviewed,
            )?;
        }
        let epoch = self.epoch + 1;
        let engine_pin = self.engine_pin.take();
        *self = staged;
        self.epoch = epoch;
        self.engine_pin = engine_pin;
        Ok(())
    }
}
