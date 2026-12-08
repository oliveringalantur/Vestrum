//! Adapter-facing record/operation contract of the multimodal evidence
//! index. The `schema` operation returns the machine-readable form of this
//! module ([`contract_schema`]).
//!
//! Design rules enforced here, at the boundary:
//! - Every record and operation carries the index schema version and
//!   rejects unknown fields, so a future adapter cannot silently misread a
//!   record.
//! - A record is owned by exactly one source *occurrence*:
//!   `occurrence = "{owner}/{local_id}"` referencing a shared content `blob`
//!   digest. Owner and local id may not contain `/`, so the occurrence
//!   string determines the owner uniquely — overlapping owner ids cannot
//!   collide into one occurrence. Deleting one occurrence never touches
//!   another owner's items.
//! - The `desk` owner is reserved for `Desk`-derived records; adapter
//!   upserts under it are rejected, so a caller-provided record can never
//!   borrow the desk's review state.
//! - Locators are modality-neutral typed spans ([`TypedSpan`]): UTF-8 byte
//!   intervals for text, page/bbox for paginated documents, frame/time
//!   intervals for audio and video. All are bounded.
//! - The index never computes embeddings. Vectors enter only as external
//!   job completions ([`Operation::SubmitVector`], e.g. an on-device
//!   EmbeddingGemma2 run performed by the host) and are admitted only with
//!   full provenance: original digest, owner, indexed epoch, model space
//!   digest, projection digest, query/document role and finite
//!   L2-normalized values of the declared dimension. Model names under
//!   `synthetic/` are reserved for the test-only encoder and rejected here.
//! - Similarity suggests candidates only. The contract has no merge, entity
//!   or authority operation; hits are always `role: "candidate"`.
use crate::locator::{ProjectionId, sha256_hex};
use crate::passages::WINDOW_CAP;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Version of the record/operation schema. Bump on any breaking contract
/// change; old records then fail closed at the boundary.
pub const INDEX_SCHEMA_VERSION: u32 = 2;

/// Owner used for records derived from `Desk` mail ingestion. Reserved:
/// adapter upserts may not use it.
pub const DESK_OWNER: &str = "desk";

/// Hard cap the boundary accepts for a record's text.
pub const RECORD_TEXT_CAP: usize = 8192;

/// Bounded structural budget: maximum edge traversals per search.
pub const STRUCTURAL_BUDGET: usize = 8;

const MAX_OWNER: usize = 120;
const MAX_OCCURRENCE: usize = 240;
const MAX_ANCHOR: usize = 240;
const MAX_BLOB_HEX: usize = 64;
const MAX_MODEL_NAME: usize = 120;
/// Hard cap on submitted vector length (the space dim cap is 1024).
pub const MAX_VECTOR_DIM: usize = 1024;

fn is_control_free(s: &str) -> bool {
    !s.chars().any(|c| c.is_control())
}

fn is_blob_hex(s: &str) -> bool {
    s.len() == MAX_BLOB_HEX
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_keys(obj: &Map<String, Value>, allowed: &[&str]) -> Result<(), String> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("Unknown field '{k}'."));
        }
    }
    Ok(())
}

fn get_u64(obj: &Map<String, Value>, key: &str) -> Result<u64, String> {
    obj.get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| format!("Field '{key}' must be a non-negative integer."))
}

fn get_str(obj: &Map<String, Value>, key: &str) -> Result<String, String> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| format!("Missing or invalid '{key}'."))
}

fn get_hex64(obj: &Map<String, Value>, key: &str) -> Result<String, String> {
    let s = get_str(obj, key)?;
    if !is_blob_hex(&s) {
        return Err(format!(
            "Field '{key}' must be a 64-char lowercase SHA-256 hex digest."
        ));
    }
    Ok(s)
}

/// Modality of an indexed item. Locators abstract over modality, so the
/// index never needs a modality-specific code path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Modality {
    Text,
    Document,
    Image,
    Audio,
    Video,
}

