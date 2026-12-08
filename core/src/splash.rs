//! Splash on-device inference: bounded evidence preparation and strict
//! verification of the resident model's reply.
//!
//! The WASM core never touches the network. The browser host performs the
//! single loopback POST to the Splash runtime; this module owns everything
//! that must be trustworthy:
//!
//! - `prepare` filters the question (size cap + sensitive-content refusal),
//!   selects a bounded set of eligible excerpts with the deterministic
//!   passage retriever over *reviewed* sources only, drops excerpts that
//!   look sensitive, and builds the exact prompt plus sampling parameters.
//!   It captures the desk epoch so a reply computed against an older review
//!   state can be recognized as stale.
//! - `commit` re-validates the raw engine reply end to end: exact model id,
//!   `finish_reason == "stop"`, a strictly shaped JSON object, in-range
//!   citations, a verbatim (whitespace-normalized) extractive answer inside
//!   a cited excerpt, and every cited locator still resolving against the
//!   *current* reviewed source (projection identity + bounded range). It
//!   also downgrades an asserted answer to `ambiguous` when the structured
//!   claims behind the prepared excerpts are in genuine conflict. Anything
//!   that fails verification is never surfaced as an answer.
//! - `check_models` validates the `/v1/models` listing so the host can show
//!   engine status and refuse to run against the wrong model.
//!
//! Bounds: questions are capped, excerpts come from the passage window cap
//! (WINDOW_CAP each) with a small count cap, answers are capped, and the
//! prompt is capped — the engine never receives a mailbox dump.
use crate::Desk;
use crate::answer;
use crate::locator::Locator;
use crate::passages;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The exact resident model. Any other id is rejected everywhere. This is the
/// default engine pin for the Mac web host; a native host (Android) replaces
/// it at runtime with its own verified identity via `Desk::set_engine_pin`.
pub const MODEL_ID: &str = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";

/// A pinned engine identity. `model` is the exact id the engine must report
/// in `/v1/models` and in every completion reply; `sha256`, when present, is
/// the provenance digest the model file was verified against, which the
/// models listing must repeat. The host pins it from a verified on-device
/// artifact, so the id itself carries the provenance (e.g.
/// `litertlm/<file>@sha256:<hex>` on Android).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnginePin {
    pub model: String,
    #[serde(default)]
    pub sha256: Option<String>,
}

impl EnginePin {
    /// The default pin: the Mac web host's resident model, no digest.
    pub fn default_pin() -> Self {
        EnginePin {
            model: MODEL_ID.to_string(),
            sha256: None,
        }
    }

    /// Validate a host-supplied pin: bounded id, optional 64-hex digest.
    pub fn validate(model: &str, sha256: &Option<String>) -> Result<(), String> {
        if model.is_empty() || model.len() > 256 || model.chars().any(|c| c.is_control()) {
            return Err("Invalid engine pin model id.".into());
        }
        if let Some(d) = sha256 {
            let ok = d.len() == 64
                && d.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
            if !ok {
                return Err("Invalid engine pin digest.".into());
            }
        }
        Ok(())
    }
}
/// Maximum excerpts sent to the engine in one request.
pub const MAX_EXCERPTS: usize = 6;
/// Question byte cap (the UI input is shorter; Rust enforces its own bound).
pub const QUESTION_CAP: usize = 500;
/// Hard cap on the whole user prompt, so context stays bounded.
pub const PROMPT_CAP: usize = 12 * 1024;
/// Maximum answer bytes accepted from the model.
pub const ANSWER_CAP: usize = 240;
/// Maximum citations accepted in one reply.
pub const MAX_CITATIONS: usize = 8;

