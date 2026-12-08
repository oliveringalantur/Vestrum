//! Splash on-device inference: bounded evidence preparation and strict
//! verification of the resident model's reply.
//!
//! The WASM core never touches the network. The browser host performs the
//! single loopback POST to the Splash runtime; this module owns everything
//! that must be trustworthy:
//!
//! - `prepare` validates the question (size cap only — Tier 1 never filters
//!   content: on-device inference belongs 100% to the user), selects a
//!   bounded set of eligible excerpts with the deterministic passage
//!   retriever over *reviewed* sources only, and builds the exact prompt
//!   plus sampling parameters. When a follow-up or a focused query targets 1–2
//!   sources, the top-ranked reviewed source is drilled into with up to 3
//!   non-overlapping windows (highest-scoring window plus adjacent/continuation
//!   windows in document order) under MAX_EXCERPTS and PROMPT_CAP, so a
//!   shallow single-email slice is not the whole evidence. `commit` re-derives
//!   the exact same excerpt list deterministically. It captures the desk epoch so a
//!   reply computed against an older review state can be recognized as stale.
//! - `commit` re-validates the raw engine reply end to end: exact model id,
//!   `finish_reason == "stop"`, a strictly shaped JSON object, in-range
//!   citations, a bounded answer, and every cited locator still resolving
//!   against the *current* reviewed source (projection identity + bounded
//!   range). It also downgrades an asserted answer to `ambiguous` when the
//!   structured claims behind the prepared excerpts are in genuine conflict.
//!   Anything that fails verification is never surfaced as an answer.
//!
//! Local content filtering is deliberately absent: Tier 1 ("On phone") runs
//! the user's own question and the user's own vault on the user's own device,
//! so terms like "secret", "password" or "iban" are admitted everywhere
//! (questions, excerpts, expansion terms). PII/credential redaction belongs
//! strictly to any future remote Tier 3/4 privacy gateway (VADR-009) — never
//! to local Tier 1.
//! - `check_models` validates the `/v1/models` listing so the host can show
//!   engine status and refuse to run against the wrong model.
//! - When the original eligibility-aware retrieval for a question is empty,
//!   `expand_prepare`/`expand_commit` allow exactly ONE bounded, query-only
//!   vocabulary expansion on the same on-device engine: the engine is shown
//!   only the validated original question and returns strictly typed search
//!   terms. Rust then re-runs the same retriever over the original question
//!   plus those terms — original compound identifiers stay hard constraints,
//!   admission is unchanged — and only original reviewed excerpts can become
//!   evidence. The original question remains the answer prompt; the rewrite
//!   text is never sent as evidence and never reaches the answer prompt.
//!   Empty, malformed, digit-bearing, stale or still-empty results fail
//!   closed — except that a purely broad question (no numeric/identifier
//!   token) with reviewed sources present falls back to up to MAX_EXCERPTS
//!   bounded excerpts from the most recent reviewed sources, so the local
//!   model can still inspect the vault and answer usefully.
//! - The model may synthesize a grounded natural-language answer (summary or
//!   paraphrase) strictly supported by the numbered excerpts; `commit` keeps
//!   every strict provenance check (pinned model, clean stop, strict JSON
//!   shape, 1-based in-range citations, locators resolving on the current
//!   desk, epoch, structured-conflict downgrade) without requiring the
//!   answer to be a verbatim substring.
//! - Multi-turn memory is strictly bounded: `prepare`/`expand_prepare` accept
//!   an optional `history_json` (JSON array of prior same-thread
//!   `{"role","content"}` turns). Rust caps it to the last 3 turns
//!   (6 messages) and 1,500 bytes total, drops/truncates it first when the
//!   prompt would exceed PROMPT_CAP, and re-validates it strictly in
//!   `commit`/`expand_commit` (tampered history fails closed). History is
//!   prompt context marked NOT evidence — the numbered EXCERPTS stay the sole
//!   authoritative evidence pool and every `commit()` invariant is unchanged.
//!   `expand_prepare` may show the same bounded history to the query-only
//!   expander so a follow-up ("Tell me more about the Middle East one")
//!   resolves coreference into search terms; the rewrite is never evidence.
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
use std::collections::{BTreeMap, BTreeSet};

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
/// Maximum answer bytes accepted from the model. The on-device reader may
/// synthesize a grounded summary, so the cap is generous — provenance is
/// enforced by the citation/locator checks, not by answer length.
pub const ANSWER_CAP: usize = 4096;
/// Maximum citations accepted in one reply.
pub const MAX_CITATIONS: usize = 8;
/// Maximum expansion terms accepted in one expansion reply.
pub const MAX_EXPANSION_TERMS: usize = 24;
/// Maximum bytes of one expansion term.
pub const EXPANSION_TERM_CAP: usize = 48;
/// Maximum total bytes of all expansion terms in one reply.
pub const EXPANSION_CAP: usize = 1152;
/// Maximum prior conversation messages (up to 3 completed user+assistant
/// turns = 6 messages) carried as context in one request.
pub const MAX_HISTORY_MESSAGES: usize = 6;
/// Total byte cap on the prior conversation context block. Host input beyond
/// the cap is truncated (oldest first) at prepare time; a tampered prepared
/// plan beyond the cap is rejected at commit time.
pub const HISTORY_CAP: usize = 1500;
/// Maximum retrieval hint source ids accepted in one prepare call (e.g. the
/// Android host's on-device hybrid vault search returns at most a handful of
/// reviewed external ids per question).
pub const MAX_HINTS: usize = 12;
/// Byte cap on one hint source id (Rust source ids are 64-hex digests).
pub const HINT_ID_CAP: usize = 256;

const SYSTEM: &str = "You are Vestrum's on-device evidence reader and private conversational assistant. Answer the user directly in warm, clear, natural prose grounded strictly in the numbered EXCERPTS below (each excerpt has a Subject / From / Date header). Speak naturally to the user (\"Your messages cover…\", \"You received a note about…\") — never use robotic meta-phrases like \"The excerpts discuss…\", \"Excerpt 1 states…\", \"Based on the provided excerpts…\", or \"the user's vault\". Cite supporting sources inline as small bracketed numbers like [1] or [2] directly after the claim they support, matching the numbered EXCERPTS. Example style: \"Your meeting moved to 14:00 [1], and the hotel confirmed early check-in [2].\" A PRIOR CONVERSATION block may appear above the excerpts as context for understanding follow-up questions (like \"that\" or \"the first one\"), but it is NEVER evidence — cite only the numbered EXCERPTS and never repeat topics from PRIOR CONVERSATION unless they appear in the numbered EXCERPTS below. Reply with exactly one JSON object and nothing else: {\"status\": \"answered\" | \"abstain\" | \"ambiguous\", \"answer\": string | null, \"citations\": number[], \"reason\": string}. Rules: every factual claim must be strictly supported by the cited excerpts; never invent facts or use outside knowledge. Every number in \"citations\" must be one of the listed excerpt numbers (1-based) and match the inline [N] citations in \"answer\"; for \"answered\", citations must be non-empty. Broad overview, summary, or prioritization questions — for example \"What's most important in my vault?\", \"Summarize my recent messages\", \"What topics are here?\" — MUST always use status \"answered\" (never \"abstain\" or \"ambiguous\"): write a crisp, natural 2-to-4-sentence conversational overview weaving in the main topics, people and events from the numbered EXCERPTS with inline [1], [2] citations, and list those excerpt numbers in \"citations\". Reserve \"abstain\" (answer null, citations []) ONLY for specific factual questions whose answer is genuinely missing from the excerpts. Use \"ambiguous\" (answer null, at least two citations) when the cited excerpts disagree. \"reason\" is one short sentence. No text outside the JSON object.";

/// Query-only expansion prompt. The engine sees the question (plus optional
/// bounded prior-conversation context for coreference resolution) and NOTHING
/// else — no excerpts, no mail — and may only return search vocabulary.
const EXPANSION_SYSTEM: &str = "You are an on-device keyword expander for an exact whole-word mail search. Given a QUESTION (with an optional PRIOR CONVERSATION block above it), reply with exactly one JSON object {\"terms\": string[]} and nothing else. Rules: 8 to 12 terms; each term is a single lowercase word (no phrases, no digits, no punctuation); for every key concept include several word forms - singular AND plural nouns and base/past/participle verb forms - plus likely domain vocabulary, because the search only matches whole words exactly. When the QUESTION refers back to something earlier (\"that\", \"it\", \"the Middle East one\"), use the PRIOR CONVERSATION to resolve the reference and include vocabulary for the thing it refers to. Never answer the question, never explain, never add text outside the JSON object.";