/// A modality-neutral typed locator span. Coordinates are bounded and
/// JSON-exact (bbox coordinates are per-mille of page width/height).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TypedSpan {
    /// UTF-8 byte interval into the decoded projection body.
    Utf8 { start: usize, end: usize },
    /// Page number (1-based) plus a bbox in per-mille (0..=10000) page
    /// coordinates.
    PageBbox {
        page: u32,
        x0: u32,
        y0: u32,
        x1: u32,
        y1: u32,
    },
    /// Half-open frame interval plus a half-open millisecond interval.
    FrameTime {
        frame_start: u64,
        frame_end: u64,
        start_ms: u64,
        end_ms: u64,
    },
}

impl TypedSpan {
    /// Strict parse: exact field set per kind, bounded ranges. Used at the
    /// adapter boundary instead of a derived Deserialize so unknown fields
    /// inside a span are rejected too.
    pub fn from_value(v: &Value) -> Result<Self, String> {
        let obj = v.as_object().ok_or("A span must be an object.")?;
        let kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .ok_or("Missing span 'kind'.")?;
        match kind {
            "utf8" => {
                check_keys(obj, &["kind", "start", "end"])?;
                let start = get_u64(obj, "start")? as usize;
                let end = get_u64(obj, "end")? as usize;
                let span = TypedSpan::Utf8 { start, end };
                span.validate()?;
                Ok(span)
            }
            "page_bbox" => {
                check_keys(obj, &["kind", "page", "x0", "y0", "x1", "y1"])?;
                let page = get_u64(obj, "page")? as u32;
                let x0 = get_u64(obj, "x0")? as u32;
                let y0 = get_u64(obj, "y0")? as u32;
                let x1 = get_u64(obj, "x1")? as u32;
                let y1 = get_u64(obj, "y1")? as u32;
                let span = TypedSpan::PageBbox {
                    page,
                    x0,
                    y0,
                    x1,
                    y1,
                };
                span.validate()?;
                Ok(span)
            }
            "frame_time" => {
                check_keys(
                    obj,
                    &["kind", "frame_start", "frame_end", "start_ms", "end_ms"],
                )?;
                let frame_start = get_u64(obj, "frame_start")?;
                let frame_end = get_u64(obj, "frame_end")?;
                let start_ms = get_u64(obj, "start_ms")?;
                let end_ms = get_u64(obj, "end_ms")?;
                let span = TypedSpan::FrameTime {
                    frame_start,
                    frame_end,
                    start_ms,
                    end_ms,
                };
                span.validate()?;
                Ok(span)
            }
            other => Err(format!("Unknown span kind '{other}'.")),
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        match self {
            TypedSpan::Utf8 { start, end } => {
                if *start >= *end {
                    return Err("UTF-8 span must be non-empty.".into());
                }
                if end - start > WINDOW_CAP {
                    return Err("UTF-8 span exceeds the window cap.".into());
                }
                if *end > 1 << 20 {
                    return Err("UTF-8 span end is out of range.".into());
                }
            }
            TypedSpan::PageBbox {
                page,
                x0,
                y0,
                x1,
                y1,
            } => {
                if *page == 0 || *page > 1_000_000 {
                    return Err("Page must be in 1..=1000000.".into());
                }
                for c in [*x0, *y0, *x1, *y1] {
                    if c > 10_000 {
                        return Err(
                            "Bbox coordinates are per-mille and must be in 0..=10000.".into()
                        );
                    }
                }
                if x0 > x1 || y0 > y1 {
                    return Err("Bbox must be normalized (x0<=x1, y0<=y1).".into());
                }
            }
            TypedSpan::FrameTime {
                frame_start,
                frame_end,
                start_ms,
                end_ms,
            } => {
                if frame_start >= frame_end || *frame_end > 10_000_000 {
                    return Err("Frame interval must be non-empty and bounded.".into());
                }
                if start_ms >= end_ms || *end_ms > 86_400_000 {
                    return Err("Time interval must be non-empty and bounded to 24h.".into());
                }
            }
        }
        Ok(())
    }

    /// Canonical, collision-free key form used inside the item key.
    pub fn key(&self) -> String {
        match self {
            TypedSpan::Utf8 { start, end } => format!("utf8:{start}:{end}"),
            TypedSpan::PageBbox {
                page,
                x0,
                y0,
                x1,
                y1,
            } => format!("page_bbox:{page}:{x0}:{y0}:{x1}:{y1}"),
            TypedSpan::FrameTime {
                frame_start,
                frame_end,
                start_ms,
                end_ms,
            } => format!("frame_time:{frame_start}:{frame_end}:{start_ms}:{end_ms}"),
        }
    }
}

impl<'de> Deserialize<'de> for TypedSpan {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let v = Value::deserialize(deserializer)?;
        TypedSpan::from_value(&v).map_err(serde::de::Error::custom)
    }
}

