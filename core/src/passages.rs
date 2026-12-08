//! Bounded lexical passage retrieval over reviewed correspondence.
//!
//! Deliberately limited, auditable semantics — and their limits:
//! - Both queries and windows are lowercased into *compound tokens*: maximal
//!   runs of alphanumeric characters extended over single internal joiner
//!   characters (`- . , : / + @ # _`), so `HX-7028`, `49.95` and `37,50` are
//!   each one token. This is what stops an exact numeric/identifier sequence
//!   from matching disconnected terms (`HX` next to `PR-7028`) or a
//!   punctuation-changed amount (`EUR 49` plus a separate `95`).
//! - A query token containing an ASCII digit is "hard": a candidate window
//!   must contain that exact compound token, otherwise the window is
//!   rejected (fail closed on numeric/identifier mismatches). Soft tokens
//!   additionally match a compound with its joiners stripped or one of its
//!   inner alphanumeric parts, so plain-word queries stay tolerant.
//! - Allocation is bounded before tokenization: the query byte length is
//!   checked first and term production stops at the cap, so a query longer
//!   than QUERY_CAP bytes or with more than MAX_TERMS tokens yields no
//!   passages at all — an over-limit query is never truncated into a
//!   different (prefix) question. Window text is at most WINDOW_CAP bytes by
//!   construction, so per-candidate work is bounded as well.
//! - Windows are paragraphs of the decoded body. A paragraph longer than
//!   WINDOW_CAP bytes splits into line windows; a line longer than
//!   WINDOW_CAP bytes splits into chunks cut after the last whitespace inside
//!   the cap whenever possible. If a chunk still cuts inside a single word
//!   (one identifier longer than the cap), the window's edge tokens are
//!   dropped at match time, so no exact identifier can be formed from a
//!   suffix or prefix of a longer identifier.
//! - Phrase ranking uses the true consecutive token sequence of query and
//!   window (order and multiplicity preserved): the query token sequence must
//!   appear as a consecutive run, either over compound tokens or over their
//!   alphanumeric parts. It is a subsequence test, never a substring test.
//! - A window is eligible when it covers at least `floor` distinct query
//!   tokens (1 for a single-token query, otherwise 2). Only windows with the
//!   maximal coverage are returned: complete coverage is prioritized and weak
//!   partial matches are suppressed.
//! - Ranking is deterministic: coverage descending, exact normalized phrase
//!   present descending, window length ascending, then source id and start
//!   offset ascending. At most MAX_RESULTS passages are returned.
//! - Only reviewed sources produce candidates; unreviewed sources are
//!   excluded from both results and scoring.
//! - Returned text is always an exact slice of the decoded body at the
//!   returned UTF-8 byte interval; nothing is fabricated. Each result also
//!   carries a versioned `locator` (projection identity + span) that
//!   `Desk::resolve` validates against the current reviewed source before
//!   returning the original for the reader.
//!
//! Known limits: a single word longer than WINDOW_CAP bytes is unmatchable
//! (every chunk of it loses its edge tokens), and soft matching is exact on
//! alphanumeric content, so no stemming ("key" does not match "keys").
use crate::Source;
use crate::locator::{Locator, ProjectionId};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::BTreeSet;

pub const MAX_RESULTS: usize = 8;
pub(crate) const MAX_TERMS: usize = 32;
/// Upper bound for any window — and therefore for any passage span a
/// locator may carry. Also the bound the resolver enforces on spans.
pub const WINDOW_CAP: usize = 1024;
pub(crate) const QUERY_CAP: usize = 4096;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Passage {
    pub source: String,
    pub start: usize,
    pub end: usize,
    pub text: String,
    /// Versioned locator for this span: resolves only against the current
    /// reviewed source whose projection identity matches exactly.
    pub locator: Locator,
}

/// Punctuation that may sit inside a token when it joins two alphanumeric
/// runs ("HX-7028", "49.95", "37,50", "09:40"). A joiner at a word edge
/// (followed by whitespace or nothing) is an ordinary separator.
fn is_joiner(c: char) -> bool {
    matches!(c, '-' | '.' | ',' | ':' | '/' | '+' | '@' | '#' | '_')
}

/// Word characters for window-boundary reasoning: a cut between two word
/// characters splits one compound token in half.
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || is_joiner(c)
}