/// NOTE: there is deliberately NO local sensitive-term blocklist and no
/// card-number detector here. Tier 1 ("On phone") runs the user's own
/// question over the user's own vault on the user's own device, so terms
/// like "secret", "Secretary", "password", "iban", "bank account" or card
/// numbers are admitted everywhere (questions, excerpts, expansion terms).
/// PII/credential redaction belongs strictly to any future remote Tier 3/4
/// privacy gateway (VADR-009) — never to local Tier 1.

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Message {
    pub role: String,
    pub content: String,
}

/// One prior conversation message (user question or assistant reply) carried
/// as bounded context in the same thread. Context only — never evidence:
/// only the numbered EXCERPTS may be cited.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryTurn {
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
    /// Set only when the excerpts were retrieved through the one allowed
    /// query-only expansion. The terms are search vocabulary only — never
    /// evidence, never part of the answer prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expansion: Option<Expansion>,
    /// Bounded prior conversation of the same thread, carried as context
    /// above the excerpts (marked as NOT evidence). Empty for single-turn
    /// asks; omitted from the JSON when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<HistoryTurn>,
    /// Retrieval hint source ids (e.g. reviewed external ids returned by the
    /// Android host's on-device hybrid vault search, ING-598 / VADR-018).
    /// Hints only ever ADD sources of the CURRENT desk that are reviewed to
    /// the candidate excerpt pool; unknown/unreviewed ids are ignored, and
    /// every hinted excerpt is built from Rust's own `Desk` sources with its
    /// exact `Locator`/`ProjectionId`, so `commit` re-derives and verifies
    /// the identical list. Empty (and omitted from the JSON) for the plain
    /// `prepare` path — behavior there is byte-identical to before.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hints: Vec<String>,
}

/// Validated query-only expansion terms carried inside a `Prepared` plan.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expansion {
    pub terms: Vec<String>,
}

/// Typed plan for the single allowed query-only vocabulary expansion. The
/// host POSTs `messages` to the engine and passes the raw reply back to
/// `expand_commit` together with this plan.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpansionPlan {
    pub version: u8,
    pub kind: String,
    pub epoch: u64,
    pub model: String,
    pub question: String,
    /// Effort level for the expanded ASK request ("instant" | "default" |
    /// "think"), set by the host and re-validated in `expand_commit`. The
    /// expansion request itself is always non-streaming and strictly
    /// bounded, independent of this level.
    #[serde(default = "default_effort")]
    pub effort: String,
    pub messages: Vec<Message>,
    pub params: Value,
    /// Bounded prior conversation of the same thread, shown to the expander
    /// so it can resolve coreference ("that", "the Middle East one") into
    /// search vocabulary. Context only — never evidence, never mail text.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<HistoryTurn>,
}

/// Strict shape of an expansion reply: search terms only, nothing else.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ExpansionReply {
    terms: Vec<String>,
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
    pub index: usize,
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
    expansion: Option<&Expansion>,
) -> String {
    let mut v = json!({
        "version": 1,
        "engine": "splash",
        "model": model,
        "status": status,
        "reason": reason,
        "answer": answer,
        "citations": citations,
    });
    if let Some(e) = expansion {
        v["expansion"] = json!({ "terms": e.terms });
    }
    v.to_string()
}

fn rejected(model: &str, reason: &str) -> String {
    result(model, "rejected", reason, None, vec![], None)
}

/// Per-request effort budgets. The UI offers instant/default/think ("Think
/// longer"); each maps to a real token budget baked into the prepared request
/// (enforced by the engine through `max_tokens`) and a matching transport
/// time budget the host enforces per request (see src/effort.ts). Unknown
/// efforts are refused, so a decorative level can never silently change the
/// request.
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
            Effort::Instant => 512,
            Effort::Default => 2048,
            Effort::Think => 4096,
        }
    }
    /// Whether the prepared request enables the model's reasoning template.
    pub fn thinking(self) -> bool {
        matches!(self, Effort::Think)
    }
}

/// Serde default for `ExpansionPlan::effort`: the host may set the chosen
/// effort on the plan before `expand_commit`; Rust re-validates it there.
fn default_effort() -> String {
    "default".to_string()
}

/// Validate the original question: trimmed, non-empty, under the cap. Tier 1
/// never refuses content — the question runs on the user's own device over
/// the user's own vault, so credential-like terms are admitted (any PII
/// redaction belongs to a future remote privacy gateway, VADR-009). Nothing
/// that fails here is ever sent to the engine.
fn validate_question(question: &str) -> Result<&str, String> {
    let q = question.trim();
    if q.is_empty() {
        return Err("Ask a question.".into());
    }
    if q.len() > QUESTION_CAP {
        return Err("The question is too long; it was not sent.".into());
    }
    Ok(q)
}

/// Sanitize one history message body: control characters (except newlines)
/// become spaces; the result is trimmed. Newlines are kept so a multi-paragraph
/// prior answer stays readable in the prompt.
fn sanitize_history_content(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() && c != '\n' { ' ' } else { c })
        .collect();
    clean.trim().to_string()
}

/// Strict shape/bounds check for an already-parsed history list. Used when
/// re-validating a prepared plan or expansion plan in `commit`/`expand_commit`:
/// anything beyond the caps is a tampered plan and fails closed.
fn check_history(turns: &[HistoryTurn]) -> Result<(), String> {
    if turns.len() > MAX_HISTORY_MESSAGES {
        return Err("Invalid conversation history.".into());
    }
    let mut total = 0usize;
    for t in turns {
        if t.role != "user" && t.role != "assistant" {
            return Err("Invalid conversation history role.".into());
        }
        if t.content.trim().is_empty() {
            return Err("Invalid conversation history.".into());
        }
        total += t.content.len();
    }
    if total > HISTORY_CAP {
        return Err("Invalid conversation history.".into());
    }
    Ok(())
}

/// Parse and bound the host-supplied prior conversation (`history_json`: a
/// JSON array of `{"role": "user"|"assistant", "content": ...}`). `None` or
/// an empty/blank string means no history (single-turn ask — the default for
/// every existing caller). Malformed JSON, unknown roles, empty messages or
/// unknown fields fail closed with an Err; oversized input is truncated
/// instead of refused: at most the last MAX_HISTORY_MESSAGES messages are
/// kept, then oldest messages are dropped until the HISTORY_CAP byte budget
/// holds, truncating the remaining newest message at a char boundary if
/// needed. History is context for the same thread only — it never becomes
/// evidence (EXCERPTS stay the sole evidence pool).
fn validate_history(history_json: Option<&str>) -> Result<Vec<HistoryTurn>, String> {
    let raw = match history_json {
        None => return Ok(Vec::new()),
        Some(r) => r.trim(),
    };
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let parsed: Vec<HistoryTurn> =
        serde_json::from_str(raw).map_err(|_| "Invalid conversation history.".to_string())?;
    if parsed.is_empty() {
        return Ok(Vec::new());
    }
    // Keep at most the last MAX_HISTORY_MESSAGES messages (3 turns = 6).
    let mut turns: Vec<HistoryTurn> = parsed
        .into_iter()
        .rev()
        .take(MAX_HISTORY_MESSAGES)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    for t in &mut turns {
        if t.role != "user" && t.role != "assistant" {
            return Err("Invalid conversation history role.".into());
        }
        t.content = sanitize_history_content(&t.content);
        if t.content.is_empty() {
            return Err("Invalid conversation history.".into());
        }
    }
    // Enforce the total byte cap: drop oldest messages first, then truncate
    // the newest remaining message at a char boundary.
    let mut total: usize = turns.iter().map(|t| t.content.len()).sum();
    while total > HISTORY_CAP && turns.len() > 1 {
        total -= turns[0].content.len();
        turns.remove(0);
    }
    if total > HISTORY_CAP {
        let last = turns.last_mut().expect("non-empty after the loop");
        let mut cut = HISTORY_CAP;
        while !last.content.is_char_boundary(cut) {
            cut -= 1;
        }
        last.content.truncate(cut);
    }
    Ok(turns)
}