/// Structural anchors used to materialize bounded edges at search time.
/// `parent` matches another item's `message_id` or `occurrence`;
/// `reference` groups items of the same owner (reply chains and same-file
/// material). All comparisons stay within one owner.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Anchors {
    #[serde(default)]
    pub reference: String,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub parent: String,
}

impl Anchors {
    pub fn validate(&self) -> Result<(), String> {
        for a in [&self.reference, &self.message_id, &self.parent] {
            if a.len() > MAX_ANCHOR || !is_control_free(a) {
                return Err("Anchor values must be <=240 bytes and control-free.".into());
            }
        }
        Ok(())
    }
}

/// One indexed evidence item: a typed locator inside one projection of one
/// owned occurrence of one content blob.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MmRecord {
    pub schema: u32,
    /// `"{owner}/{local_id}"`; ownership lineage of the item.
    pub occurrence: String,
    pub owner: String,
    /// SHA-256 of the original content bytes (shared across occurrences).
    pub blob: String,
    pub modality: Modality,
    /// Identity of the projection the span indexes.
    pub projection: ProjectionId,
    pub span: TypedSpan,
    /// Bounded original text of the item (the lexical channel reads it; an
    /// external encoder embeds it). Never a rewrite or a model output.
    pub text: String,
    #[serde(default)]
    pub anchors: Anchors,
}

impl MmRecord {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema != INDEX_SCHEMA_VERSION {
            return Err(format!(
                "Unsupported record schema version {} (expected {INDEX_SCHEMA_VERSION}).",
                self.schema
            ));
        }
        if self.owner.is_empty() || self.owner.len() > MAX_OWNER || !is_control_free(&self.owner) {
            return Err("Owner must be 1..=120 control-free bytes.".into());
        }
        if self.owner.contains('/') {
            return Err(
                "Owner must not contain '/': occurrence must be exactly '{owner}/{local_id}'."
                    .into(),
            );
        }
        let prefix = format!("{}/", self.owner);
        let local = self
            .occurrence
            .strip_prefix(&prefix)
            .filter(|r| !r.is_empty() && is_control_free(r))
            .ok_or("Occurrence must be '{owner}/{local_id}' with a bounded local id.")?;
        if local.contains('/') {
            return Err(
                "Local id must not contain '/': owner and local id must be single path segments, so the occurrence determines the owner uniquely."
                    .into(),
            );
        }
        if self.occurrence.len() > MAX_OCCURRENCE {
            return Err("Occurrence is too long.".into());
        }
        if !is_blob_hex(&self.blob) {
            return Err("Blob must be a 64-char lowercase SHA-256 hex digest.".into());
        }
        if self.projection.source != self.blob {
            return Err("Projection source must equal the blob digest.".into());
        }
        if self.text.len() > RECORD_TEXT_CAP {
            return Err(format!(
                "Text exceeds the {RECORD_TEXT_CAP} byte record cap."
            ));
        }
        self.span.validate()?;
        self.anchors.validate()?;
        Ok(())
    }

    /// Content digest over the canonical record: idempotency key for
    /// dirty-item jobs and the "original" a submitted vector must match.
    /// Two records with the same digest are the same item.
    pub fn digest(&self) -> String {
        let canonical = json!({
            "schema": self.schema,
            "occurrence": self.occurrence,
            "owner": self.owner,
            "blob": self.blob,
            "modality": self.modality,
            "projection": self.projection,
            "span": self.span,
            "text": self.text,
            "anchors": {
                "reference": self.anchors.reference,
                "message_id": self.anchors.message_id,
                "parent": self.anchors.parent,
            },
        });
        sha256_hex(canonical.to_string().as_bytes())
    }

    /// Stable item key: one item per (occurrence, projection, span).
    pub fn item_key(&self) -> String {
        item_key(&self.occurrence, &self.projection.digest, &self.span)
    }
}