const SYSTEM: &str = "You are Vestrum Splash, an on-device evidence reader. You answer strictly from the numbered EXCERPTS below, which are exact slices of reviewed messages. Reply with exactly one JSON object and nothing else: {\"status\": \"answered\" | \"abstain\" | \"ambiguous\", \"answer\": string | null, \"citations\": number[], \"reason\": string}. Rules: \"answer\" must be a short verbatim quote copied exactly from one of the cited excerpts - never paraphrase, translate, compute or invent text. Every number in \"citations\" must be one of the listed excerpt numbers; for \"answered\", citations must be non-empty and at least one cited excerpt must contain the answer verbatim. Use \"abstain\" (answer null) when the excerpts do not contain the answer. Use \"ambiguous\" (answer null, at least two citations) when the cited excerpts disagree. \"reason\" is one short sentence. No text outside the JSON object.";

/// Substrings that mark input as sensitive credentials or identifiers. A
/// question containing any of these is refused outright (never sent); an
/// excerpt containing any of these is never selected (never sent).
const SENSITIVE_TERMS: &[&str] = &[
    "password",
    "passwd",
    "passphrase",
    "pin code",
    "pin number",
    "secret",
    "api key",
    "apikey",
    "api-key",
    "access token",
    "auth token",
    "bearer ",
    "private key",
    "encryption key",
    "ssn",
    "social security",
    "credit card",
    "card number",
    "card details",
    "cvv",
    "cvc",
    "security code",
    "iban",
    "bank account",
    "routing number",
    "sort code",
];

/// Card-like digit runs: 13..=19 digits possibly separated by single spaces
/// or dashes (PAN patterns), without needing a regex crate.
fn card_like(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if !b[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut digits = 0usize;
        let mut j = i;
        while j < b.len() {
            if b[j].is_ascii_digit() {
                digits += 1;
                j += 1;
            } else if (b[j] == b' ' || b[j] == b'-') && j + 1 < b.len() && b[j + 1].is_ascii_digit()
            {
                j += 1;
            } else {
                break;
            }
        }
        if (13..=19).contains(&digits) {
            return true;
        }
        i = j.max(i + 1);
    }
    false
}