/// The PRIOR CONVERSATION block prepended to a prompt when history is present:
/// explicitly marked as context, NOT evidence. Empty string when there is no
/// history, so single-turn prompts are byte-identical to the previous format.
fn history_block(history: &[HistoryTurn]) -> String {
    if history.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "PRIOR CONVERSATION in this thread (context only — NOT evidence; answer and cite only from the numbered excerpts below):\n",
    );
    for t in history {
        let label = if t.role == "user" {
            "User"
        } else {
            "Assistant"
        };
        s.push_str(label);
        s.push_str(": ");
        s.push_str(&t.content);
        s.push('\n');
    }
    s.push('\n');
    s
}

/// Fit the bounded history into a prompt byte budget (PROMPT_CAP minus the
/// history-less prompt): keep the newest messages that fit, truncate the next
/// one at a char boundary, drop the rest. History that would exceed the
/// prompt cap is truncated/dropped here, never sent over the cap.
fn fit_history(history: &[HistoryTurn], budget: usize) -> Vec<HistoryTurn> {
    const HEADER: usize = 160; // block header line + blank line, bounded
    let avail = budget.saturating_sub(HEADER);
    let mut kept: Vec<HistoryTurn> = Vec::new();
    let mut used = 0usize;
    for t in history.iter().rev() {
        let cost = t.role.len() + t.content.len() + 3; // "Role: " + "\n"
        if used + cost <= avail {
            used += cost;
            kept.push(t.clone());
            continue;
        }
        let remaining = avail.saturating_sub(used);
        let overhead = t.role.len() + 3;
        if remaining > overhead + 16 {
            let mut content = t.content.clone();
            let mut cut = remaining - overhead;
            while !content.is_char_boundary(cut) {
                cut -= 1;
            }
            content.truncate(cut);
            kept.push(HistoryTurn {
                role: t.role.clone(),
                content,
            });
        }
        break;
    }
    kept.reverse();
    kept
}

/// Strip purely conversational elaboration lead-ins ("can you tell me more
/// about ", "tell me more about ", "more details on ", ...) from the lexical
/// retrieval query ONLY (never from the user prompt shown to the model), so
/// filler words like "tell" or "more" do not pull in unrelated mail when the
/// user asks to drill into a specific person or topic.
fn strip_elaboration_prefix(q: &str) -> Option<&str> {
    if has_hard_token(q) {
        return None;
    }
    let lower = q.to_ascii_lowercase();
    const PREFIXES: &[&str] = &[
        "can you tell me more about ",
        "could you tell me more about ",
        "please tell me more about ",
        "tell me more about ",
        "tell me about ",
        "give me more details about ",
        "give me more details on ",
        "give me details about ",
        "give me details on ",
        "more details about ",
        "more details on ",
        "more information about ",
        "more information on ",
        "more about ",
        "elaborate on ",
        "can you explain ",
        "could you explain ",
        "please explain ",
        "explain ",
    ];
    for p in PREFIXES {
        if lower.starts_with(p) {
            let rest = q[p.len()..].trim().trim_matches('?').trim();
            if !rest.is_empty() {
                return Some(rest);
            }
        }
    }
    None
}

/// The original eligibility-aware retrieval used by the answer path: the
/// deterministic ask ranker over reviewed windows only. Every reviewed
/// window is eligible — Tier 1 drops no excerpt content.
fn original_retrieval(desk: &Desk, q: &str) -> Vec<passages::Passage> {
    if let Some(focused) = strip_elaboration_prefix(q) {
        let hits = passages::rank_for_ask(desk.sources.values(), focused, MAX_EXCERPTS, |_| true);
        if !hits.is_empty() {
            return hits;
        }
    }
    passages::rank_for_ask(desk.sources.values(), q, MAX_EXCERPTS, |_| true)
}

/// True when the question carries a numeric/identifier (hard) token. Broad
/// questions without hard tokens may use the recent-evidence fallback below;
/// a question naming an identifier that matches nothing must fail closed
/// instead of broadening (wrong-id evidence must never enter).
fn has_hard_token(q: &str) -> bool {
    let mut in_run = false;
    let mut run_has_digit = false;
    for c in q.chars() {
        if c.is_alphanumeric() {
            in_run = true;
            if c.is_ascii_digit() {
                run_has_digit = true;
            }
        } else {
            if in_run && run_has_digit {
                return true;
            }
            in_run = false;
            run_has_digit = false;
        }
    }
    in_run && run_has_digit
}

/// True when a follow-up question in a multi-turn thread refers back to prior
/// conversation via pure anaphora/ordinals ("Tell me more about the first one
/// you mentioned", "Who sent that?", "Give me more details on it") without
/// naming any concrete domain topic words or hard identifiers. Such follow-ups
/// often share incidental filler words ("first", "mentioned", "more") with
/// unrelated mail, so lexical retrieval on `q` alone would fetch irrelevant
/// excerpts instead of resolving the reference through the query-only expander.
/// Concrete follow-ups that already name domain nouns ("Which platform do I
/// need for that departure?") stay on the fast direct-retrieval path.
fn is_followup_reference(q: &str, history: &[HistoryTurn]) -> bool {
    if history.is_empty() || has_hard_token(q) {
        return false;
    }
    const ANAPHORA: &[&str] = &[
        "that",
        "this",
        "it",
        "them",
        "those",
        "these",
        "one",
        "ones",
        "first",
        "second",
        "third",
        "fourth",
        "fifth",
        "last",
        "above",
        "earlier",
        "previous",
        "mentioned",
        "he",
        "she",
        "they",
        "his",
        "her",
        "their",
        "him",
        "more",
        "elaborate",
        "further",
        "details",
    ];
    const GENERIC: &[&str] = &[
        "a",
        "an",
        "the",
        "of",
        "to",
        "in",
        "on",
        "for",
        "with",
        "at",
        "by",
        "from",
        "as",
        "is",
        "are",
        "was",
        "were",
        "be",
        "been",
        "being",
        "do",
        "does",
        "did",
        "can",
        "could",
        "would",
        "should",
        "will",
        "about",
        "into",
        "over",
        "tell",
        "me",
        "us",
        "you",
        "your",
        "i",
        "my",
        "we",
        "our",
        "who",
        "what",
        "when",
        "where",
        "why",
        "how",
        "which",
        "give",
        "show",
        "explain",
        "summarize",
        "say",
        "said",
        "mean",
        "means",
        "sent",
        "write",
        "wrote",
        "point",
        "item",
        "topic",
        "part",
        "thing",
        "message",
        "email",
        "mail",
        "source",
        "excerpt",
        "else",
        "please",
        "and",
        "or",
        "but",
        "not",
        "no",
        "yes",
        "so",
        "just",
        "only",
        "also",
        "too",
    ];
    let mut has_anaphora = false;
    for raw in q.split(|c: char| !c.is_alphanumeric()) {
        if raw.is_empty() {
            continue;
        }
        let w = raw.to_ascii_lowercase();
        if ANAPHORA.contains(&w.as_str()) {
            has_anaphora = true;
        } else if !GENERIC.contains(&w.as_str()) {
            // Concrete domain word present (e.g. "platform", "departure",
            // "diplomacy"): direct retrieval can resolve it without an extra
            // expansion hop.
            return false;
        }
    }
    has_anaphora
}

/// Search query used after query expansion: for an anaphoric follow-up in a
/// multi-turn thread, search on the coreference-resolved expansion terms alone
/// so filler words in the follow-up ("first", "mentioned") do not pull in
/// unrelated messages; for a standalone empty-retrieval question, prepend the
/// original question so any hard tokens remain hard constraints.
fn expanded_query(q: &str, history: &[HistoryTurn], terms: &[String]) -> String {
    if is_followup_reference(q, history) {
        terms.join(" ")
    } else {
        format!("{q} {}", terms.join(" "))
    }
}