/// Item key from its three identifying parts (used both for records and
/// for external vector submissions, which carry the parts separately).
pub fn item_key(occurrence: &str, projection_digest: &str, span: &TypedSpan) -> String {
    format!(
        "{}\u{1}{}\u{1}{}",
        occurrence,
        projection_digest,
        span.key()
    )
}

/// The external model space vectors live in, e.g. an on-device
/// EmbeddingGemma2 run performed by the host. The index never runs the
/// model; it only declares the space and admits externally computed
/// vectors that prove they belong to it. `synthetic/` names are reserved
/// for the test-only encoder and are rejected at this boundary, so no
/// token-hash stand-in can masquerade as a semantic model here.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelSpace {
    pub name: String,
    pub version: u32,
    pub dim: usize,
    /// Only `"l2"` is supported: admitted vectors are unit-norm and
    /// similarity is the plain dot product (cosine).
    pub normalization: String,
    /// Encoder versions whose stored vectors remain valid in this space
    /// (same model name, dim, normalization, declared compatibility).
    #[serde(default)]
    pub compatible_with: Vec<u32>,
}

impl ModelSpace {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() || self.name.len() > MAX_MODEL_NAME || !is_control_free(&self.name)
        {
            return Err("Model name must be 1..=120 control-free bytes.".into());
        }
        if self.name.starts_with("synthetic/") {
            return Err(
                "Model names starting with 'synthetic/' are reserved for the test-only encoder and are rejected at the adapter boundary."
                    .into(),
            );
        }
        if self.version == 0 {
            return Err("Model version must be >= 1.".into());
        }
        if !(8..=MAX_VECTOR_DIM).contains(&self.dim) {
            return Err(format!("Model dim must be in 8..={MAX_VECTOR_DIM}."));
        }
        if self.normalization != "l2" {
            return Err("Only l2-normalized vector spaces are supported.".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for v in &self.compatible_with {
            if *v >= self.version || !seen.insert(*v) {
                return Err("compatible_with must list distinct older versions.".into());
            }
        }
        Ok(())
    }

    /// Digest over the canonical space identity. External submissions must
    /// echo it, proving their vectors were computed in exactly this space.
    /// Canonical form: `name|version|dim|normalization|compatible_with...`
    /// with `compatible_with` sorted ascending.
    pub fn space_digest(&self) -> String {
        let mut cw = self.compatible_with.clone();
        cw.sort_unstable();
        cw.dedup();
        let canonical = format!(
            "{}|{}|{}|{}|{}",
            self.name,
            self.version,
            self.dim,
            self.normalization,
            cw.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
        );
        sha256_hex(canonical.as_bytes())
    }

    /// Do vectors produced under `other` remain valid in this space?
    /// Compatibility is declared by the new space, never assumed: same
    /// model name, dim, normalization and an explicit `compatible_with`.
    pub fn accepts(&self, other: &ModelSpace) -> bool {
        self.name == other.name
            && self.dim == other.dim
            && self.normalization == other.normalization
            && self.compatible_with.contains(&other.version)
    }
}

/// Reference to the model that produced a vector.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelRef {
    pub name: String,
    pub version: u32,
}

impl ModelRef {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.is_empty() || self.name.len() > MAX_MODEL_NAME || !is_control_free(&self.name)
        {
            return Err("Model name must be 1..=120 control-free bytes.".into());
        }
        if self.version == 0 {
            return Err("Model version must be >= 1.".into());
        }
        Ok(())
    }
}

/// Which side of a comparison a vector is for. Embedding models with
/// role-specific inputs (query vs document) must never be compared across
/// roles: a query vector only ever meets document vectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VectorRole {
    Query,
    Document,
}