/// Lowercased compound tokens in order, multiplicity preserved.
/// Returns None when the input exceeds the byte or term bound; the byte
/// bound is checked before any allocation, so callers fail closed instead
/// of tokenizing a truncated prefix of an over-limit input.
pub(crate) fn tokenize(s: &str, byte_cap: usize, term_cap: usize) -> Option<Vec<String>> {
    if s.len() > byte_cap {
        return None;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        i += 1;
        while i < chars.len()
            && (chars[i].is_alphanumeric()
                || (is_joiner(chars[i]) && i + 1 < chars.len() && chars[i + 1].is_alphanumeric()))
        {
            i += 1;
        }
        out.push(chars[start..i].iter().collect::<String>().to_lowercase());
        if out.len() > term_cap {
            return None;
        }
    }
    Some(out)
}

/// Alphanumeric-only form of a token ("e-mail" -> "email").
pub(crate) fn stripped(tok: &str) -> String {
    tok.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Inner alphanumeric parts of a token ("e-mail" -> ["e", "mail"]).
pub(crate) fn parts(tok: &str) -> impl Iterator<Item = &str> {
    tok.split(|c: char| !c.is_alphanumeric())
        .filter(|p| !p.is_empty())
}

/// Does one query token match a window? Hard tokens (containing a digit)
/// only match as the exact compound token; soft tokens also match a
/// joiner-stripped compound or an inner part.
fn token_matches(tok: &str, wseq: &[String], wset: &BTreeSet<&str>) -> bool {
    if wset.contains(tok) {
        return true;
    }
    if tok.bytes().any(|b| b.is_ascii_digit()) {
        return false;
    }
    let bare = stripped(tok);
    wseq.iter()
        .any(|w| stripped(w) == bare || parts(w).any(|p| p == tok))
}

/// True when `needle` occurs as a consecutive run of `hay` (order and
/// multiplicity matter; a substring of a joined string is not enough).
fn consecutive_run(needle: &[String], hay: &[String]) -> bool {
    !needle.is_empty()
        && needle.len() <= hay.len()
        && hay.windows(needle.len()).any(|w| w == needle)
}

/// Report one window, trimmed of surrounding whitespace, as exact byte bounds.
fn emit(body: &str, start: usize, end: usize, f: &mut impl FnMut(usize, usize)) {
    let text = &body[start..end];
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let lead = text.len() - text.trim_start().len();
    let s = start + lead;
    f(s, s + trimmed.len());
}

/// Split one over-cap line into chunks of at most WINDOW_CAP bytes. Cuts go
/// after the last whitespace inside the cap when there is one, so ordinary
/// words are never split; a word longer than the cap is cut at a char
/// boundary and its edge tokens are dropped later at match time.
fn split_line(body: &str, start: usize, line_end: usize, f: &mut impl FnMut(usize, usize)) {
    let mut s = start;
    while line_end - s > WINDOW_CAP {
        let mut limit = s + WINDOW_CAP;
        while !body.is_char_boundary(limit) {
            limit -= 1;
        }
        let cut = match body[s..limit].rfind(|c: char| c.is_whitespace()) {
            Some(p) => s + p + body[s + p..].chars().next().map_or(1, char::len_utf8),
            None => limit,
        };
        emit(body, s, cut, f);
        s = cut;
    }
    if line_end > s {
        emit(body, s, line_end, f);
    }
}

fn split_para(body: &str, start: usize, end: usize, f: &mut impl FnMut(usize, usize)) {
    let para = &body[start..end];
    if para.len() <= WINDOW_CAP {
        emit(body, start, end, f);
        return;
    }
    let mut off = start;
    for chunk in para.split_inclusive('\n') {
        let line_end = off + chunk.len();
        if !chunk.trim().is_empty() {
            if chunk.len() <= WINDOW_CAP {
                emit(body, off, line_end, f);
            } else {
                split_line(body, off, line_end, f);
            }
        }
        off = line_end;
    }
}

/// Walk the bounded paragraph/line windows of a body in byte order.
pub(crate) fn each_window(body: &str, f: &mut impl FnMut(usize, usize)) {
    let mut offset = 0;
    let mut para_start = 0;
    let mut in_para = false;
    for chunk in body.split_inclusive('\n') {
        if chunk.trim().is_empty() {
            if in_para {
                split_para(body, para_start, offset, f);
                in_para = false;
            }
        } else if !in_para {
            para_start = offset;
            in_para = true;
        }
        offset += chunk.len();
    }
    if in_para {
        split_para(body, para_start, body.len(), f);
    }
}

pub(crate) fn window_terms(body: &str, start: usize, end: usize) -> Vec<String> {
    let mut tokens = tokenize(&body[start..end], WINDOW_CAP, WINDOW_CAP).unwrap_or_default();
    if body[..start].chars().next_back().is_some_and(is_word_char) && !tokens.is_empty() {
        tokens.remove(0);
    }
    if body[end..].chars().next().is_some_and(is_word_char) {
        tokens.pop();
    }
    tokens
}

mod ask_rank;
pub(crate) use ask_rank::rank_for_ask;

/// Borrowed view of one document for window ranking: its content identity
/// (the locator `source`), the projection identity of the decoded body, and
/// the body itself that spans index.
#[derive(Clone, Copy)]
pub(crate) struct PassageDoc<'a> {
    pub id: &'a str,
    pub projection: &'a ProjectionId,
    pub body: &'a str,
}