pub fn looks_sensitive(s: &str) -> bool {
    let l = s.to_lowercase();
    SENSITIVE_TERMS.iter().any(|t| l.contains(t)) || card_like(s)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub role: String,
    pub content: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Excerpt {
    /// 1-based number used in the prompt and in the model's citations.
    pub index: usize,
    pub source: String,
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub locator: Locator,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Prepared {
    pub version: u8,
    pub epoch: u64,
    pub model: String,
    pub question: String,
    pub messages: Vec<Message>,
    pub params: Value,
    pub excerpts: Vec<Excerpt>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelReply {
    status: ReplyStatus,
    answer: Option<String>,
    citations: Vec<i64>,
    #[serde(rename = "reason")]
    _unverified_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "lowercase")]
enum ReplyStatus {
    Answered,
    Abstain,
    Ambiguous,
}

#[derive(Clone, Debug, Serialize)]
pub struct Citation {
    pub source: String,
    pub start: usize,
    pub end: usize,
    pub text: String,
    pub locator: Locator,
}

fn result(
    model: &str,
    status: &str,
    reason: &str,
    answer: Option<String>,
    citations: Vec<Citation>,
) -> String {
    json!({
        "version": 1,
        "engine": "splash",
        "model": model,
        "status": status,
        "reason": reason,
        "answer": answer,
        "citations": citations,
    })
    .to_string()
}

fn rejected(model: &str, reason: &str) -> String {
    result(model, "rejected", reason, None, vec![])
}

/// Whitespace-normalized form for the verbatim containment check.
fn norm(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Per-request effort budgets. The UI offers instant/default/think; each maps
/// to a real token budget baked into the prepared request (enforced by the
/// engine through `max_tokens`) and a matching transport time budget the
/// host enforces per request (see src/effort.ts). Unknown efforts are
/// refused, so a decorative level can never silently change the request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effort {
    Instant,
    Default,
    Think,
}

impl Effort {
    pub fn parse(s: &str) -> Result<Effort, String> {
        match s {
            "instant" => Ok(Effort::Instant),
            "default" => Ok(Effort::Default),
            "think" => Ok(Effort::Think),
            _ => Err("Unknown effort level; the request was not prepared.".into()),
        }
    }
    /// Token budget for the prepared request.
    pub fn max_tokens(self) -> u32 {
        match self {
            Effort::Instant => 64,
            Effort::Default => 256,
            Effort::Think => 1024,
        }
    }
    /// Whether the prepared request enables the model's reasoning template.
    pub fn thinking(self) -> bool {
        matches!(self, Effort::Think)
    }
}

/// Prepare a bounded Splash request for `question` at `effort` against the
/// current desk.
pub fn prepare(desk: &Desk, question: &str, effort: &str) -> Result<String, String> {
    let effort = Effort::parse(effort)?;
    let pin = desk.engine_pin();
    let q = question.trim();
    if q.is_empty() {
        return Err("Ask a question.".into());
    }
    if q.len() > QUESTION_CAP {
        return Err("The question is too long; it was not sent.".into());
    }
    if looks_sensitive(q) {
        return Err(
            "The question appears to contain sensitive credentials or identifiers, so it was not sent to the engine."
                .into(),
        );
    }
    // Deterministic, bounded, reviewed-only candidate excerpts.
    let found = passages::rank_for_ask(desk.sources.values(), q, MAX_EXCERPTS, |text| {
        !looks_sensitive(text)
    });
    let mut excerpts: Vec<Excerpt> = Vec::new();
    for p in &found {
        excerpts.push(Excerpt {
            index: excerpts.len() + 1,
            source: p.source.clone(),
            start: p.start,
            end: p.end,
            text: p.text.clone(),
            locator: p.locator.clone(),
        });
    }
    if excerpts.is_empty() {
        return Err(
            "No eligible reviewed excerpts matched, so nothing was sent to the engine.".into(),
        );
    }
    let listing = excerpts
        .iter()
        .map(|e| format!("[{}] {}", e.index, e.text))
        .collect::<Vec<_>>()
        .join("\n");
    let user = format!(
        "QUESTION: {q}\n\nEXCERPTS (exact slices from reviewed messages):\n{listing}\n\nReply with the JSON object only."
    );
    if user.len() > PROMPT_CAP {
        return Err("The prepared prompt exceeded its bound; nothing was sent.".into());
    }
    let prepared = Prepared {
        version: 1,
        epoch: desk.epoch,
        model: pin.model.clone(),
        question: q.into(),
        messages: vec![
            Message {
                role: "system".into(),
                content: SYSTEM.into(),
            },
            Message {
                role: "user".into(),
                content: user,
            },
        ],
        params: json!({
            "temperature": 0.0,
            "max_tokens": effort.max_tokens(),
            "seed": 42,
            "stream": false,
            "response_format": { "type": "json_object" },
            "chat_template_kwargs": { "enable_thinking": effort.thinking() },
        }),
        excerpts,
    };
    serde_json::to_string(&prepared).map_err(|e| e.to_string())
}

/// Fields whose structured claims are in genuine (unresolved) conflict
/// behind the prepared excerpts. Uses the supersession-aware row model, so a
/// legitimate revision ("changed") is not mistaken for a conflict.
fn conflicting_fields(desk: &Desk, excerpts: &[Excerpt]) -> Vec<String> {
    let mut by_scope: BTreeMap<String, Vec<&Excerpt>> = BTreeMap::new();
    for e in excerpts {
        if let Some(src) = desk.sources.get(&e.source) {
            by_scope.entry(src.scope()).or_default().push(e);
        }
    }
    let mut fields = Vec::new();
    for (scope, exs) in by_scope {
        let docs = desk.docs(&scope);
        if docs.is_empty() {
            continue;
        }
        for row in answer::rows(&docs) {
            if row.status != "conflict" {
                continue;
            }
            let overlaps = row.active.iter().chain(row.prior.iter()).any(|s| {
                exs.iter()
                    .any(|e| s.source == e.source && s.start < e.end && s.end > e.start)
            });
            if overlaps && !fields.contains(&row.field) {
                fields.push(row.field);
            }
        }
    }
    fields
}

fn citations_of(excerpts: &[Excerpt], indices: &[usize]) -> Vec<Citation> {
    indices
        .iter()
        .filter_map(|i| excerpts.get(i - 1))
        .map(|e| Citation {
            source: e.source.clone(),
            start: e.start,
            end: e.end,
            text: e.text.clone(),
            locator: e.locator.clone(),
        })
        .collect()
}

/// Verify a raw engine reply against the prepared request and the *current*
/// desk. Never panics on hostile input; every failure is a typed result.
pub fn commit(desk: &Desk, prepared_json: &str, raw: &str) -> Result<String, String> {
    let pin = desk.engine_pin();
    let p: Prepared =
        serde_json::from_str(prepared_json).map_err(|_| "Invalid prepared request.".to_string())?;
    if p.model != pin.model {
        return Ok(rejected(
            &pin.model,
            "The prepared request named an unexpected model.",
        ));
    }
    if p.epoch != desk.epoch {
        return Ok(result(
            &pin.model,
            "stale",
            "The desk changed while the engine was running, so this reply was discarded.",
            None,
            vec![],
        ));
    }
    if p.excerpts.is_empty() || p.excerpts.len() > MAX_EXCERPTS {
        return Ok(rejected(&pin.model, "The prepared excerpt set is invalid."));
    }
    // --- transport-level reply envelope ---
    let v: Value = match serde_json::from_str(raw) {
        Ok(v) => v,
        Err(_) => return Ok(rejected(&pin.model, "The engine reply was not valid JSON.")),
    };
    if v.get("model").and_then(Value::as_str) != Some(pin.model.as_str()) {
        return Ok(rejected(
            &pin.model,
            "The engine reply named a different model.",
        ));
    }
    let choice = v
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or(Value::Null);
    if choice.get("finish_reason").and_then(Value::as_str) != Some("stop") {
        return Ok(rejected(
            &pin.model,
            "The engine reply was truncated or malformed (no clean stop).",
        ));
    }
    let content = match choice
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
    {
        Some(c) if !c.trim().is_empty() => c,
        _ => return Ok(rejected(&pin.model, "The engine reply had no content.")),
    };
    // Tolerate an optional markdown fence, then require strict JSON.
    let mut text = content.trim();
    if text.starts_with("```")
        && let Some(inner) = text.strip_prefix("```").and_then(|s| s.strip_suffix("```"))
    {
        text = inner.strip_prefix("json").unwrap_or(inner).trim();
    }
    let reply: ModelReply = match serde_json::from_str(text) {
        Ok(r) => r,
        Err(_) => {
            return Ok(rejected(
                &pin.model,
                "The engine reply was not the required strict JSON object.",
            ));
        }
    };
    // --- citation range/count checks ---
    if reply.citations.len() > MAX_CITATIONS {
        return Ok(rejected(
            &pin.model,
            "The engine reply cited too many excerpts.",
        ));
    }
    let mut indices: Vec<usize> = Vec::new();
    for c in &reply.citations {
        if *c < 1 || *c as usize > p.excerpts.len() {
            return Ok(rejected(
                &pin.model,
                "The engine reply cited an excerpt that does not exist.",
            ));
        }
        let n = *c as usize;
        if !indices.contains(&n) {
            indices.push(n);
        }
    }
    // Rebind every bridge-provided excerpt to the original before using its
    // text or including it in a derived conflict citation.
    for (position, e) in p.excerpts.iter().enumerate() {
        let Ok(resolved) = desk.resolve_locator(&e.locator) else {
            return Ok(rejected(
                &pin.model,
                "A cited excerpt no longer resolves against the current reviewed sources.",
            ));
        };
        let span = resolved.span;
        if e.index != position + 1
            || span.source != e.source
            || span.start != e.start
            || span.end != e.end
            || span.text != e.text
            || looks_sensitive(&span.text)
        {
            return Ok(rejected(
                &pin.model,
                "Prepared excerpt differs from the eligible original.",
            ));
        }
    }
    match reply.status {
        ReplyStatus::Abstain => {
            if reply.answer.is_some() {
                return Ok(rejected(
                    &pin.model,
                    "An abstention must not carry an answer.",
                ));
            }
            Ok(result(
                &pin.model,
                "abstain",
                "The excerpts do not establish an answer.",
                None,
                citations_of(&p.excerpts, &indices),
            ))
        }
        ReplyStatus::Ambiguous => {
            if reply.answer.is_some() {
                return Ok(rejected(
                    &pin.model,
                    "An ambiguity report must not carry an answer.",
                ));
            }
            if indices.len() < 2 {
                return Ok(rejected(
                    &pin.model,
                    "An ambiguity report needs at least two cited excerpts.",
                ));
            }
            Ok(result(
                &pin.model,
                "ambiguous",
                "The reviewed excerpts disagree.",
                None,
                citations_of(&p.excerpts, &indices),
            ))
        }
        ReplyStatus::Answered => {
            let answer = match &reply.answer {
                Some(a) if !a.trim().is_empty() && a.len() <= ANSWER_CAP => a.clone(),
                _ => {
                    return Ok(rejected(
                        &pin.model,
                        "The engine answer was missing or over its bound.",
                    ));
                }
            };
            if indices.is_empty() {
                return Ok(rejected(
                    &pin.model,
                    "An answer must cite at least one excerpt.",
                ));
            }
            let na = norm(&answer);
            let verbatim = indices
                .iter()
                .any(|i| norm(&p.excerpts[i - 1].text).contains(&na));
            if !verbatim {
                return Ok(rejected(
                    &pin.model,
                    "The engine answer was not verbatim in any cited excerpt.",
                ));
            }
            // Rust-side ambiguity guard: genuine structured conflict behind
            // the prepared excerpts downgrades an asserted answer.
            let conflicts = conflicting_fields(desk, &p.excerpts);
            if !conflicts.is_empty() {
                let mut cite_idx = indices.clone();
                for (i, e) in p.excerpts.iter().enumerate() {
                    if let Some(src) = desk.sources.get(&e.source) {
                        let overlaps = answer::rows(&desk.docs(&src.scope()))
                            .iter()
                            .filter(|r| r.status == "conflict" && conflicts.contains(&r.field))
                            .flat_map(|r| r.active.iter().chain(r.prior.iter()))
                            .any(|s| s.start < e.end && s.end > e.start);
                        if overlaps && !cite_idx.contains(&(i + 1)) {
                            cite_idx.push(i + 1);
                        }
                    }
                }
                cite_idx.truncate(MAX_CITATIONS);
                return Ok(result(
                    &pin.model,
                    "ambiguous",
                    &format!(
                        "The reviewed sources conflict on {}; no single value is asserted.",
                        conflicts.join(", ")
                    ),
                    None,
                    citations_of(&p.excerpts, &cite_idx),
                ));
            }
            Ok(result(
                &pin.model,
                "answered",
                "Answered verbatim from the cited excerpt.",
                Some(answer),
                citations_of(&p.excerpts, &indices),
            ))
        }
    }
}

/// Validate a `/v1/models` listing against the desk's pinned engine identity:
/// the pinned model must be served, and when the pin carries a provenance
/// digest the listing entry must repeat it. Ok(pinned model id) otherwise the
/// engine is treated as wrong/missing.
pub fn check_models(desk: &Desk, raw: &str) -> Result<String, String> {
    let pin = desk.engine_pin();
    let v: Value = serde_json::from_str(raw).map_err(|_| "Malformed model list.".to_string())?;
    let arr = v
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| "Malformed model list.".to_string())?;
    let found = arr.iter().any(|m| {
        if m.get("id").and_then(Value::as_str) != Some(pin.model.as_str()) {
            return false;
        }
        match &pin.sha256 {
            Some(d) => m.get("sha256").and_then(Value::as_str) == Some(d.as_str()),
            None => true,
        }
    });
    if found {
        Ok(pin.model)
    } else {
        Err("The on-device engine is not serving the pinned model.".to_string())
    }
}