/// The vector of one external job completion, with full provenance. Every
/// digest must match the current index state or the submission fails
/// closed (a stale, reordered or forged completion is never applied).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VectorPayload {
    /// Digest of the model space the vector was computed in.
    pub space_digest: String,
    pub model: ModelRef,
    pub role: VectorRole,
    /// Digest of the original record the vector was computed from.
    pub original_digest: String,
    /// Index epoch of the item version (`indexed_epoch`) the vector was
    /// computed for.
    pub epoch: u64,
    /// Digest of the projection whose text was embedded.
    pub projection_digest: String,
    /// The embedding itself: exactly `dim` finite, L2-normalized values.
    pub values: Vec<f64>,
}

impl VectorPayload {
    pub fn validate_shape(&self) -> Result<(), String> {
        for d in [
            &self.space_digest,
            &self.original_digest,
            &self.projection_digest,
        ] {
            if !is_blob_hex(d) {
                return Err("Vector digests must be 64-char lowercase SHA-256 hex.".into());
            }
        }
        self.model.validate()?;
        if self.values.len() > MAX_VECTOR_DIM {
            return Err(format!(
                "Vector has {} values; at most {MAX_VECTOR_DIM} are accepted.",
                self.values.len()
            ));
        }
        for v in &self.values {
            if !v.is_finite() {
                return Err("Vector values must be finite numbers.".into());
            }
        }
        Ok(())
    }
}

/// One external encode-job completion for one item, addressed by the
/// item's identifying parts (occurrence, projection digest, span) plus the
/// claimed owner.
#[derive(Clone, Debug)]
pub struct VectorSubmission {
    pub occurrence: String,
    pub owner: String,
    pub projection_digest: String,
    pub span: TypedSpan,
    pub vector: VectorPayload,
}

/// The externally computed embedding of a search query. Admitted under
/// the same space/finite/normalized/dim checks, with role `query` only.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QueryVector {
    pub space_digest: String,
    pub model: ModelRef,
    pub role: VectorRole,
    pub values: Vec<f64>,
}

impl QueryVector {
    pub fn validate_shape(&self) -> Result<(), String> {
        if !is_blob_hex(&self.space_digest) {
            return Err("Query vector space_digest must be 64-char lowercase SHA-256 hex.".into());
        }
        self.model.validate()?;
        if self.values.len() > MAX_VECTOR_DIM {
            return Err(format!(
                "Vector has {} values; at most {MAX_VECTOR_DIM} are accepted.",
                self.values.len()
            ));
        }
        for v in &self.values {
            if !v.is_finite() {
                return Err("Vector values must be finite numbers.".into());
            }
        }
        Ok(())
    }
}

/// Adapter operations. Parsed strictly: exact field sets, typed values,
/// bounded sizes. Anything else fails closed with an error string.
#[derive(Clone, Debug)]
pub enum Operation {
    Status,
    Schema,
    Upsert {
        record: Box<MmRecord>,
    },
    Revoke {
        occurrence: String,
    },
    Unrevoke {
        occurrence: String,
    },
    Delete {
        occurrence: String,
    },
    RegisterSpace {
        space: ModelSpace,
    },
    SubmitVector {
        submission: Box<VectorSubmission>,
    },
    PendingJobs {
        limit: usize,
    },
    Search {
        query: String,
        k: usize,
        owners: Vec<String>,
        query_vector: Option<QueryVector>,
    },
}

pub const QUERY_CAP: usize = 4096;
pub const DEFAULT_K: usize = 8;
pub const MAX_K: usize = 32;
pub const DEFAULT_JOB_LIMIT: usize = 256;
pub const MAX_JOB_LIMIT: usize = 4096;

/// An occurrence reference must be exactly `{owner}/{local_id}` with a
/// single `/`: owner and local id are single path segments, so the
/// occurrence determines the owner uniquely and overlapping owner ids
/// cannot collide.
fn validate_occurrence(occurrence: &str) -> Result<(), String> {
    let mut parts = occurrence.split('/');
    let owner = parts.next().unwrap_or("");
    let local = parts.next().unwrap_or("");
    if occurrence.is_empty()
        || occurrence.len() > MAX_OCCURRENCE
        || !is_control_free(occurrence)
        || owner.is_empty()
        || local.is_empty()
        || local.contains('/')
        || parts.next().is_some()
    {
        return Err(
            "Occurrence must be a bounded '{owner}/{local_id}' string with a single '/'.".into(),
        );
    }
    Ok(())
}