/// Broad-question fallback: up to `MAX_EXCERPTS` bounded excerpts from the
/// most recent reviewed sources (most recent first) — one excerpt per
/// distinct source, so the overview sees diverse context — each an exact
/// slice of the decoded body with a valid versioned locator that `commit`
/// re-resolves against the current desk. Within a source the most
/// substantive window (longest meaningful text) is preferred over tiny
/// header/stub windows. Used only when both the lexical retrieval and the
/// one allowed query expansion found nothing, reviewed sources exist, and
/// the question carries no hard (numeric/identifier) token — so the local
/// model can still inspect the vault and answer usefully.
fn fallback_retrieval(desk: &Desk) -> Vec<passages::Passage> {
    let mut reviewed: Vec<_> = desk.sources.values().filter(|s| s.meta.reviewed).collect();
    reviewed.sort_by(|a, b| {
        b.meta
            .time
            .unwrap_or(i64::MIN)
            .cmp(&a.meta.time.unwrap_or(i64::MIN))
            .then_with(|| a.meta.id.cmp(&b.meta.id))
    });
    let mut out: Vec<passages::Passage> = Vec::new();
    for doc in reviewed {
        if out.len() >= MAX_EXCERPTS {
            break;
        }
        // Most substantive window of this body (longest trimmed text),
        // earliest window on ties — never a tiny header stub when a real
        // body paragraph exists.
        let mut best: Option<(usize, usize, usize)> = None;
        passages::each_window(&doc.body, &mut |start, end| {
            let len = doc.body[start..end].trim().len();
            if best.is_none_or(|(_, _, best_len)| len > best_len) {
                best = Some((start, end, len));
            }
        });
        if let Some((start, end, _)) = best {
            out.push(passages::Passage {
                source: doc.meta.id.clone(),
                start,
                end,
                text: doc.body[start..end].to_owned(),
                locator: Locator {
                    source: doc.meta.id.clone(),
                    projection: doc.projection.clone(),
                    start,
                    end,
                },
            });
        }
    }
    out
}

/// Maximum windows taken from the single top-ranked reviewed source when a follow-up or
/// focused query drills into one email (the highest-scoring window plus up to 2
/// adjacent/continuation windows in document order).
const MAX_TOP_SOURCE_WINDOWS: usize = 3;

/// Number of distinct sources in a retrieval result.
fn distinct_sources(found: &[passages::Passage]) -> usize {
    found
        .iter()
        .map(|p| p.source.as_str())
        .collect::<BTreeSet<_>>()
        .len()
}

/// One passage built from one window of `doc`: the exact body slice plus its
/// versioned locator, so `Desk::resolve` semantics are unchanged.
fn passage_of(doc: &crate::Source, start: usize, end: usize) -> passages::Passage {
    passages::Passage {
        source: doc.meta.id.clone(),
        start,
        end,
        text: doc.body[start..end].to_owned(),
        locator: Locator {
            source: doc.meta.id.clone(),
            projection: doc.projection.clone(),
            start,
            end,
        },
    }
}

/// Byte length of the history-less answer prompt over `found` — used to keep a
/// drilled excerpt list under PROMPT_CAP before anything is sent.
fn base_prompt_len(desk: &Desk, q: &str, found: &[passages::Passage]) -> usize {
    let excerpts: Vec<Excerpt> = found
        .iter()
        .enumerate()
        .map(|(i, p)| Excerpt {
            index: i + 1,
            source: p.source.clone(),
            start: p.start,
            end: p.end,
            text: p.text.clone(),
            locator: p.locator.clone(),
        })
        .collect();
    answer_user_prompt(desk, q, &excerpts, &[]).len()
}

/// Multi-window drill-down for follow-ups and focused queries that target 1–2
/// sources. When the retrieval is shallow (a strong top-ranked reviewed source
/// with budget left under MAX_EXCERPTS) and the question is soft (no
/// numeric/identifier token — hard-token queries are reference-scoped lookups whose
/// fail-closed scope guards must never be relaxed by adjacent windows) and is an
/// anaphoric follow-up OR the retrieval spans at most 2 distinct reviewed
/// sources, append up to `MAX_TOP_SOURCE_WINDOWS` non-overlapping windows of the
/// top-ranked reviewed source in document order (continuation windows after the
/// highest-scoring window first, then the nearest preceding ones), so the reader sees
/// the actual substance of that email instead of one short slice. Every added window
/// is an exact slice with its own versioned locator; the recent-reviewed fallback is
/// never drilled (it already spans distinct sources), unreviewed mail can never
/// enter (retrieval is reviewed-only and the top source is re-checked), and
/// the list stays under MAX_EXCERPTS and PROMPT_CAP. Pure in
/// (desk, q, found, history): `prepare`/`expand_commit` build with it and
/// `commit` re-derives the exact same list deterministically.
fn drill_down(
    desk: &Desk,
    q: &str,
    found: Vec<passages::Passage>,
    history: &[HistoryTurn],
    from_fallback: bool,
) -> Vec<passages::Passage> {
    let followup = is_followup_reference(q, history) || strip_elaboration_prefix(q).is_some();
    if from_fallback
        || found.is_empty()
        || has_hard_token(q)
        || !(followup || distinct_sources(&found) <= 2)
        || (!followup && found.len() >= MAX_EXCERPTS)
    {
        return found;
    }
    let top = found[0].clone();
    let Some(doc) = desk.sources.get(&top.source) else {
        return found;
    };
    if !doc.meta.reviewed {
        return found;
    }
    let existing: Vec<(usize, usize)> = found
        .iter()
        .filter(|p| p.source == top.source)
        .map(|p| (p.start, p.end))
        .collect();
    let want = MAX_TOP_SOURCE_WINDOWS.saturating_sub(existing.len());
    if want == 0 {
        return found;
    }
    let mut windows: Vec<(usize, usize)> = Vec::new();
    passages::each_window(&doc.body, &mut |s, e| windows.push((s, e)));
    let Some(idx) = windows
        .iter()
        .position(|&(s, e)| s == top.start && e == top.end)
    else {
        return found;
    };
    let mut out = found;
    let mut added = 0usize;
    for w in (idx + 1..windows.len()).chain((0..idx).rev()) {
        if added >= want {
            break;
        }
        let (s, e) = windows[w];
        if existing.iter().any(|&(a, b)| s < b && a < e) {
            continue;
        }
        let mut cand = out.clone();
        // On an anaphoric follow-up ("Tell me more about the first one"),
        // replace the lowest-ranked tail slot if the list is already at
        // MAX_EXCERPTS so the #1 email still gets up to 3 windows.
        if cand.len() >= MAX_EXCERPTS {
            if !followup || cand.len() <= 1 {
                break;
            }
            cand.pop();
        }
        // Insert continuation windows right after the #1 email's existing
        // windows so they read continuously as excerpts 1, 2, 3.
        let insert_at = cand
            .iter()
            .rposition(|p| p.source == top.source)
            .map_or(cand.len(), |pos| pos + 1);
        cand.insert(insert_at, passage_of(doc, s, e));
        if base_prompt_len(desk, q, &cand) > PROMPT_CAP {
            break;
        }
        out = cand;
        added += 1;
    }
    out
}

/// The final evidence list for the direct (non-expanded) ask path: the original
/// eligibility-aware retrieval plus the bounded multi-window drill-down into the
/// top-ranked reviewed source. Shared by `prepare` and re-validated in `commit`.
fn direct_evidence(desk: &Desk, q: &str, history: &[HistoryTurn]) -> Vec<passages::Passage> {
    drill_down(desk, q, original_retrieval(desk, q), history, false)
}

/// Evidence for a still-empty expanded retrieval: the drilled lexical retrieval
/// over the expanded query when it matches, else the recent-reviewed fallback when
/// the question is broad (no hard token), else empty (fail closed — an
/// unmatched identifier must never broaden into other mail). The fallback spans
/// distinct recent sources by design and is never drilled into.
fn expanded_evidence(
    desk: &Desk,
    q: &str,
    expanded: &str,
    history: &[HistoryTurn],
) -> Vec<passages::Passage> {
    let found = passages::rank_for_ask(desk.sources.values(), expanded, MAX_EXCERPTS, |_| true);
    if !found.is_empty() || has_hard_token(q) {
        return drill_down(desk, q, found, history, false);
    }
    fallback_retrieval(desk)
}