struct Cand<'a> {
    coverage: usize,
    phrase: bool,
    len: usize,
    doc: PassageDoc<'a>,
    start: usize,
    end: usize,
}

/// Better candidates sort first: complete coverage, exact phrase, focused
/// (shorter) windows, then stable source id and offset order.
fn rank_order(a: &Cand, b: &Cand) -> Ordering {
    b.coverage
        .cmp(&a.coverage)
        .then(b.phrase.cmp(&a.phrase))
        .then(a.len.cmp(&b.len))
        .then_with(|| a.doc.id.cmp(b.doc.id))
        .then(a.start.cmp(&b.start))
}

/// Window ranking over borrowed documents, capped at `max_results`. The
/// caller decides eligibility: the RAM desk passes reviewed sources only,
/// the native store passes FTS-selected reviewed occurrences.
pub(crate) fn retrieve_docs<'a>(
    docs: impl Iterator<Item = PassageDoc<'a>>,
    query: &str,
    max_results: usize,
) -> Vec<Passage> {
    // Over-limit queries fail closed: no passages, never a truncated question.
    let Some(qseq) = tokenize(query, QUERY_CAP, MAX_TERMS) else {
        return Vec::new();
    };
    if qseq.is_empty() {
        return Vec::new();
    }
    let qset: BTreeSet<&str> = qseq.iter().map(String::as_str).collect();
    let floor = if qset.len() == 1 { 1 } else { 2 };
    let hard: Vec<&str> = qseq
        .iter()
        .filter(|t| t.bytes().any(|b| b.is_ascii_digit()))
        .map(String::as_str)
        .collect();
    let docs: Vec<PassageDoc> = docs.collect();

    let mut best = 0;
    let mut kept: Vec<Cand> = Vec::new();
    for doc in &docs {
        let body = doc.body;
        each_window(body, &mut |start, end| {
            let toks = window_terms(body, start, end);
            let wset: BTreeSet<&str> = toks.iter().map(String::as_str).collect();
            // Fail closed: every hard (numeric/identifier) query token must
            // appear as the exact same compound token.
            if hard.iter().any(|h| !wset.contains(h)) {
                return;
            }
            let coverage = qset
                .iter()
                .filter(|t| token_matches(t, &toks, &wset))
                .count();
            if coverage < floor {
                return;
            }
            if coverage > best {
                best = coverage;
                kept.clear();
            }
            if coverage < best {
                return;
            }
            let wparts: Vec<String> = toks
                .iter()
                .flat_map(|t| parts(t).map(str::to_string))
                .collect();
            let cand = Cand {
                coverage,
                phrase: consecutive_run(&qseq, &toks) || consecutive_run(&qseq, &wparts),
                len: end - start,
                doc: *doc,
                start,
                end,
            };
            match kept
                .iter()
                .position(|c| rank_order(&cand, c) == Ordering::Less)
            {
                Some(pos) => kept.insert(pos, cand),
                None => kept.push(cand),
            }
            kept.truncate(max_results);
        });
    }
    kept.sort_by(|a, b| rank_order(a, b));
    kept.into_iter()
        .map(|c| {
            let locator = Locator {
                source: c.doc.id.to_string(),
                projection: c.doc.projection.clone(),
                start: c.start,
                end: c.end,
            };
            Passage {
                source: c.doc.id.to_string(),
                start: c.start,
                end: c.end,
                text: c.doc.body[c.start..c.end].to_string(),
                locator,
            }
        })
        .collect()
}

pub fn retrieve<'a>(docs: impl Iterator<Item = &'a Source>, query: &str) -> Vec<Passage> {
    retrieve_docs(
        docs.filter(|d| d.meta.reviewed).map(|d| PassageDoc {
            id: &d.meta.id,
            projection: &d.projection,
            body: &d.body,
        }),
        query,
        MAX_RESULTS,
    )
}