fn validate_owner(owner: &str) -> Result<(), String> {
    if owner.is_empty() || owner.len() > MAX_OWNER || !is_control_free(owner) || owner.contains('/')
    {
        return Err("Owner must be 1..=120 control-free bytes without '/'.".into());
    }
    Ok(())
}

/// Strictly parse one adapter operation from JSON.
pub fn parse_operation(raw: &str) -> Result<Operation, String> {
    let v: Value = serde_json::from_str(raw).map_err(|_| "Invalid operation JSON.".to_string())?;
    let obj = v.as_object().ok_or("An operation must be a JSON object.")?;
    let op = obj
        .get("op")
        .and_then(Value::as_str)
        .ok_or("Missing 'op'.")?;
    match op {
        "status" => {
            check_keys(obj, &["op"])?;
            Ok(Operation::Status)
        }
        "schema" => {
            check_keys(obj, &["op"])?;
            Ok(Operation::Schema)
        }
        "upsert" => {
            check_keys(obj, &["op", "record"])?;
            let record: MmRecord =
                serde_json::from_value(obj.get("record").ok_or("Missing 'record'.")?.clone())
                    .map_err(|e| format!("Invalid record: {e}"))?;
            record.validate()?;
            if record.owner == DESK_OWNER {
                return Err(format!(
                    "Owner '{DESK_OWNER}' is reserved for Desk-derived records; adapter upserts must use their own owner."
                ));
            }
            Ok(Operation::Upsert {
                record: Box::new(record),
            })
        }
        "revoke" | "unrevoke" | "delete" => {
            check_keys(obj, &["op", "occurrence"])?;
            let occurrence = get_str(obj, "occurrence")?;
            validate_occurrence(&occurrence)?;
            Ok(match op {
                "revoke" => Operation::Revoke { occurrence },
                "unrevoke" => Operation::Unrevoke { occurrence },
                _ => Operation::Delete { occurrence },
            })
        }
        "register_space" => {
            check_keys(obj, &["op", "space"])?;
            let space: ModelSpace =
                serde_json::from_value(obj.get("space").ok_or("Missing 'space'.")?.clone())
                    .map_err(|e| format!("Invalid model space: {e}"))?;
            space.validate()?;
            Ok(Operation::RegisterSpace { space })
        }
        "submit_vector" => {
            check_keys(
                obj,
                &[
                    "op",
                    "occurrence",
                    "owner",
                    "projection_digest",
                    "span",
                    "vector",
                ],
            )?;
            let occurrence = get_str(obj, "occurrence")?;
            validate_occurrence(&occurrence)?;
            let owner = get_str(obj, "owner")?;
            validate_owner(&owner)?;
            let projection_digest = get_hex64(obj, "projection_digest")?;
            let span = TypedSpan::from_value(obj.get("span").ok_or("Missing 'span'.")?)?;
            let vector: VectorPayload =
                serde_json::from_value(obj.get("vector").ok_or("Missing 'vector'.")?.clone())
                    .map_err(|e| format!("Invalid vector payload: {e}"))?;
            vector.validate_shape()?;
            Ok(Operation::SubmitVector {
                submission: Box::new(VectorSubmission {
                    occurrence,
                    owner,
                    projection_digest,
                    span,
                    vector,
                }),
            })
        }
        "pending_jobs" => {
            check_keys(obj, &["op", "limit"])?;
            let limit = match obj.get("limit") {
                None => DEFAULT_JOB_LIMIT,
                Some(v) => v
                    .as_u64()
                    .ok_or("Field 'limit' must be a non-negative integer.")?
                    as usize,
            };
            Ok(Operation::PendingJobs {
                limit: limit.clamp(1, MAX_JOB_LIMIT),
            })
        }
        "search" => {
            check_keys(obj, &["op", "query", "k", "owners", "query_vector"])?;
            let query = get_str(obj, "query")?;
            if query.len() > QUERY_CAP {
                return Err(format!("Query exceeds the {QUERY_CAP} byte cap."));
            }
            let k = match obj.get("k") {
                None => DEFAULT_K,
                Some(v) => v
                    .as_u64()
                    .ok_or("Field 'k' must be a non-negative integer.")?
                    as usize,
            };
            let owners = match obj.get("owners") {
                None => Vec::new(),
                Some(v) => serde_json::from_value::<Vec<String>>(v.clone())
                    .map_err(|e| format!("Invalid owners: {e}"))?,
            };
            for o in &owners {
                if o.is_empty() || o.len() > MAX_OWNER {
                    return Err("Each owner must be 1..=120 bytes.".into());
                }
            }
            let query_vector = match obj.get("query_vector") {
                None => None,
                Some(v) => {
                    let qv: QueryVector = serde_json::from_value(v.clone())
                        .map_err(|e| format!("Invalid query_vector: {e}"))?;
                    qv.validate_shape()?;
                    Some(qv)
                }
            };
            Ok(Operation::Search {
                query,
                k: k.clamp(1, MAX_K),
                owners,
                query_vector,
            })
        }
        other => Err(format!("Unknown op '{other}'.")),
    }
}