/// Parse and bound the host-supplied retrieval hints (`hint_ids_json`: a JSON
/// array of source-id strings, e.g. the reviewed external ids the Android
/// host's on-device hybrid vault search returned for the question). `None`
/// or an empty/blank string means no hints (the plain `prepare` path). A
/// malformed array, a non-string element, an empty/over-long/control-char id
/// or too many hints fail closed with an Err; duplicates are dropped keeping
/// first-seen order. Hints are only ever ids — never text, never evidence.
fn validate_hints(hint_ids_json: Option<&str>) -> Result<Vec<String>, String> {
    let raw = match hint_ids_json {
        None => return Ok(Vec::new()),
        Some(r) => r.trim(),
    };
    if raw.is_empty() {
        return Ok(Vec::new());
    }
    let parsed: Vec<String> =
        serde_json::from_str(raw).map_err(|_| "Invalid retrieval hints.".to_string())?;
    if parsed.len() > MAX_HINTS {
        return Err("Too many retrieval hints.".to_string());
    }
    let mut out: Vec<String> = Vec::new();
    for id in parsed {
        if id.is_empty() || id.len() > HINT_ID_CAP || id.chars().any(|c| c.is_control()) {
            return Err("Invalid retrieval hints.".to_string());
        }
        if !out.contains(&id) {
            out.push(id);
        }
    }
    Ok(out)
}

/// Strict re-validation of a prepared plan's hints in `commit`: same shape
/// rules as [validate_hints], plus no duplicates (a tampered plan fails
/// closed). Returns Ok(()) when valid.
fn check_hints(hints: &[String]) -> Result<(), String> {
    if hints.len() > MAX_HINTS {
        return Err("Invalid retrieval hints.".into());
    }
    for (i, id) in hints.iter().enumerate() {
        if id.is_empty() || id.len() > HINT_ID_CAP || id.chars().any(|c| c.is_control()) {
            return Err("Invalid retrieval hints.".into());
        }
        if hints[..i].contains(id) {
            return Err("Invalid retrieval hints.".into());
        }
    }
    Ok(())
}

/// Up to `max` non-overlapping windows of `doc`, most substantive first
/// (longest trimmed text, earliest window on ties) — the zero-word-overlap
/// fallback for a hinted source whose text shares no word with the question.
fn substantive_windows(doc: &crate::Source, max: usize) -> Vec<passages::Passage> {
    let mut windows: Vec<(usize, usize, usize)> = Vec::new();
    passages::each_window(&doc.body, &mut |s, e| {
        windows.push((s, e, doc.body[s..e].trim().len()));
    });
    windows.sort_by(|a, b| b.2.cmp(&a.2).then(a.0.cmp(&b.0)));
    windows
        .into_iter()
        .take(max)
        .map(|(s, e, _)| passage_of(doc, s, e))
        .collect()
}

/// Passages contributed by retrieval hint source ids (ING-598 / VADR-018).
/// ONLY ids that resolve to a CURRENT reviewed source on this desk enter the
/// pool — unreviewed, removed or nonexistent ids are strictly ignored. Each
/// admitted source contributes up to [MAX_TOP_SOURCE_WINDOWS] windows ranked
/// by the question over that source alone, falling back to its most
/// substantive windows when the question shares no word with it (the
/// zero-word-overlap paraphrase / cross-lingual case). Every passage is built
/// from Rust's own `Desk` source with its exact versioned locator, so `commit`
/// re-derives and verifies the identical list. Pure in (desk, q, hints).
fn hint_evidence(desk: &Desk, q: &str, hints: &[String]) -> Vec<passages::Passage> {
    let mut out: Vec<passages::Passage> = Vec::new();
    for id in hints {
        if out.len() >= MAX_EXCERPTS {
            break;
        }
        let Some(doc) = desk.sources.get(id) else {
            continue;
        };
        if !doc.meta.reviewed {
            continue;
        }
        let ranked =
            passages::rank_for_ask(std::iter::once(doc), q, MAX_TOP_SOURCE_WINDOWS, |_| true);
        let picked = if ranked.is_empty() {
            substantive_windows(doc, MAX_TOP_SOURCE_WINDOWS)
        } else {
            ranked
        };
        for p in picked {
            if out.len() >= MAX_EXCERPTS {
                break;
            }
            if !out.iter().any(|o: &passages::Passage| {
                o.source == p.source && o.start == p.start && o.end == p.end
            }) {
                out.push(p);
            }
        }
    }
    out
}

/// The final evidence list when retrieval hints are present: the original
/// lexical retrieval MERGED with the hinted reviewed sources (deduped, capped
/// at MAX_EXCERPTS), then the same bounded drill-down as the direct path.
/// With empty hints this is exactly [direct_evidence]. Shared by
/// `prepare_with_hints` and re-derived in `commit`, so both always compute
/// the identical list.
fn hinted_evidence(
    desk: &Desk,
    q: &str,
    history: &[HistoryTurn],
    hints: &[String],
) -> Vec<passages::Passage> {
    if hints.is_empty() {
        return direct_evidence(desk, q, history);
    }
    let mut found = original_retrieval(desk, q);
    for p in hint_evidence(desk, q, hints) {
        if found.len() >= MAX_EXCERPTS {
            break;
        }
        if !found.iter().any(|o: &passages::Passage| {
            o.source == p.source && o.start == p.start && o.end == p.end
        }) {
            found.push(p);
        }
    }
    found.truncate(MAX_EXCERPTS);
    drill_down(desk, q, found, history, false)
}

/// Format a unix timestamp (seconds) as `YYYY-MM-DD HH:MM UTC` for an
/// excerpt header line. Dependency-free civil-from-days conversion.
fn fmt_utc(ts: i64) -> String {
    let days = ts.div_euclid(86_400);
    let secs = ts.rem_euclid(86_400);
    let (h, m) = (secs / 3600, (secs % 3600) / 60);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    format!("{y:04}-{mo:02}-{d:02} {h:02}:{m:02} UTC")
}

/// One header field, kept on a single bounded line (control chars become
/// spaces, capped length) so the excerpt listing stays line-oriented.
fn header_field(s: &str) -> String {
    let clean: String = s
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let mut clean = clean.trim().to_string();
    if clean.len() > 200 {
        let mut cut = 200;
        while !clean.is_char_boundary(cut) {
            cut -= 1;
        }
        clean.truncate(cut);
    }
    clean
}

/// Concise source header for one excerpt in the prompt listing: subject,
/// sender and date of the reviewed original the excerpt was sliced from.
/// This is prompt context ONLY — the excerpt's `text` and `locator` below it
/// stay the exact body slice, so `Desk::resolve` semantics are unchanged.
fn excerpt_header(desk: &Desk, e: &Excerpt) -> String {
    let meta = desk.sources.get(&e.source).map(|s| &s.meta);
    let subject = meta.map_or("(unknown subject)".to_string(), |m| {
        let s = header_field(&m.subject);
        if s.is_empty() {
            "(no subject)".to_string()
        } else {
            s
        }
    });
    let from = match meta {
        Some(m) => {
            let sender = header_field(&m.sender);
            if !sender.is_empty() && sender != m.address {
                format!("{sender} <{}>", m.address)
            } else {
                m.address.clone()
            }
        }
        None => "(unknown sender)".to_string(),
    };
    let date = meta
        .and_then(|m| m.time)
        .map(fmt_utc)
        .unwrap_or_else(|| "undated".to_string());
    format!("Subject: {subject} | From: {from} | Date: {date}")
}

