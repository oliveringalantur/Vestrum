//! General-purpose correspondence audit: which explicit requests in reviewed
//! mail were answered by an explicit reply, and which still need one.
//!
//! Every item carries original evidence with a **versioned locator**: a
//! half-open UTF-8 byte interval into the decoded body of the message it came
//! from (`start`/`end`, kept for direct body grounding) plus a
//! [`Locator`] (projection identity + span, bounded by the passage window
//! cap) built at parse time exactly like claim spans in
//! [`crate::source`]. Evidence-bearing UI actions resolve that locator via
//! [`crate::Desk::resolve_locator`], which fails closed on excluded, removed
//! or stale sources. Nothing here is keyed to a particular message, address
//! or subject; threads come from Message-ID / In-Reply-To headers plus a
//! `Re:` subject grouping, and request/answer detection uses generic sentence
//! patterns only. Only reviewed sources participate.
//!
//! Each item has exactly one status:
//! - `answered` — an explicit reply exists among later reviewed messages of
//!   the same thread; `answers` carries the reply evidence locators;
//! - `unresolved` — open: no reply among reviewed messages at all;
//! - `uncertain` — abstention with a reason: ambiguous entailment (a topical
//!   but non-answering reply), quoted repetition only, or competing explicit
//!   answers. "Which still need a reply" = `unresolved` + `uncertain`.
//!
//! Deliberate abstentions, carried over from the prototype and tightened per
//! the follow-up review packet (2026-12-06, section 3):
//! - quoted repetition: `>`-quoted lines, `On ... wrote:` headers and
//!   `-----Original Message-----` blocks are never original evidence, so a
//!   question repeated inside a quote is neither a new request nor an answer;
//! - ambiguous entailment: a later message that merely shares vocabulary with
//!   a request does not answer it. A reply counts only with an explicit
//!   signal (sentence-initial or clause-initial yes/no, an explicit response
//!   cue, or a typed value for the asked wh-category) plus content overlap.
//!   Ubiquitous copula tokens (is/are/was/has/…) are deliberately NOT
//!   polarity triggers, so a topical "… gate is limited …" reply never
//!   answers a yes/no request (root cause C9);
//! - hard-wrapped lines are joined (bounded) before sentence segmentation, so
//!   a question split across lines is still one request (root cause C8);
//! - clock times (HH:MM) are detected on the raw sentence bytes, because
//!   tokenization splits on ':' (root cause C10); weekday/month/temporal
//!   words also match their plural forms;
//! - multiple competing explicit answers surface as `uncertain`
//!   ("competing answers"), not as a plain `answered` (root cause C2).
use crate::locator::Locator;
use crate::passages::WINDOW_CAP;
use crate::search;
use crate::source::Source;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize)]
pub struct Evidence {
    pub source: String,
    pub start: usize,
    pub end: usize,
    pub text: String,
    /// Versioned locator for the same span, bounded by the passage window
    /// cap. Evidence-bearing clicks resolve it via `Desk::resolve` against
    /// the current reviewed source; `start`/`end` keep the raw range for
    /// direct body grounding.
    pub locator: Locator,
}