/// Machine-readable adapter contract (returned by the `schema` op).
pub fn contract_schema() -> Value {
    json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$id": "https://vestrum.local/schemas/mm-index/v2.json",
        "title": "Vestrum multimodal evidence index — adapter record/operation contract",
        "version": INDEX_SCHEMA_VERSION,
        "type": "object",
        "required": ["op"],
        "properties": {
            "op": {
                "enum": ["status", "schema", "upsert", "revoke", "unrevoke",
                         "delete", "register_space", "submit_vector",
                         "pending_jobs", "search"]
            }
        },
        "definitions": {
            "record": {
                "type": "object",
                "additionalProperties": false,
                "required": ["schema", "occurrence", "owner", "blob", "modality",
                             "projection", "span", "text"],
                "properties": {
                    "schema": {"const": INDEX_SCHEMA_VERSION},
                    "occurrence": {"type": "string", "description": "'{owner}/{local_id}' with a single '/'; owner and local id are single path segments, so the occurrence determines the owner uniquely."},
                    "owner": {"type": "string", "maxLength": 120, "description": "Must not contain '/'. 'desk' is reserved for Desk-derived records."},
                    "blob": {"type": "string", "pattern": "^[0-9a-f]{64}$", "description": "SHA-256 of the original content bytes."},
                    "modality": {"enum": ["text", "document", "image", "audio", "video"]},
                    "projection": {
                        "type": "object", "additionalProperties": false,
                        "required": ["version", "source", "part", "digest"],
                        "properties": {
                            "version": {"type": "integer"},
                            "source": {"type": "string", "description": "Must equal blob."},
                            "part": {"type": "string"},
                            "digest": {"type": "string", "pattern": "^[0-9a-f]{64}$"}
                        }
                    },
                    "span": {"$ref": "#/definitions/typedSpan"},
                    "text": {"type": "string", "maxLength": 8192, "description": "Bounded original text; never a rewrite."},
                    "anchors": {"$ref": "#/definitions/anchors"}
                }
            },
            "typedSpan": {
                "oneOf": [
                    {"type": "object", "additionalProperties": false,
                     "required": ["kind", "start", "end"],
                     "properties": {"kind": {"const": "utf8"},
                                    "start": {"type": "integer", "minimum": 0},
                                    "end": {"type": "integer", "minimum": 1}}},
                    {"type": "object", "additionalProperties": false,
                     "required": ["kind", "page", "x0", "y0", "x1", "y1"],
                     "properties": {"kind": {"const": "page_bbox"},
                                    "page": {"type": "integer", "minimum": 1},
                                    "x0": {"type": "integer", "minimum": 0, "maximum": 10000},
                                    "y0": {"type": "integer", "minimum": 0, "maximum": 10000},
                                    "x1": {"type": "integer", "minimum": 0, "maximum": 10000},
                                    "y1": {"type": "integer", "minimum": 0, "maximum": 10000}}},
                    {"type": "object", "additionalProperties": false,
                     "required": ["kind", "frame_start", "frame_end", "start_ms", "end_ms"],
                     "properties": {"kind": {"const": "frame_time"},
                                    "frame_start": {"type": "integer", "minimum": 0},
                                    "frame_end": {"type": "integer", "minimum": 1},
                                    "start_ms": {"type": "integer", "minimum": 0},
                                    "end_ms": {"type": "integer", "minimum": 1}}}
                ]
            },
            "anchors": {
                "type": "object", "additionalProperties": false,
                "properties": {
                    "reference": {"type": "string", "maxLength": 240},
                    "message_id": {"type": "string", "maxLength": 240},
                    "parent": {"type": "string", "maxLength": 240}
                }
            },
            "modelSpace": {
                "type": "object", "additionalProperties": false,
                "required": ["name", "version", "dim", "normalization"],
                "properties": {
                    "name": {"type": "string", "maxLength": 120, "description": "External model identity (e.g. an on-device EmbeddingGemma2). Names starting with 'synthetic/' are reserved for the test-only encoder."},
                    "version": {"type": "integer", "minimum": 1},
                    "dim": {"type": "integer", "minimum": 8, "maximum": 1024},
                    "normalization": {"const": "l2"},
                    "compatible_with": {"type": "array", "items": {"type": "integer"}, "description": "Distinct older versions whose stored vectors remain valid."}
                },
                "description": "space_digest = sha256 of 'name|version|dim|normalization|compatible_with...' (sorted)."
            },
            "modelRef": {
                "type": "object", "additionalProperties": false,
                "required": ["name", "version"],
                "properties": {
                    "name": {"type": "string"},
                    "version": {"type": "integer", "minimum": 1}
                }
            },
            "vectorRole": {"enum": ["query", "document"]},
            "vectorPayload": {
                "type": "object", "additionalProperties": false,
                "required": ["space_digest", "model", "role", "original_digest",
                             "epoch", "projection_digest", "values"],
                "properties": {
                    "space_digest": {"type": "string", "pattern": "^[0-9a-f]{64}$", "description": "Must equal the current space digest."},
                    "model": {"$ref": "#/definitions/modelRef"},
                    "role": {"$ref": "#/definitions/vectorRole", "description": "Item vectors must be 'document'."},
                    "original_digest": {"type": "string", "pattern": "^[0-9a-f]{64}$", "description": "Digest of the exact record version the vector was computed from."},
                    "epoch": {"type": "integer", "minimum": 0, "description": "indexed_epoch of that record version."},
                    "projection_digest": {"type": "string", "pattern": "^[0-9a-f]{64}$", "description": "Must equal the record's projection digest."},
                    "values": {"type": "array", "maxItems": 1024, "items": {"type": "number"}, "description": "Exactly dim finite L2-normalized values."}
                }
            },
            "queryVector": {
                "type": "object", "additionalProperties": false,
                "required": ["space_digest", "model", "role", "values"],
                "properties": {
                    "space_digest": {"type": "string", "pattern": "^[0-9a-f]{64}$"},
                    "model": {"$ref": "#/definitions/modelRef"},
                    "role": {"const": "query", "description": "A query vector only ever meets document vectors."},
                    "values": {"type": "array", "maxItems": 1024, "items": {"type": "number"}}
                }
            },
            "hit": {
                "type": "object",
                "description": "A ranked candidate over eligible items only. Similarity only ever suggests candidacy; role is always 'candidate' — no entity merge, no fact, no authority.",
                "properties": {
                    "schema": {"const": INDEX_SCHEMA_VERSION},
                    "key": {"type": "string"},
                    "occurrence": {"type": "string"},
                    "owner": {"type": "string"},
                    "blob": {"type": "string"},
                    "modality": {"enum": ["text", "document", "image", "audio", "video"]},
                    "projection": {"type": "object"},
                    "span": {"$ref": "#/definitions/typedSpan"},
                    "anchors": {"$ref": "#/definitions/anchors", "description": "Exact structural anchors of the hit."},
                    "digest": {"type": "string"},
                    "score": {"type": "number"},
                    "channels": {"type": "array", "items": {"enum": ["lexical", "dense", "structural"]}},
                    "similarity": {"type": ["number", "null"], "description": "Dense cosine when the dense channel admitted the hit; a suggestion, never evidence of identity."},
                    "role": {"const": "candidate"}
                }
            }
        }
    })
}