/// The numbered excerpt listing in the answer prompt: each excerpt gets a
/// one-line source header (Subject / From / Date) directly above its exact
/// body text.
fn excerpt_listing(desk: &Desk, excerpts: &[Excerpt]) -> String {
    excerpts
        .iter()
        .map(|e| format!("[{}] {}\n{}", e.index, excerpt_header(desk, e), e.text))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The exact user prompt of the answer request: an optional bounded PRIOR
/// CONVERSATION block first (context, never evidence — capped to the most
/// recent 1 exchange in the reader prompt so multi-turn noise from older
/// turns cannot confuse a small 1.7B on-device reader while `expand_prepare`
/// still sees up to 3 turns for coreference), then the excerpts listed, then
/// the ORIGINAL question right before the reply instruction. Shared by
/// `build_prepared` and the `commit` prompt-match check, so both always
/// compute the identical string.
fn answer_user_prompt(
    desk: &Desk,
    q: &str,
    excerpts: &[Excerpt],
    history: &[HistoryTurn],
) -> String {
    // Keep only the immediately preceding turn (last 2 messages) in the
    // reader's prompt so older turns cannot bleed stale topics into later
    // answers on small 1.7B models.
    let recent = if history.len() > 2 {
        &history[history.len() - 2..]
    } else {
        history
    };
    // Pack the excerpts first and restate the question right before the
    // reply instruction: with the question only at the top, the resident
    // reader anchors on the first listed excerpt and can abstain even when
    // a later excerpt answers (measured on mixed identifier+topic probes).
    format!(
        "{}EXCERPTS (exact slices from reviewed messages):\n{}\n\nQUESTION: {q}\n\nReply with the JSON object only.",
        history_block(recent),
        excerpt_listing(desk, excerpts)
    )
}

/// Build the typed `Prepared` answer request. The user prompt always carries
/// the ORIGINAL question; `found` excerpts are the only evidence; `history`
/// (bounded prior turns of the same thread) is prepended as context marked
/// NOT evidence, dropped/truncated first when the prompt would exceed
/// PROMPT_CAP. `effort` selects the real per-request token/thinking budgets
/// baked into `params`.
fn build_prepared(
    desk: &Desk,
    q: &str,
    found: &[passages::Passage],
    expansion: Option<Expansion>,
    effort: Effort,
    history: Vec<HistoryTurn>,
    hints: Vec<String>,
) -> Result<String, String> {
    let mut excerpts: Vec<Excerpt> = Vec::new();
    for p in found {
        excerpts.push(Excerpt {
            index: excerpts.len() + 1,
            source: p.source.clone(),
            start: p.start,
            end: p.end,
            text: p.text.clone(),
            locator: p.locator.clone(),
        });
    }
    // Size the prompt without history first; history is dropped/truncated to
    // whatever budget remains under PROMPT_CAP.
    let base = answer_user_prompt(desk, q, &excerpts, &[]);
    if base.len() > PROMPT_CAP {
        return Err("The prepared prompt exceeded its bound; nothing was sent.".into());
    }
    let history = fit_history(&history, PROMPT_CAP - base.len());
    let user = answer_user_prompt(desk, q, &excerpts, &history);
    if user.len() > PROMPT_CAP {
        return Err("The prepared prompt exceeded its bound; nothing was sent.".into());
    }
    let prepared = Prepared {
        version: 1,
        epoch: desk.epoch,
        model: desk.engine_pin().model,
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
        expansion,
        history,
        hints,
    };
    serde_json::to_string(&prepared).map_err(|e| e.to_string())
}

/// Shared body of `prepare` / `prepare_with_hints`. `hints` are validated
/// retrieval hint source ids (empty for the plain path).
fn prepare_impl(
    desk: &Desk,
    question: &str,
    effort: &str,
    history_json: Option<&str>,
    hints: Vec<String>,
) -> Result<String, String> {
    let effort = Effort::parse(effort)?;
    let q = validate_question(question)?;
    let history = validate_history(history_json)?;
    // Anaphoric multi-turn follow-ups ("Tell me more about the first one you
    // mentioned", "Who sent that?") require coreference resolution through
    // `expand_prepare` so incidental filler words ("first", "mentioned") do
    // not pull in unrelated reviewed mail.
    if is_followup_reference(q, &history) {
        return Err(
            "Follow-up question needs coreference resolution from the prior conversation.".into(),
        );
    }
    // Deterministic, bounded, reviewed-only candidate excerpts (plus any
    // hinted reviewed sources), drilled into the top-ranked reviewed source
    // when the focused query is shallow (1–2 sources).
    let found = hinted_evidence(desk, q, &history, &hints);
    if found.is_empty() {
        return Err(
            "No eligible reviewed excerpts matched, so nothing was sent to the engine.".into(),
        );
    }
    build_prepared(desk, q, &found, None, effort, history, hints)
}

/// Prepare a bounded Splash request for `question` at `effort` against the
/// current desk. `history_json`, when given, is a bounded JSON array of prior
/// same-thread turns (`{"role","content"}`) carried as context only — never
/// evidence; `None`/empty keeps the single-turn behavior.
pub fn prepare(
    desk: &Desk,
    question: &str,
    effort: &str,
    history_json: Option<&str>,
) -> Result<String, String> {
    prepare_impl(desk, question, effort, history_json, Vec::new())
}

/// Same as [`prepare`], plus retrieval hints (`hint_ids_json`: a JSON array of
/// source ids, e.g. the reviewed external ids the Android host's on-device
/// hybrid vault search returned for this question — ING-598 / VADR-018).
/// Hints only merge CURRENT reviewed desk sources into the candidate excerpt
/// pool; unreviewed/removed/unknown ids are strictly ignored, every excerpt
/// is still built from Rust's own `Desk` sources with its exact versioned
/// locator, and `commit` re-derives and verifies the identical list — so a
/// zero-word-overlap (paraphrase / cross-lingual) question can still be
/// answered from semantically matched reviewed mail with full provenance,
/// with zero weakening of Rust's authority. Empty/absent hints make this
/// byte-identical to [`prepare`].
pub fn prepare_with_hints(
    desk: &Desk,
    question: &str,
    effort: &str,
    history_json: Option<&str>,
    hint_ids_json: Option<&str>,
) -> Result<String, String> {
    let hints = validate_hints(hint_ids_json)?;
    prepare_impl(desk, question, effort, history_json, hints)
}

/// Typed plan for ONE bounded query-only vocabulary expansion. Allowed when
/// the original eligibility-aware retrieval for the validated question is
/// empty OR the question is an anaphoric follow-up in a multi-turn thread;
/// the plan carries no excerpts and no mail text — only the original question
/// (plus optional bounded prior-turn context so the expander can resolve
/// coreference into search vocabulary) — and the desk epoch for staleness.
pub fn expand_prepare(
    desk: &Desk,
    question: &str,
    history_json: Option<&str>,
) -> Result<String, String> {
    let q = validate_question(question)?;
    let history = validate_history(history_json)?;
    if !is_followup_reference(q, &history) && !original_retrieval(desk, q).is_empty() {
        return Err("The original retrieval was not empty, so no expansion is allowed.".into());
    }
    let user = format!(
        "{}QUESTION: {q}\n\nReply with the JSON object only.",
        history_block(&history)
    );
    if user.len() > PROMPT_CAP {
        return Err("The expansion prompt exceeded its bound; nothing was sent.".into());
    }
    let plan = ExpansionPlan {
        version: 1,
        kind: "query-expansion".into(),
        epoch: desk.epoch,
        model: desk.engine_pin().model,
        question: q.into(),
        effort: default_effort(),
        messages: vec![
            Message {
                role: "system".into(),
                content: EXPANSION_SYSTEM.into(),
            },
            Message {
                role: "user".into(),
                content: user,
            },
        ],
        params: json!({
            "temperature": 0.0,
            "max_tokens": 256,
            "seed": 42,
            "stream": false,
            "response_format": { "type": "json_object" },
            "chat_template_kwargs": { "enable_thinking": false },
        }),
        history,
    };
    serde_json::to_string(&plan).map_err(|e| e.to_string())
}

/// Extract the strict-JSON content string from a raw engine envelope. Shared
/// by `commit` and `expand_commit`; every failure is a caller-typed error.
fn engine_content(raw: &str, model: &str) -> Result<String, &'static str> {
    let v: Value = serde_json::from_str(raw).map_err(|_| "The engine reply was not valid JSON.")?;
    if v.get("model").and_then(Value::as_str) != Some(model) {
        return Err("The engine reply named a different model.");
    }
    let choice = v
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .cloned()
        .unwrap_or(Value::Null);
    if choice.get("finish_reason").and_then(Value::as_str) != Some("stop") {
        return Err("The engine reply was truncated or malformed (no clean stop).");
    }
    let content = match choice
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_str)
    {
        Some(c) if !c.trim().is_empty() => c,
        _ => return Err("The engine reply had no content."),
    };
    // Tolerate an optional markdown fence, then require strict JSON. A
    // reasoning engine (think effort) may prefix its reply with a
    // `<think>...</think>` block; that block is stripped here so only the
    // strict JSON object is parsed (the native Android bridge strips it
    // too, before the reply even reaches Rust).
    let mut text = content.trim();
    if text.starts_with("<think>")
        && let Some(end) = text.find("</think>")
    {
        text = text[end + "</think>".len()..].trim();
    }
    if text.starts_with("```")
        && let Some(inner) = text.strip_prefix("```").and_then(|s| s.strip_suffix("```"))
    {
        text = inner.strip_prefix("json").unwrap_or(inner).trim();
    }
    Ok(text.to_string())
}