#[derive(Clone, Debug, Serialize)]
pub struct ThreadInfo {
    pub key: String,
    pub participants: Vec<String>,
    pub subjects: Vec<String>,
    pub messages: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct AuditItem {
    pub kind: &'static str,
    pub thread: String,
    pub status: &'static str,
    pub reason: String,
    pub request: Evidence,
    pub answers: Vec<Evidence>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub requests: usize,
    pub answered: usize,
    pub unresolved: usize,
    pub uncertain: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct Audit {
    pub version: u8,
    pub filter: String,
    pub question: String,
    pub threads: Vec<ThreadInfo>,
    pub summary: Summary,
    pub items: Vec<AuditItem>,
}

#[derive(Clone, Debug, Serialize)]
pub struct BaselineRow {
    pub request: String,
    pub thread: String,
    pub predicted: &'static str,
    pub evidence_source: Option<String>,
    pub evidence_quoted: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Baselines {
    pub latest_message: Vec<BaselineRow>,
    pub lexical: Vec<BaselineRow>,
}

// ---------------------------------------------------------------------------
// Body segmentation
// ---------------------------------------------------------------------------

/// Byte intervals of the body that are quoted or transport material, never
/// original assertions: `>`-quoted lines, `On ... wrote:` headers,
/// `-----Original Message-----` and the `-- ` signature separator.
fn quoted_intervals(body: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut offset = 0;
    for chunk in body.split_inclusive('\n') {
        let line = chunk.trim_end_matches(['\r', '\n']);
        let t = line.trim_start();
        if t.starts_with('>')
            || t.starts_with("-----Original Message-----")
            || t == "-- "
            || (t.starts_with("On ") && t.ends_with(" wrote:"))
        {
            out.push((offset, offset + chunk.len()));
        }
        offset += chunk.len();
    }
    out
}

/// Split `body[start..end]` into sentence spans. Boundaries are `.`, `!`,
/// `?` followed by whitespace/end of range, and — only when
/// `split_newlines` is set — newlines. Only ASCII bytes are treated as
/// boundaries, so multibyte characters never split a span.
fn segment_range(
    body: &str,
    mut start: usize,
    end: usize,
    out: &mut Vec<(usize, usize)>,
    split_newlines: bool,
) {
    let bytes = body.as_bytes();
    while start < end && bytes[start].is_ascii_whitespace() {
        start += 1;
    }
    let mut s = start;
    let mut i = start;
    while i < end {
        let b = bytes[i];
        let term = b == b'.' || b == b'!' || b == b'?';
        let boundary = (split_newlines && b == b'\n')
            || (term && (i + 1 >= end || bytes[i + 1].is_ascii_whitespace()));
        if boundary {
            out.push((s, i + 1));
            i += 1;
            while i < end && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            s = i;
        } else {
            i += 1;
        }
    }
    if s < end {
        out.push((s, end));
    }
}

/// At most this many physical lines join into one logical line, and a joined
/// span never exceeds the passage window cap (the bound locators enforce).
const JOIN_MAX_LINES: usize = 6;

/// Logical lines of an original (non-quoted) region: runs of consecutive
/// non-empty lines are hard-wrapped prose and join into one logical line
/// whose span covers the embedded newlines (bounded join, root cause C8).
/// Blank lines end a logical line.
fn logical_lines(body: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut out = vec![];
    let mut group_start = start;
    let mut count = 0usize;
    let mut i = start;
    while i < end {
        let nl = body[i..end].find('\n').map(|p| i + p + 1).unwrap_or(end);
        let line = body[i..nl].trim_end_matches(['\r', '\n']);
        if line.trim().is_empty() {
            if count > 0 {
                out.push((group_start, i));
                count = 0;
            }
        } else {
            if count == 0 {
                group_start = i;
            }
            count += 1;
            if count >= JOIN_MAX_LINES || nl - group_start > WINDOW_CAP {
                out.push((group_start, nl));
                count = 0;
            }
        }
        i = nl;
    }
    if count > 0 {
        out.push((group_start, end));
    }
    out
}

/// Sentences of the original (non-quoted) regions of a body, with byte spans.
/// Hard-wrapped lines are joined first (bounded), so a question split across
/// lines is one sentence; sentence-internal newlines then only split at
/// terminal punctuation.
fn original_sentences(body: &str) -> Vec<(usize, usize)> {
    let quoted = quoted_intervals(body);
    let mut out = vec![];
    let mut pos = 0;
    for &(qs, qe) in &quoted {
        if qs > pos {
            for (ls, le) in logical_lines(body, pos, qs) {
                segment_range(body, ls, le, &mut out, false);
            }
        }
        pos = qe;
    }
    if pos < body.len() {
        for (ls, le) in logical_lines(body, pos, body.len()) {
            segment_range(body, ls, le, &mut out, false);
        }
    }
    out
}

/// Sentences that live entirely inside quoted regions (for diagnostics only).
fn quoted_sentences(body: &str) -> Vec<(usize, usize)> {
    let mut out = vec![];
    for &(qs, qe) in &quoted_intervals(body) {
        segment_range(body, qs, qe, &mut out, true);
    }
    out
}

// ---------------------------------------------------------------------------
// Lexical helpers
// ---------------------------------------------------------------------------

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// Lowercased, whitespace-collapsed and space-padded form for phrase matching.
fn norm(s: &str) -> String {
    let mut n = String::with_capacity(s.len() + 2);
    n.push(' ');
    n.push_str(
        &s.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase(),
    );
    n.push(' ');
    n
}

fn has_phrase(normed: &str, phrase: &str) -> bool {
    let mut pat = String::with_capacity(phrase.len() + 2);
    pat.push(' ');
    pat.push_str(phrase);
    pat.push(' ');
    normed.contains(&pat)
}

const STOPWORDS: &[&str] = &[
    "about", "after", "again", "their", "there", "these", "thing", "this", "thank", "thanks",
    "that", "the", "and", "for", "from", "have", "has", "hello", "kind", "let", "more", "not",
    "please", "regards", "was", "were", "will", "with", "would", "you", "your",
];

fn content_words(s: &str) -> Vec<String> {
    words(s)
        .into_iter()
        .filter(|w| w.len() >= 5 && !STOPWORDS.contains(&w.as_str()))
        .collect()
}

/// Exact or shared-prefix (>= 5 chars) overlap between two content-word sets.
fn overlap(a: &[String], b: &[String]) -> usize {
    a.iter()
        .filter(|x| {
            b.iter().any(|y| {
                x.as_str() == y.as_str()
                    || (x.len() >= 5
                        && y.len() >= 5
                        && (x.starts_with(y.as_str()) || y.starts_with(x.as_str())))
            })
        })
        .count()
}

// ---------------------------------------------------------------------------
// Request detection
// ---------------------------------------------------------------------------

const WH_WORDS: &[&str] = &["who", "what", "when", "where", "why", "how", "which"];
const AUX_WORDS: &[&str] = &[
    "am", "is", "are", "was", "were", "do", "does", "did", "can", "could", "will", "would",
    "shall", "should", "has", "have", "had", "may", "might",
];
const IMPERATIVE_PREFIXES: &[&str] = &[
    "please tell me",
    "please send",
    "please confirm",
    "please let me know",
    "please advise",
    "please provide",
    "let me know",
    "tell me",
    "send me",
    "kindly send",
    "kindly confirm",
    "can you",
    "could you",
    "would you",
    "will you",
    "i would like to know",
    "i'd like to know",
    "we would like to know",
];

#[derive(Clone, Debug)]
struct Request {
    start: usize,
    end: usize,
    text: String,
    /// "when" | "amount" | "number" | "other"
    wh: Option<String>,
    yesno: bool,
    imperative: bool,
    content: Vec<String>,
}

fn classify_request(sentence: &str) -> Option<Request> {
    let t = sentence.trim();
    if t.len() < 8 {
        return None;
    }
    let toks = words(t);
    let mut wh: Option<String> = None;
    let mut yesno = false;
    let mut imperative = false;
    if t.ends_with('?') {
        for w in toks.iter().take(4) {
            if WH_WORDS.contains(&w.as_str()) {
                wh = Some(match w.as_str() {
                    "how" if toks.get(1).map(String::as_str) == Some("much") => "amount".into(),
                    "how" if toks.get(1).map(String::as_str) == Some("many") => "number".into(),
                    "what" if toks.get(1).map(String::as_str) == Some("time") => "when".into(),
                    "when" => "when".into(),
                    other => other.to_string(),
                });
                break;
            }
            if AUX_WORDS.contains(&w.as_str()) {
                yesno = true;
                break;
            }
        }
    } else {
        let n = norm(t);
        if IMPERATIVE_PREFIXES.iter().any(|p| has_phrase(&n, p)) {
            imperative = true;
            for w in &toks {
                if WH_WORDS.contains(&w.as_str()) {
                    wh = Some(w.clone());
                    break;
                }
            }
        }
    }
    if wh.is_none() && !yesno && !imperative {
        return None;
    }
    Some(Request {
        start: 0,
        end: 0,
        text: t.to_string(),
        wh,
        yesno,
        imperative,
        content: content_words(t),
    })
}

// ---------------------------------------------------------------------------
// Explicit-answer test (the abstention boundary)
// ---------------------------------------------------------------------------

const ANSWER_TOKENS: &[&str] = &[
    "yes",
    "no",
    "sure",
    "certainly",
    "indeed",
    "ok",
    "okay",
    "gladly",
    "affirmative",
    "negative",
];
const RESPONSE_CUES: &[&str] = &[
    "we can",
    "we could",
    "you can",
    "you will",
    "you do not need",
    "you don't need",
    "do not need",
    "don't need",
    "i can confirm",
    "we confirm",
    "please confirm",
    "confirmed",
    "approve",
    "approved",
    "approval",
    "denied",
    "deny",
    "declined",
    "decline",
    "not possible",
    "rejected",
    "granted",
    "scheduled",
    "processed",
    "attached",
    "enclosed",
    "here is",
    "here are",
    "please find",
    "takes effect",
    "effective from",
    "the answer is",
    "we have sent",
    "i have sent",
    "we sent",
    "i sent",
];
/// Explicit polarity signals for yes/no and imperative requests. Ubiquitous
/// copula tokens (is/are/was/were/has/have/been) are deliberately absent:
/// they made any topical "… is limited …" reply count as an answer (C9).
const POLARITY_WORDS: &[&str] = &[
    "will", "won't", "do", "does", "did", "don't", "not", "can", "cannot", "can't", "may", "must",
];
const MONTHS: &[&str] = &[
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
    "jan",
    "feb",
    "mar",
    "apr",
    "jun",
    "jul",
    "aug",
    "sep",
    "sept",
    "oct",
    "nov",
    "dec",
];
const WEEKDAYS: &[&str] = &[
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const TEMPORAL: &[&str] = &[
    "tomorrow",
    "today",
    "tonight",
    "yesterday",
    "morning",
    "afternoon",
    "evening",
];

/// List membership including the regular plural ("saturdays" → "saturday").
fn known_or_plural(list: &[&str], tok: &str) -> bool {
    list.contains(&tok)
        || tok
            .strip_suffix('s')
            .is_some_and(|base| base.len() >= 3 && list.contains(&base))
}

/// A valid HH:MM clock time anywhere in the raw sentence. Tokenization splits
/// on ':' so this must scan raw bytes, never `words()` (root cause C10).
/// Multibyte UTF-8 bytes are >= 0x80 and can never match the ASCII pattern.
fn has_clock_time(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i + 5 <= b.len() {
        if b[i].is_ascii_digit()
            && b[i + 1].is_ascii_digit()
            && b[i + 2] == b':'
            && b[i + 3].is_ascii_digit()
            && b[i + 4].is_ascii_digit()
        {
            let hh = (b[i] - b'0') as u32 * 10 + (b[i + 1] - b'0') as u32;
            let mm = (b[i + 3] - b'0') as u32 * 10 + (b[i + 4] - b'0') as u32;
            if hh < 24 && mm < 60 {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// All HH:MM spans of a sentence, for answer-value signatures.
fn clock_times(s: &str) -> Vec<String> {
    let b = s.as_bytes();
    let mut out = vec![];
    let mut i = 0;
    while i + 5 <= b.len() {
        if b[i].is_ascii_digit()
            && b[i + 1].is_ascii_digit()
            && b[i + 2] == b':'
            && b[i + 3].is_ascii_digit()
            && b[i + 4].is_ascii_digit()
        {
            let hh = (b[i] - b'0') as u32 * 10 + (b[i + 1] - b'0') as u32;
            let mm = (b[i + 3] - b'0') as u32 * 10 + (b[i + 4] - b'0') as u32;
            if hh < 24 && mm < 60 {
                out.push(s[i..i + 5].to_string());
                i += 5;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn has_date_time(sent: &str) -> bool {
    if has_clock_time(sent) {
        return true;
    }
    words(sent).iter().any(|t| {
        known_or_plural(MONTHS, t)
            || known_or_plural(WEEKDAYS, t)
            || known_or_plural(TEMPORAL, t)
            || (t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit()) && t.starts_with("20"))
    })
}

/// Temporal tokens of a sentence (clock times, weekday/month/temporal words,
/// 20xx years) — the comparable "value" of a when-answer.
fn date_time_value(sent: &str) -> String {
    let mut parts = clock_times(sent);
    parts.extend(words(sent).into_iter().filter(|t| {
        known_or_plural(MONTHS, t)
            || known_or_plural(WEEKDAYS, t)
            || known_or_plural(TEMPORAL, t)
            || (t.len() == 4 && t.bytes().all(|b| b.is_ascii_digit()) && t.starts_with("20"))
    }));
    parts.join(",")
}

fn has_amount(sent: &str) -> bool {
    amount_value(sent).is_some()
}

/// Maximal ASCII digit runs of a byte slice (byte reads never split a
/// multibyte character the way str slicing can).
fn digit_runs(bytes: &[u8]) -> Vec<String> {
    let mut out = vec![];
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            out.push(String::from_utf8_lossy(&bytes[start..i]).into_owned());
        } else {
            i += 1;
        }
    }
    out
}

/// The comparable "value" of an amount answer: digits near a currency marker.
/// All scanning happens on raw bytes: `to_lowercase()` can change byte
/// offsets, so str slicing at computed offsets could split a multibyte char.
fn amount_value(sent: &str) -> Option<String> {
    let lower = sent.to_lowercase();
    let lower_bytes = lower.as_bytes();
    for cur in ["eur", "chf", "usd", "gbp", "euro", "dollar", "franc"] {
        if let Some(pos) = lower.find(cur) {
            let lo = pos.saturating_sub(8);
            let hi = (pos + cur.len() + 8).min(lower_bytes.len());
            let digits = digit_runs(&lower_bytes[lo..hi]);
            if !digits.is_empty() {
                return Some(format!("{}:{}", digits.join(""), cur));
            }
        }
    }
    let raw = sent.as_bytes();
    for sym in ['€', '£', '$'] {
        let mut buf = [0u8; 4];
        let s = sym.encode_utf8(&mut buf);
        if let Some(pos) = sent.find(sym) {
            let lo = pos.saturating_sub(8);
            let hi = (pos + s.len() + 8).min(raw.len());
            let digits = digit_runs(&raw[lo..hi]);
            if !digits.is_empty() {
                return Some(format!("{}:{}", digits.join(""), sym));
            }
        }
    }
    if norm(sent).contains(" amount of ") {
        return Some("amount-of".to_string());
    }
    None
}

fn has_number(toks: &[String]) -> bool {
    toks.iter()
        .any(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
}

/// A short preamble followed by ": yes/no …" ("Regarding the rent: yes, …")
/// still carries the answer in clause-initial position.
fn clause_initial_answer_token(sent: &str) -> Option<String> {
    let colon = sent.find(':')?;
    if !(3..=60).contains(&colon) {
        return None;
    }
    let rest = sent[colon + 1..].trim_start();
    let tok = words(rest).into_iter().next()?;
    ANSWER_TOKENS.contains(&tok.as_str()).then_some(tok)
}

/// Does this reply sentence explicitly answer the request? Anything weaker is
/// an abstention, never an answer.
fn explicit_answer(sent: &str, req: &Request) -> bool {
    let toks = words(sent);
    let first = toks.first().map(String::as_str).unwrap_or("");
    if ANSWER_TOKENS.contains(&first) || (toks.len() >= 2 && toks[0] == "of" && toks[1] == "course")
    {
        return true;
    }
    let ov = overlap(&req.content, &content_words(sent));
    if ov > 0 && clause_initial_answer_token(sent).is_some() {
        return true;
    }
    if let Some(wh) = &req.wh {
        match wh.as_str() {
            "when" if has_date_time(sent) => return true,
            "amount" if has_amount(sent) => return true,
            "number" if has_number(&toks) => return true,
            _ => {}
        }
    }
    let n = norm(sent);
    let cue = RESPONSE_CUES.iter().any(|c| has_phrase(&n, c));
    if cue && ov > 0 {
        return true;
    }
    // Yes/no or imperative requests need an explicit polarity signal; bare
    // copulas (is/are/was/has/…) no longer trigger this (root cause C9).
    if (req.yesno || req.imperative)
        && ov > 0
        && toks.iter().any(|t| POLARITY_WORDS.contains(&t.as_str()))
    {
        return true;
    }
    false
}

/// The comparable value of an explicit answer, when one can be extracted:
/// yes/no polarity, or the typed value for the asked wh-category. Used to
/// detect competing answers (root cause C2).
fn answer_value(sent: &str, req: &Request) -> Option<String> {
    let toks = words(sent);
    if let Some(f) = toks.first()
        && ANSWER_TOKENS.contains(&f.as_str())
    {
        return Some(format!("yn:{f}"));
    }
    if let Some(tok) = clause_initial_answer_token(sent) {
        return Some(format!("yn:{tok}"));
    }
    match req.wh.as_deref() {
        Some("when") => {
            let v = date_time_value(sent);
            (!v.is_empty()).then(|| format!("when:{v}"))
        }
        Some("amount") => amount_value(sent).map(|v| format!("amount:{v}")),
        Some("number") => {
            let v: Vec<String> = toks
                .iter()
                .filter(|t| !t.is_empty() && t.bytes().all(|b| b.is_ascii_digit()))
                .cloned()
                .collect();
            (!v.is_empty()).then(|| format!("number:{}", v.join(",")))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Threading
// ---------------------------------------------------------------------------

fn base_subject(subject: &str) -> String {
    let mut s = subject.trim().to_lowercase();
    loop {
        let t = s.trim_start();
        let stripped = ["re:", "fw:", "fwd:"]
            .iter()
            .find_map(|p| t.strip_prefix(p));
        match stripped {
            Some(rest) => s = rest.trim_start().to_string(),
            None => break,
        }
    }
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn has_thread_prefix(subject: &str) -> bool {
    let t = subject.trim_start().to_lowercase();
    ["re:", "fw:", "fwd:"].iter().any(|p| t.starts_with(p))
}

/// Group docs into threads via In-Reply-To chains, with a subject fallback for
/// `Re:` mail whose parent is not in the set. Returns thread infos and the
/// thread index of each doc (docs must be pre-sorted).
pub fn group(docs: &[&Source]) -> (Vec<ThreadInfo>, Vec<usize>) {
    let n = docs.len();
    let by_mid: BTreeMap<&str, usize> = docs
        .iter()
        .enumerate()
        .filter(|(_, d)| !d.message_id.is_empty())
        .map(|(i, d)| (d.message_id.as_str(), i))
        .collect();
    let mut uf: Vec<usize> = (0..n).collect();
    fn find(uf: &mut [usize], mut x: usize) -> usize {
        while uf[x] != x {
            uf[x] = uf[uf[x]];
            x = uf[x];
        }
        x
    }
    for (i, d) in docs.iter().enumerate() {
        if let Some(p) = d.parent.split_whitespace().next()
            && let Some(&j) = by_mid.get(p)
            && j != i
        {
            let (a, b) = (find(&mut uf, i), find(&mut uf, j));
            uf[a] = b;
        }
    }
    let mut by_subj: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (i, d) in docs.iter().enumerate() {
        by_subj
            .entry(base_subject(&d.meta.subject))
            .or_default()
            .push(i);
    }
    for idxs in by_subj.values() {
        if idxs.len() > 1
            && idxs
                .iter()
                .any(|&i| has_thread_prefix(&docs[i].meta.subject))
        {
            for &i in idxs {
                let (a, b) = (find(&mut uf, idxs[0]), find(&mut uf, i));
                uf[a] = b;
            }
        }
    }
    let mut members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        members.entry(find(&mut uf, i)).or_default().push(i);
    }
    let mut threads = vec![];
    let mut tindex = vec![0usize; n];
    for (t, (_, idxs)) in members.iter().enumerate() {
        let key = idxs
            .iter()
            .find_map(|&i| {
                if docs[i].message_id.is_empty() {
                    None
                } else {
                    Some(docs[i].message_id.clone())
                }
            })
            .unwrap_or_else(|| format!("subject:{}", base_subject(&docs[idxs[0]].meta.subject)));
        let mut participants: Vec<String> =
            idxs.iter().map(|&i| docs[i].meta.address.clone()).collect();
        participants.sort();
        participants.dedup();
        let mut subjects: Vec<String> =
            idxs.iter().map(|&i| docs[i].meta.subject.clone()).collect();
        subjects.dedup();
        threads.push(ThreadInfo {
            key,
            participants,
            subjects,
            messages: idxs.len(),
        });
        for &i in idxs {
            tindex[i] = t;
        }
    }
    (threads, tindex)
}

fn order_key(d: &Source) -> (i64, &str) {
    (d.meta.time.unwrap_or(i64::MIN), d.meta.id.as_str())
}

fn requests_in(body: &str, quoted_ok: bool) -> Vec<Request> {
    let spans: Vec<(usize, usize)> = if quoted_ok {
        let mut v = vec![];
        segment_range(body, 0, body.len(), &mut v, true);
        v
    } else {
        original_sentences(body)
    };
    let mut out = vec![];
    for (s, e) in spans {
        if let Some(mut r) = classify_request(&body[s..e]) {
            r.start = s;
            r.end = e;
            out.push(r);
        }
    }
    out
}

fn evidence(d: &Source, s: usize, e: usize) -> Evidence {
    Evidence {
        source: d.meta.id.clone(),
        start: s,
        end: e,
        text: d.body[s..e].trim().to_string(),
        locator: Locator::bounded(&d.projection, &d.body, s, e),
    }
}

fn thread_matches(threads: &[ThreadInfo], t: usize, filter: &str) -> bool {
    let tokens: Vec<String> = words(filter).into_iter().filter(|w| w.len() >= 3).collect();
    if tokens.is_empty() {
        return true;
    }
    let hay = format!(
        "{} {} {}",
        threads[t].key,
        threads[t].participants.join(" "),
        threads[t].subjects.join(" ")
    )
    .to_lowercase();
    tokens.iter().any(|tok| hay.contains(tok.as_str()))
}

fn intent(question: &str) -> &'static str {
    let q = question.to_lowercase();
    const UNRESOLVED: &[&str] = &[
        "unanswered",
        "unresolved",
        "still waiting",
        "no answer",
        "not answered",
        "open items",
        "outstanding",
        "pending",
        "need a reply",
        "still need",
    ];
    const ANSWERED: &[&str] = &["answered", "resolved", "replied", "replies"];
    if UNRESOLVED.iter().any(|k| q.contains(k)) {
        "unresolved"
    } else if ANSWERED.iter().any(|k| q.contains(k)) {
        "answered"
    } else {
        "all"
    }
}

/// Run the audit over reviewed docs. `filter` selects threads by keyword,
/// `question` adapts the answer to unanswered (still needing a reply:
/// `unresolved` + `uncertain`) / answered / all items.
pub fn run(docs: &[&Source], filter: &str, question: &str) -> Audit {
    let mut docs: Vec<&Source> = docs.iter().copied().filter(|d| d.meta.reviewed).collect();
    docs.sort_by_key(|d| order_key(d));
    let (all_threads, tindex) = group(&docs);
    let mut remap = vec![usize::MAX; all_threads.len()];
    let mut threads = vec![];
    for t in 0..all_threads.len() {
        if thread_matches(&all_threads, t, filter) {
            remap[t] = threads.len();
            threads.push(all_threads[t].clone());
        }
    }
    let tindex: Vec<usize> = tindex.into_iter().map(|t| remap[t]).collect();
    struct Entry {
        doc: usize,
        thread: usize,
        req: Request,
    }
    let mut entries = vec![];
    for (i, d) in docs.iter().enumerate() {
        if tindex[i] == usize::MAX {
            continue;
        }
        for req in requests_in(&d.body, false) {
            entries.push(Entry {
                doc: i,
                thread: tindex[i],
                req,
            });
        }
    }
    let want = intent(question);
    let mut items = vec![];
    for e in &entries {
        if !thread_matches(&threads, e.thread, filter) {
            continue;
        }
        let req_doc = docs[e.doc];
        let req_order = order_key(req_doc);
        let mut answers = vec![];
        let mut topical = false;
        let mut quoted_mention = false;
        for (j, d) in docs.iter().enumerate() {
            if tindex[j] != e.thread || order_key(d) <= req_order {
                continue;
            }
            for (s, en) in original_sentences(&d.body) {
                let sent = &d.body[s..en];
                // A question never answers a request.
                if classify_request(sent).is_some() {
                    continue;
                }
                if explicit_answer(sent, &e.req) {
                    answers.push(evidence(d, s, en));
                } else if overlap(&e.req.content, &content_words(sent)) > 0 {
                    topical = true;
                }
            }
            for (s, en) in quoted_sentences(&d.body) {
                if overlap(&e.req.content, &content_words(&d.body[s..en])) >= 2 {
                    quoted_mention = true;
                }
            }
        }
        // Competing explicit answers are their own status, never a plain
        // "answered" (root cause C2). Only values of the same category
        // (yes/no polarity, when, amount, number) are comparable.
        let values: Vec<Option<String>> = answers
            .iter()
            .map(|a| answer_value(&a.text, &e.req))
            .collect();
        let mut cats: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for v in values.iter().flatten() {
            let cat = v.split_once(':').map(|(c, _)| c).unwrap_or("").to_string();
            cats.entry(cat).or_default().push(v.clone());
        }
        let competing = answers.len() >= 2
            && cats
                .values()
                .any(|vs| vs.len() >= 2 && vs.iter().any(|v| v != &vs[0]));
        let (status, reason) = if competing {
            (
                "uncertain",
                "competing answers among reviewed replies".to_string(),
            )
        } else if !answers.is_empty() {
            ("answered", "explicit reply".to_string())
        } else if topical {
            ("uncertain", "abstain: ambiguous entailment".to_string())
        } else if quoted_mention {
            ("uncertain", "abstain: quoted repetition".to_string())
        } else {
            ("unresolved", "no reply among reviewed messages".to_string())
        };
        // "Still need a reply" = unresolved + uncertain, never answered.
        if want == "answered" && status != "answered" {
            continue;
        }
        if want == "unresolved" && status == "answered" {
            continue;
        }
        items.push(AuditItem {
            kind: "request",
            thread: threads[e.thread].key.clone(),
            status,
            reason,
            request: evidence(req_doc, e.req.start, e.req.end),
            answers,
        });
    }
    items.sort_by(|a, b| {
        (
            a.thread.as_str(),
            a.request.source.as_str(),
            a.request.start,
        )
            .cmp(&(
                b.thread.as_str(),
                b.request.source.as_str(),
                b.request.start,
            ))
    });
    let answered = items.iter().filter(|i| i.status == "answered").count();
    let unresolved = items.iter().filter(|i| i.status == "unresolved").count();
    let uncertain = items.len() - answered - unresolved;
    Audit {
        version: 1,
        filter: filter.to_string(),
        question: question.to_string(),
        threads,
        summary: Summary {
            requests: items.len(),
            answered,
            unresolved,
            uncertain,
        },
        items,
    }
}

// ---------------------------------------------------------------------------
// Baselines
// ---------------------------------------------------------------------------

/// Naive "read only the newest message of each thread" baseline. Requests are
/// detected on the full body, quoted lines included, and only the same newest
/// message can answer them.
fn latest_message_baseline(
    docs: &[&Source],
    threads: &[ThreadInfo],
    tindex: &[usize],
) -> Vec<BaselineRow> {
    let mut rows = vec![];
    for (t, _) in threads.iter().enumerate() {
        let Some(newest) = docs
            .iter()
            .enumerate()
            .filter(|(i, _)| tindex[*i] == t)
            .max_by_key(|(_, d)| order_key(d))
            .map(|(i, _)| i)
        else {
            continue;
        };
        let d = docs[newest];
        let mut spans = vec![];
        segment_range(&d.body, 0, d.body.len(), &mut spans, true);
        for req in requests_in(&d.body, true) {
            let hit = spans.iter().any(|&(s, e)| {
                classify_request(&d.body[s..e]).is_none() && explicit_answer(&d.body[s..e], &req)
            });
            rows.push(BaselineRow {
                request: req.text.clone(),
                thread: threads[t].key.clone(),
                predicted: if hit { "answered" } else { "unresolved" },
                evidence_source: Some(d.meta.id.clone()),
                evidence_quoted: false,
            });
        }
    }
    rows
}

/// Lexical baseline: rank all reviewed messages with BM25 against each request
/// and call it answered when any later message in the same thread shares a term,
/// regardless of quotes or entailment.
fn lexical_baseline(
    docs: &[&Source],
    threads: &[ThreadInfo],
    tindex: &[usize],
) -> Vec<BaselineRow> {
    let mut rows = vec![];
    for (i, d) in docs.iter().enumerate() {
        for req in requests_in(&d.body, false) {
            let ranked = search::rank(docs.iter().copied(), &req.text);
            let hit = ranked.iter().find(|top| {
                let Some(top_idx) = docs.iter().position(|x| x.meta.id == top.meta.id) else {
                    return false;
                };
                tindex[top_idx] == tindex[i] && order_key(docs[top_idx]) > order_key(d)
            });
            let (predicted, source, quoted) = match hit {
                Some(top) => {
                    let top_idx = docs.iter().position(|x| x.meta.id == top.meta.id).unwrap();
                    let quoted_hit = quoted_sentences(&docs[top_idx].body).iter().any(|&(s, e)| {
                        overlap(&req.content, &content_words(&docs[top_idx].body[s..e])) >= 2
                    });
                    ("answered", Some(top.meta.id.clone()), quoted_hit)
                }
                None => ("unresolved", None, false),
            };
            rows.push(BaselineRow {
                request: req.text.clone(),
                thread: threads[tindex[i]].key.clone(),
                predicted,
                evidence_source: source,
                evidence_quoted: predicted == "answered" && quoted,
            });
        }
    }
    rows
}

pub fn baselines(docs: &[&Source]) -> Baselines {
    let mut docs: Vec<&Source> = docs.iter().copied().filter(|d| d.meta.reviewed).collect();
    docs.sort_by_key(|d| order_key(d));
    let (threads, tindex) = group(&docs);
    Baselines {
        latest_message: latest_message_baseline(&docs, &threads, &tindex),
        lexical: lexical_baseline(&docs, &threads, &tindex),
    }
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use crate::Desk;
    use serde_json::Value;

    fn eml(
        from: &str,
        date: &str,
        mid: &str,
        subject: &str,
        body: &str,
        parent: Option<&str>,
    ) -> Vec<u8> {
        let mut s = format!("From: {from}\nDate: {date}\nMessage-ID: {mid}\nSubject: {subject}\n");
        if let Some(p) = parent {
            s.push_str(&format!("In-Reply-To: {p}\n"));
        }
        s.push_str(&format!("\n{body}"));
        s.into_bytes()
    }

    fn desk_with(msgs: &[Vec<u8>]) -> Desk {
        let mut d = Desk::new();
        for m in msgs {
            d.import(m, false, true).unwrap();
        }
        d
    }

    fn items(d: &Desk) -> Vec<Value> {
        serde_json::from_str::<Value>(
            &serde_json::to_string(&d.audit_report("", "all questions")).unwrap(),
        )
        .unwrap()["items"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn ground(d: &Desk, ev: &Value) -> bool {
        let v: Value =
            serde_json::from_str(&d.read(ev["source"].as_str().unwrap()).unwrap()).unwrap();
        v["meta"]["reviewed"] == true
            && v["body"]
                .as_str()
                .unwrap()
                .get(ev["start"].as_u64().unwrap() as usize..ev["end"].as_u64().unwrap() as usize)
                .is_some_and(|s| s.trim() == ev["text"].as_str().unwrap())
    }

    #[test]
    fn generic_two_party_thread_answers_with_evidence() {
        // Deliberately different names/ids/subjects than any fixture corpus:
        // proves nothing is hardcoded to the demo mail.
        let a = eml(
            "ana@pumps.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<pump-1@pumps.example.test>",
            "Pump in the cellar",
            "Hello,\n\nWhen will the pump in the cellar be fixed?\n\nAna",
            None,
        );
        let b = eml(
            "service@pumps.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<pump-2@pumps.example.test>",
            "Re: Pump in the cellar",
            "Hello Ana,\n\nThe pump will be fixed on Friday at 08:00.\n\nService",
            Some("<pump-1@pumps.example.test>"),
        );
        let d = desk_with(&[a, b]);
        let it = items(&d);
        assert_eq!(it.len(), 1);
        assert_eq!(it[0]["status"], "answered");
        assert_eq!(
            it[0]["request"]["text"],
            "When will the pump in the cellar be fixed?"
        );
        assert_eq!(it[0]["answers"].as_array().unwrap().len(), 1);
        assert!(ground(&d, &it[0]["request"]));
        assert!(ground(&d, &it[0]["answers"][0]));
    }

    #[test]
    fn evidence_locators_resolve_and_fail_closed() {
        let a = eml(
            "ana@pumps.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<pump-1@pumps.example.test>",
            "Pump in the cellar",
            "Hello,\n\nWhen will the pump in the cellar be fixed?\n\nAna",
            None,
        );
        let b = eml(
            "service@pumps.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<pump-2@pumps.example.test>",
            "Re: Pump in the cellar",
            "Hello Ana,\n\nThe pump will be fixed on Friday at 08:00.\n\nService",
            Some("<pump-1@pumps.example.test>"),
        );
        let mut d = desk_with(&[a, b]);
        let report = d.audit_report("", "all questions");
        let item = &report.items[0];
        // Every evidence locator resolves against the current reviewed source.
        for ev in std::iter::once(&item.request).chain(&item.answers) {
            let resolved = d.resolve_locator(&ev.locator).unwrap();
            assert_eq!(resolved.span.text.trim(), ev.text);
            assert_eq!(resolved.span.start, ev.start);
            assert_eq!(resolved.span.end, ev.end);
        }
        // Excluding the reply source makes its locator fail closed and flips
        // the item back to open.
        d.review(&item.answers[0].source, false).unwrap();
        assert!(d.resolve_locator(&item.answers[0].locator).is_err());
        let report = d.audit_report("", "all questions");
        assert_eq!(report.items[0].status, "unresolved");
        assert!(report.items[0].answers.is_empty());
        // Removing it fails closed as well.
        d.review(&item.answers[0].source, true).unwrap();
        d.remove(&item.answers[0].source);
        assert!(d.resolve_locator(&item.answers[0].locator).is_err());
        assert_eq!(
            d.audit_report("", "all questions").items[0].status,
            "unresolved"
        );
    }

    #[test]
    fn quoted_repetition_is_neither_request_nor_answer() {
        let a = eml(
            "a@x.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<q1@x.example.test>",
            "Question",
            "Hi,\n\nDo you cover storm damage?\n\nA",
            None,
        );
        let b = eml(
            "b@y.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<q2@y.example.test>",
            "Re: Question",
            "Hi,\n\nOn Mon, 01 Dec 2026 09:00, A wrote:\n> Do you cover storm damage?\n\nWe will get back to you.\n\nB",
            Some("<q1@x.example.test>"),
        );
        let d = desk_with(&[a, b]);
        let it = items(&d);
        assert_eq!(
            it.len(),
            1,
            "the quoted question must not become a second request"
        );
        assert_eq!(it[0]["status"], "uncertain");
        assert!(
            it[0]["reason"].as_str().unwrap().contains("quoted"),
            "{}",
            it[0]["reason"]
        );
        assert!(it[0]["answers"].as_array().unwrap().is_empty());
        assert!(ground(&d, &it[0]["request"]));
    }

    #[test]
    fn ambiguous_topical_reply_abstains() {
        let a = eml(
            "a@x.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<m1@x.example.test>",
            "Refund",
            "Hi,\n\nWhen will the refund of the ticket be paid?\n\nA",
            None,
        );
        let b = eml(
            "b@y.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<m2@y.example.test>",
            "Re: Refund",
            "Hi,\n\nWe are still reviewing the refund file.\n\nB",
            Some("<m1@x.example.test>"),
        );
        let d = desk_with(&[a, b]);
        let it = items(&d);
        assert_eq!(it.len(), 1);
        assert_eq!(it[0]["status"], "uncertain");
        assert!(
            it[0]["reason"].as_str().unwrap().contains("ambiguous"),
            "{}",
            it[0]["reason"]
        );
    }

    #[test]
    fn c9_topical_reply_to_yesno_is_not_answered() {
        // Root cause C9: "… gate is limited …" must not count as an explicit
        // answer to a yes/no question just because it contains a copula.
        let a = eml(
            "dana@marina.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<c9-1@marina.example.test>",
            "Parking validation",
            "Hello,\n\nDo you validate parking tickets for marina guests?\n\nDana",
            None,
        );
        let b = eml(
            "office@marina.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<c9-2@marina.example.test>",
            "Re: Parking validation",
            "Hi Dana,\n\nParking near the yard gate is limited during regatta weekends.\n\nOffice",
            Some("<c9-1@marina.example.test>"),
        );
        let d = desk_with(&[a, b]);
        let it = items(&d);
        assert_eq!(it.len(), 1);
        assert_eq!(it[0]["status"], "uncertain", "{}", it[0]["reason"]);
        assert!(
            it[0]["reason"].as_str().unwrap().contains("ambiguous"),
            "{}",
            it[0]["reason"]
        );
        assert!(it[0]["answers"].as_array().unwrap().is_empty());
    }

    #[test]
    fn c10_clock_time_only_reply_answers_when_question() {
        // Root cause C10: HH:MM must be detected on raw bytes (words() splits
        // on ':'), and plural weekday forms must count.
        let a = eml(
            "dana@harbor.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<c10-1@harbor.example.test>",
            "Office hours",
            "Hello,\n\nWhen does the harbor office open on Saturdays?\n\nDana",
            None,
        );
        let b = eml(
            "office@harbor.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<c10-2@harbor.example.test>",
            "Re: Office hours",
            "Hi Dana,\n\nThe harbor office opens at 07:45 sharp on Saturdays.\n\nOffice",
            Some("<c10-1@harbor.example.test>"),
        );
        let d = desk_with(&[a, b]);
        let it = items(&d);
        assert_eq!(it.len(), 1);
        assert_eq!(it[0]["status"], "answered", "{}", it[0]["reason"]);
        assert_eq!(it[0]["answers"].as_array().unwrap().len(), 1);
        assert!(
            it[0]["answers"][0]["text"]
                .as_str()
                .unwrap()
                .contains("07:45")
        );
        assert!(ground(&d, &it[0]["answers"][0]));
    }

    #[test]
    fn c8_hard_wrapped_question_is_one_request() {
        // Root cause C8: a question split across hard-wrapped lines must
        // still be detected as a single request spanning both lines.
        let a = eml(
            "dana@marina.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<c8-1@marina.example.test>",
            "Berth enquiry",
            "Hello,\n\nCould you confirm the\nberth number for slip 12?\n\nThanks,\nDana",
            None,
        );
        let b = eml(
            "office@marina.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<c8-2@marina.example.test>",
            "Re: Berth enquiry",
            "Hi Dana,\n\nYes, the berth number for slip 12 is confirmed as B-12.\n\nOffice",
            Some("<c8-1@marina.example.test>"),
        );
        let d = desk_with(&[a, b]);
        let it = items(&d);
        assert_eq!(it.len(), 1, "the wrapped question must be detected");
        let text = it[0]["request"]["text"].as_str().unwrap();
        assert!(text.contains("Could you confirm the"), "{text}");
        assert!(text.contains("berth number for slip 12?"), "{text}");
        assert_eq!(it[0]["status"], "answered", "{}", it[0]["reason"]);
        assert!(
            it[0]["answers"][0]["text"]
                .as_str()
                .unwrap()
                .contains("B-12")
        );
        assert!(ground(&d, &it[0]["request"]));
        assert!(ground(&d, &it[0]["answers"][0]));
    }

    #[test]
    fn c2_competing_answers_are_uncertain_not_answered() {
        // Root cause C2: two conflicting explicit answers must surface as
        // their own status with both reply evidences attached.
        let a = eml(
            "dana@notary.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<c2-1@notary.example.test>",
            "Contract signing",
            "Hello,\n\nWhen should we meet on Saturday to sign the contract?\n\nDana",
            None,
        );
        let b = eml(
            "office@notary.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<c2-2@notary.example.test>",
            "Re: Contract signing",
            "Hi Dana,\n\n08:15 on Saturday works for me.\n\nOffice",
            Some("<c2-1@notary.example.test>"),
        );
        let c = eml(
            "office@notary.example.test",
            "Tue, 02 Dec 2026 10:00:00 +0100",
            "<c2-3@notary.example.test>",
            "Re: Contract signing",
            "Hi Dana,\n\n09:30 on Saturday is also possible for the notary.\n\nOffice",
            Some("<c2-1@notary.example.test>"),
        );
        let d = desk_with(&[a, b, c]);
        let it = items(&d);
        assert_eq!(it.len(), 1);
        assert_eq!(it[0]["status"], "uncertain", "{}", it[0]["reason"]);
        assert!(
            it[0]["reason"].as_str().unwrap().contains("competing"),
            "{}",
            it[0]["reason"]
        );
        assert_eq!(it[0]["answers"].as_array().unwrap().len(), 2);
        for ans in it[0]["answers"].as_array().unwrap() {
            assert!(ground(&d, ans));
        }
    }

    #[test]
    fn explicit_yes_and_typed_values_answer() {
        let a = eml(
            "a@x.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<n1@x.example.test>",
            "Two asks",
            "Hi,\n\nCan the visit be moved?\nHow much does the extra room cost?\n\nA",
            None,
        );
        let b = eml(
            "b@y.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<n2@y.example.test>",
            "Re: Two asks",
            "Hi,\n\nYes, the visit can be moved.\nThe extra room costs 90 EUR per night.\n\nB",
            Some("<n1@x.example.test>"),
        );
        let d = desk_with(&[a, b]);
        let it = items(&d);
        assert_eq!(it.len(), 2);
        assert!(it.iter().all(|i| i["status"] == "answered"));
        assert!(
            it.iter()
                .all(|i| !i["answers"].as_array().unwrap().is_empty())
        );
    }

    #[test]
    fn clause_initial_yes_after_preamble_answers() {
        let a = eml(
            "a@x.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<cl-1@x.example.test>",
            "Rent",
            "Hi,\n\nAm I entitled to a rent reduction in the meantime?\n\nA",
            None,
        );
        let b = eml(
            "b@y.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<cl-2@y.example.test>",
            "Re: Rent",
            "Hi,\n\nRegarding the rent reduction: yes, you are entitled to a 10 percent reduction.\n\nB",
            Some("<cl-1@x.example.test>"),
        );
        let d = desk_with(&[a, b]);
        let it = items(&d);
        assert_eq!(it.len(), 1);
        assert_eq!(it[0]["status"], "answered", "{}", it[0]["reason"]);
    }

    #[test]
    fn unreviewed_and_removed_sources_never_answer() {
        let a = eml(
            "a@x.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<u1@x.example.test>",
            "Coverage",
            "Hi,\n\nDoes the policy cover water damage?\n\nA",
            None,
        );
        let b = eml(
            "b@y.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<u2@y.example.test>",
            "Re: Coverage",
            "Yes, water damage is covered.",
            Some("<u1@x.example.test>"),
        );
        let mut d = Desk::new();
        d.import(&a, false, true).unwrap();
        d.import(&b, false, false).unwrap(); // unreviewed
        let it = items(&d);
        assert_eq!(it.len(), 1);
        assert_eq!(it[0]["status"], "unresolved");
        // the unreviewed reply's text never leaks into the audit JSON
        let raw = serde_json::to_string(&d.audit_report("", "all questions")).unwrap();
        assert!(!raw.contains("water damage is covered"));
        // reviewing the reply flips the audit
        let snap = d.snapshot();
        let id = snap["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["subject"] == "Re: Coverage")
            .unwrap()["id"]
            .as_str()
            .unwrap()
            .to_string();
        d.review(&id, true).unwrap();
        let it = items(&d);
        assert_eq!(it[0]["status"], "answered");
        // removing the reply flips it back
        d.remove(&id);
        assert_eq!(items(&d)[0]["status"], "unresolved");
    }

    #[test]
    fn cross_thread_sentence_never_answers() {
        let a = eml(
            "a@club.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<x1@club.example.test>",
            "Clubhouse wifi",
            "Hi,\n\nWhat is the wifi password at the clubhouse?\n\nA",
            None,
        );
        let b = eml(
            "b@other.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<x2@other.example.test>",
            "Unrelated announcement",
            "Hello,\n\nThe wifi password is alpine-42 for guests.\n\nB",
            None,
        );
        let d = desk_with(&[a, b]);
        let it = items(&d);
        assert_eq!(it.len(), 1);
        assert_eq!(it[0]["status"], "unresolved");
        let raw = serde_json::to_string(&d.audit_report("", "all questions")).unwrap();
        assert!(!raw.contains("alpine-42"));
    }

    #[test]
    fn plain_statements_produce_no_requests() {
        let a = eml(
            "a@x.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<s1@x.example.test>",
            "Statement",
            "Hello,\n\nThe meeting took place on Monday.\nWe published the report.\n\nA",
            None,
        );
        let d = desk_with(&[a]);
        assert!(items(&d).is_empty());
    }

    #[test]
    fn arrival_order_and_archive_roundtrip_preserve_the_audit() {
        let a = eml(
            "a@x.example.test",
            "Mon, 01 Dec 2026 09:00:00 +0100",
            "<o1@x.example.test>",
            "Order",
            "Hi,\n\nCan the delivery be moved to Friday?\n\nA",
            None,
        );
        let b = eml(
            "b@y.example.test",
            "Tue, 02 Dec 2026 09:00:00 +0100",
            "<o2@y.example.test>",
            "Re: Order",
            "Yes, the delivery can be moved to Friday at 14:00.\n\nB",
            Some("<o1@x.example.test>"),
        );
        let c = eml(
            "a@x.example.test",
            "Wed, 03 Dec 2026 09:00:00 +0100",
            "<o3@x.example.test>",
            "Re: Order",
            "One more: will the packaging be recyclable?\n\nA",
            Some("<o2@y.example.test>"),
        );
        let forward = desk_with(&[a.clone(), b.clone(), c.clone()]);
        let reversed = desk_with(&[c.clone(), b.clone(), a.clone()]);
        let jf = serde_json::to_value(forward.audit_report("", "all questions")).unwrap();
        assert_eq!(
            jf,
            serde_json::to_value(reversed.audit_report("", "all questions")).unwrap()
        );
        // duplicate import changes nothing
        let mut dup = desk_with(&[a.clone(), b.clone(), c.clone()]);
        assert_eq!(dup.import(&a, false, true), Ok(0));
        assert_eq!(
            jf,
            serde_json::to_value(dup.audit_report("", "all questions")).unwrap()
        );
        // archive roundtrip preserves the audit
        let mut copy = Desk::new();
        copy.restore(&forward.archive()).unwrap();
        assert_eq!(
            jf,
            serde_json::to_value(copy.audit_report("", "all questions")).unwrap()
        );
        // two requests: one answered, one open; intent selects the open set
        assert_eq!(jf["summary"]["requests"], 2);
        assert_eq!(jf["summary"]["answered"], 1);
        assert_eq!(jf["summary"]["unresolved"], 1);
        let open = serde_json::to_value(
            forward.audit_report("", "Which of my requests still need a reply?"),
        )
        .unwrap();
        assert_eq!(open["summary"]["requests"], 1);
        assert_eq!(open["items"][0]["status"], "unresolved");
    }
}