/// Validate one expansion term. Identifiers may only ever come from the
/// original question, so digit-bearing terms are rejected outright; anything
/// else fails the whole expansion closed. Content terms are NOT filtered:
/// Tier 1 admits any vocabulary the model proposes for the user's own vault
/// (PII/credential redaction belongs to a future remote gateway, VADR-009).
fn validate_term(t: &str) -> Result<String, String> {
    let t = t.trim();
    if t.is_empty() {
        return Err("The expansion reply contained an empty term.".into());
    }
    if t.len() > EXPANSION_TERM_CAP {
        return Err("The expansion reply contained an over-long term.".into());
    }
    if t.bytes().any(|b| b.is_ascii_digit()) {
        return Err(
            "The expansion reply contained a number or identifier; only the original question may carry those."
                .into(),
        );
    }
    Ok(t.to_string())
}

/// Validate an expansion reply against its typed plan and the *current* desk,
/// then retrieve original evidence with the expanded query and return the
/// final `Prepared` answer request. The expanded query is the original
/// question plus the validated terms, so every original compound identifier
/// stays a hard constraint and admission is exactly the ask ranker's. The
/// answer prompt keeps the original question; the terms are never evidence.
/// Every failure is an Err — nothing is sent onward (fail closed).
pub fn expand_commit(desk: &Desk, plan_json: &str, raw: &str) -> Result<String, String> {
    let pin = desk.engine_pin();
    let plan: ExpansionPlan =
        serde_json::from_str(plan_json).map_err(|_| "Invalid expansion plan.".to_string())?;
    if plan.version != 1 || plan.kind != "query-expansion" {
        return Err("Invalid expansion plan.".into());
    }
    if plan.model != pin.model {
        return Err("The expansion plan named an unexpected model.".into());
    }
    if plan.epoch != desk.epoch {
        return Err(
            "The desk changed while the engine was running, so the expansion was discarded.".into(),
        );
    }
    let q = validate_question(&plan.question)?;
    if plan.question != q {
        return Err("Invalid expansion plan.".into());
    }
    // The bounded prior-turn context on the plan is re-validated strictly:
    // a tampered history fails closed here.
    check_history(&plan.history)?;
    // The chosen effort applies to the expanded ASK request (never to the
    // expansion request itself, which stays non-streaming and bounded).
    let effort = Effort::parse(&plan.effort)?;
    // Expansion is allowed only when original retrieval is empty or when
    // resolving an anaphoric multi-turn follow-up.
    if !is_followup_reference(q, &plan.history) && !original_retrieval(desk, q).is_empty() {
        return Err("The original retrieval was not empty, so no expansion is allowed.".into());
    }
    let text = engine_content(raw, &pin.model).map_err(|e| e.to_string())?;
    let reply: ExpansionReply = serde_json::from_str(&text)
        .map_err(|_| "The expansion reply was not the required strict JSON object.".to_string())?;
    if reply.terms.len() > MAX_EXPANSION_TERMS {
        return Err("The expansion reply carried too many terms.".into());
    }
    let mut terms: Vec<String> = Vec::new();
    let mut total = 0usize;
    for t in &reply.terms {
        let term = validate_term(t)?;
        total += term.len();
        if total > EXPANSION_CAP {
            return Err("The expansion reply exceeded its total bound.".into());
        }
        if !terms.contains(&term) {
            terms.push(term);
        }
    }
    if terms.is_empty() {
        return Err(
            "The expansion reply carried no usable terms, so nothing was sent to the engine."
                .into(),
        );
    }
    // Retrieve original evidence with the expanded query. Original hard
    // (digit-bearing) tokens of the question remain hard constraints inside
    // the ranker, and admission is unchanged. When the expanded retrieval is
    // still empty and the question is broad (no hard token), fall back to
    // bounded excerpts from the most recent reviewed sources so a broad
    // vault question ("What's most important in vault?") still reaches the
    // model with real, locator-backed evidence.
    let expanded = expanded_query(q, &plan.history, &terms);
    let found = expanded_evidence(desk, q, &expanded, &plan.history);
    if found.is_empty() {
        return Err(
            "No eligible reviewed excerpts matched, so nothing was sent to the engine.".into(),
        );
    }
    build_prepared(
        desk,
        q,
        &found,
        Some(Expansion { terms }),
        effort,
        plan.history,
        Vec::new(),
    )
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
            index: e.index,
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
            p.expansion.as_ref(),
        ));
    }
    if p.excerpts.is_empty() || p.excerpts.len() > MAX_EXCERPTS {
        return Ok(rejected(&pin.model, "The prepared excerpt set is invalid."));
    }
    // The prepared plan's bounded prior-turn history is re-validated strictly:
    // a tampered history fails closed here.
    if check_history(&p.history).is_err() {
        return Ok(rejected(
            &pin.model,
            "The prepared conversation history is invalid.",
        ));
    }
    // The prepared retrieval hints are re-validated strictly too: a tampered
    // hint list fails closed here.
    if check_hints(&p.hints).is_err() {
        return Ok(rejected(
            &pin.model,
            "The prepared retrieval hints are invalid.",
        ));
    }
    let q = match validate_question(&p.question) {
        Ok(q) if p.question == q => q,
        _ => {
            return Ok(rejected(
                &pin.model,
                "The prepared question is no longer valid.",
            ));
        }
    };
    // The answer prompt must be exactly what `prepare` would build for the
    // original question over these excerpts with this history: the optional
    // PRIOR CONVERSATION block (marked NOT evidence) first, then the excerpts
    // (each with its Subject/From/Date header) listed, then the ORIGINAL
    // question (never the expansion terms) right before the reply instruction.
    let expected_user = answer_user_prompt(desk, q, &p.excerpts, &p.history);
    let prompt_ok = p.messages.len() == 2
        && p.messages[0].role == "system"
        && p.messages[1].role == "user"
        && p.messages[1].content == expected_user;
    if !prompt_ok {
        return Ok(rejected(
            &pin.model,
            "The answer prompt did not carry the original question.",
        ));
    }
    // The excerpt list is re-derived deterministically from the current desk through
    // the same pure helper `prepare`/`expand_commit` used (direct retrieval plus
    // the bounded multi-window drill-down — merged with the hinted reviewed
    // sources when the plan carries retrieval hints — or the expanded retrieval /
    // bounded recent-reviewed fallback for an expansion-backed plan), so a tampered
    // or hand-crafted excerpt list fails closed here exactly as at prepare time. For an
    // expansion-backed plan the terms are re-validated first: they must still be
    // the typed, capped, digit-free set (so original compound identifiers and
    // admission are enforced and the rewrite can never become evidence).
    let expected: Vec<passages::Passage> = match &p.expansion {
        Some(exp) => {
            if exp.terms.is_empty()
                || exp.terms.len() > MAX_EXPANSION_TERMS
                || exp.terms.iter().map(|t| t.len()).sum::<usize>() > EXPANSION_CAP
            {
                return Ok(rejected(&pin.model, "The prepared expansion is invalid."));
            }
            for t in &exp.terms {
                if validate_term(t).as_deref() != Ok(t.as_str()) {
                    return Ok(rejected(&pin.model, "The prepared expansion is invalid."));
                }
            }
            let expanded = expanded_query(q, &p.history, &exp.terms);
            expanded_evidence(desk, q, &expanded, &p.history)
        }
        None => hinted_evidence(desk, q, &p.history, &p.hints),
    };
    let same = expected.len() == p.excerpts.len()
        && expected.iter().zip(p.excerpts.iter()).all(|(e, x)| {
            e.source == x.source
                && e.start == x.start
                && e.end == x.end
                && e.text == x.text
                && e.locator == x.locator
        });
    if !same {
        return Ok(rejected(
            &pin.model,
            "The prepared excerpts do not match the retrieval over the current originals.",
        ));
    }
    // --- transport-level reply envelope ---
    let text = match engine_content(raw, &pin.model) {
        Ok(t) => t,
        Err(e) => return Ok(rejected(&pin.model, e)),
    };
    let reply: ModelReply = match serde_json::from_str(&text) {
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
                p.expansion.as_ref(),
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
                p.expansion.as_ref(),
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
            // Grounded natural synthesis is allowed: the answer may be a
            // summary/paraphrase strictly supported by the cited excerpts.
            // Provenance is enforced by the checks above (pinned model,
            // clean stop, strict JSON shape, in-range citations, locators
            // resolving on the current desk), not by verbatim-substring
            // matching.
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
                    p.expansion.as_ref(),
                ));
            }
            Ok(result(
                &pin.model,
                "answered",
                "Answered from the cited excerpts.",
                Some(answer),
                citations_of(&p.excerpts, &indices),
                p.expansion.as_ref(),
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

// ---------------------------------------------------------------------------
// Unit tests for retrieval hints (all mail synthetic; ING-598 / VADR-018)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Desk;
    use serde_json::json;

    /// One synthetic .eml (plain text body, no quoted-printable soft breaks).
    fn synthetic_eml(mid: &str, body: &str) -> Vec<u8> {
        format!(
            "From: Depot Desk <depot@example.test>\r\nTo: Robin <robin@example.test>\r\n\
             Date: Sun, 07 Dec 2026 08:15:00 +0100\r\nMessage-ID: <{mid}>\r\n\
             Subject: Parcel notification\r\nContent-Type: text/plain; charset=\"utf-8\"\r\n\
             MIME-Version: 1.0\r\n\r\n{body}"
        )
        .into_bytes()
    }

    fn only_id(d: &Desk) -> String {
        d.sources.keys().next().unwrap().clone()
    }

    fn raw_reply(model: &str, finish: &str, content: Option<&str>) -> String {
        json!({
            "id": "chatcmpl-test",
            "object": "chat.completion",
            "created": 0,
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": content },
                "finish_reason": finish,
            }],
            "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
        })
        .to_string()
    }

    #[test]
    fn prepare_with_hints_rescues_zero_word_overlap_and_commit_verifies() {
        let mut d = Desk::new();
        // Body shares ZERO words with the question below.
        let raw = synthetic_eml(
            "courier-note@example.test",
            "Parcel GLB-88 arrives Thursday morning at the depot. Pickup code 4471.",
        );
        d.import(&raw, false, true).unwrap();
        let id = only_id(&d);
        let q = "storm roof compensation";
        // Plain prepare fails closed: the lexical retrieval is empty.
        assert!(prepare(&d, q, "default", None).is_err());
        assert!(prepare_with_hints(&d, q, "default", None, None).is_err());
        // The hint pointing at the reviewed source rescues the question.
        let hints = json!([id]).to_string();
        let prepared =
            prepare_with_hints(&d, q, "default", None, Some(&hints)).expect("hint rescues");
        let p: Value = serde_json::from_str(&prepared).unwrap();
        assert_eq!(p["hints"].as_array().unwrap().len(), 1);
        let ex = p["excerpts"].as_array().unwrap();
        assert!(!ex.is_empty() && ex.len() <= MAX_EXCERPTS);
        for e in ex {
            assert_eq!(e["source"].as_str().unwrap(), id);
            // Every hinted excerpt carries a versioned locator that resolves
            // against the current reviewed source.
            let loc = serde_json::to_string(&e["locator"]).unwrap();
            assert!(d.resolve(&loc).is_ok());
        }
        // commit re-derives the identical hinted list and verifies the reply.
        let reply = raw_reply(
            MODEL_ID,
            "stop",
            Some(
                r#"{"status":"answered","answer":"The depot holds parcel GLB-88; pickup code 4471.","citations":[1],"reason":"test"}"#,
            ),
        );
        let res = commit(&d, &prepared, &reply).unwrap();
        let v: Value = serde_json::from_str(&res).unwrap();
        assert_eq!(v["status"], "answered");
        assert_eq!(v["citations"][0]["source"].as_str().unwrap(), id);
    }

    #[test]
    fn prepare_with_hints_strictly_ignores_unreviewed_removed_unknown_ids() {
        let mut d = Desk::new();
        // Reviewed source A with a lexically matching body.
        let a = synthetic_eml(
            "storm@example.test",
            "Storm damage to the roof is covered; claim ST-9 approved.",
        );
        d.import(&a, false, true).unwrap();
        let id_a = only_id(&d);
        // Unreviewed source B (zero overlap with the storm question).
        let b = synthetic_eml(
            "parcel@example.test",
            "Parcel GLB-88 arrives Thursday morning at the depot. Pickup code 4471.",
        );
        d.import(&b, false, false).unwrap();
        let id_b = d.sources.keys().find(|k| **k != id_a).unwrap().clone();

        // (a) With a lexical hit on reviewed A, hints at the unreviewed B and
        // at a nonexistent id never enter the excerpt pool.
        let q = "storm roof compensation";
        let hints = json!([id_b, "nonexistent-source-id"]).to_string();
        let prepared = prepare_with_hints(&d, q, "default", None, Some(&hints)).unwrap();
        let p: Value = serde_json::from_str(&prepared).unwrap();
        let ex = p["excerpts"].as_array().unwrap();
        assert!(!ex.is_empty());
        for e in ex {
            assert_eq!(e["source"].as_str().unwrap(), id_a);
        }

        // (b) A zero-overlap question rescued ONLY by an unreviewed hint, an
        // unknown hint, or no hint at all fails closed.
        let q2 = "courier delivery window";
        assert!(
            prepare_with_hints(&d, q2, "default", None, Some(&json!([id_b]).to_string())).is_err()
        );
        assert!(
            prepare_with_hints(&d, q2, "default", None, Some(&json!(["nope"]).to_string()))
                .is_err()
        );
        assert!(prepare_with_hints(&d, q2, "default", None, Some("[]")).is_err());
        assert!(prepare(&d, q2, "default", None).is_err());

        // (c) A hint at a REMOVED (formerly reviewed) source is ignored too.
        let c = synthetic_eml(
            "temp@example.test",
            "Temporary note about nothing in particular, ref ZZ-1.",
        );
        d.import(&c, false, true).unwrap();
        let id_c = d
            .sources
            .keys()
            .find(|k| **k != id_a && **k != id_b)
            .unwrap()
            .clone();
        d.remove(&id_c);
        assert!(
            prepare_with_hints(&d, q2, "default", None, Some(&json!([id_c]).to_string())).is_err()
        );

        // (d) Malformed hint documents fail closed.
        assert!(prepare_with_hints(&d, q2, "default", None, Some("{\"a\":1}")).is_err());
        assert!(prepare_with_hints(&d, q2, "default", None, Some("[1,2]")).is_err());
        assert!(prepare_with_hints(&d, q2, "default", None, Some("[\"\"]")).is_err());
        let many = json!((0..20).map(|i| format!("id{i}")).collect::<Vec<_>>()).to_string();
        assert!(prepare_with_hints(&d, q2, "default", None, Some(&many)).is_err());
    }

    #[test]
    fn commit_rejects_tampered_hints() {
        let mut d = Desk::new();
        let raw = synthetic_eml(
            "courier-note@example.test",
            "Parcel GLB-88 arrives Thursday morning at the depot. Pickup code 4471.",
        );
        d.import(&raw, false, true).unwrap();
        let id = only_id(&d);
        let q = "storm roof compensation";
        let prepared =
            prepare_with_hints(&d, q, "default", None, Some(&json!([id]).to_string())).unwrap();
        let mut p: Value = serde_json::from_str(&prepared).unwrap();
        // A tampered hint list (duplicate) fails closed at commit.
        p["hints"] = json!([id, id]);
        let reply = raw_reply(
            MODEL_ID,
            "stop",
            Some(r#"{"status":"answered","answer":"x","citations":[1],"reason":"t"}"#),
        );
        let res = commit(&d, &p.to_string(), &reply).unwrap();
        let v: Value = serde_json::from_str(&res).unwrap();
        assert_eq!(v["status"], "rejected");
    }
}
