//! Candidate admission and final context selection have different jobs.
//! Store offsets and a 32-bit match mask until selection; copy only selected quotes.
//!
//! Reference-scoped admission: a booking reference is often stated in one
//! paragraph and its values in others, so demanding the reference token inside
//! every candidate window hides exactly the windows that carry the values. When
//! the query names exactly one identifier that equals the *parsed unique*
//! `Reference` of reviewed documents (the same field the reader files claims
//! under, already cleared when a message is ambiguous and never taken from
//! quoted/forwarded text), that reference anchors the candidate scope: every
//! reviewed document of the same file (sender address + reference) may offer
//! windows that match the remaining hard tokens, and windows are ranked by the
//! informative query terms inside the matched original.
//!
//! Guards (all fail closed to the previous strict behaviour):
//! - only the parsed `Source::reference` can anchor a scope — never a body
//!   scan — so ambiguous documents (reference cleared by the parser) and
//!   quoted/forwarded references (the parser stops at quote markers and skips
//!   `>` lines) cannot anchor anything;
//! - a query carrying more than one distinct reference-matching hard term
//!   (mixed references) stays strict;
//! - a reference shared by more than one file scope (different sender
//!   addresses) stays strict;
//! - only the single anchor token is relaxed to document level; every other
//!   numeric/identifier query token stays a window-level hard anchor (no
//!   arbitrary numeric relaxation), and documents outside the matched scope
//!   still need every hard token inside the window, so wrong-account /
//!   wrong-id documents cannot enter through scope;
//! - the `eligible` (sensitive-text) filter is applied to every window,
//!   scope-relaxed or not, and only reviewed documents are ever considered;
//! - all documents of the matched file stay candidates (superseding and
//!   conflicting counterparts included), and up to `PROVENANCE_RESERVE` windows
//!   that themselves contain the exact reference token are reserved in the
//!   final selection (at most one per document, each still bounded by
//!   WINDOW_CAP) so the evidence keeps its scope-bearing provenance.
use super::*;

/// Maximum number of scope-bearing provenance windows force-reserved in the
/// final selection when a parsed reference anchors the query scope.
const PROVENANCE_RESERVE: usize = 2;

struct Hit<'a> {
    doc: &'a Source,
    start: usize,
    end: usize,
    /// Bits actually scored: for a scope-anchored document the reference token
    /// is satisfied at document level, so only informative terms are scored.
    scored: u32,
    phrase: bool,
    /// Window of a scope-anchored document that itself contains the exact
    /// reference token: scope-bearing provenance.
    provenance: bool,
    score: f64,
}

fn query_scaffolding(word: &str) -> bool {
    matches!(
        word,
        "a" | "an"
            | "the"
            | "i"
            | "my"
            | "me"
            | "we"
            | "our"
            | "which"
            | "what"
            | "where"
            | "when"
            | "who"
            | "how"
            | "is"
            | "are"
            | "was"
            | "do"
            | "does"
            | "did"
            | "to"
            | "for"
            | "of"
            | "at"
            | "in"
            | "on"
            | "and"
            | "it"
            | "need"
            | "please"
    )
}

/// The parsed unique `Reference` of a document as a single compound token,
/// when it is identifier-like (digit-bearing). Empty (no reference), ambiguous
/// (cleared by the parser) and multi-token references never anchor a scope.
fn reference_token(doc: &Source) -> Option<String> {
    let toks = tokenize(&doc.reference, QUERY_CAP, MAX_TERMS)?;
    match toks.as_slice() {
        [t] if t.bytes().any(|b| b.is_ascii_digit()) => Some(t.clone()),
        _ => None,
    }
}

/// Resolve the query's scope anchor: exactly one hard query term that equals
/// the parsed unique reference of reviewed documents, with all matching
/// documents in a single file scope. Returns the anchor's bit and that scope.
fn resolve_anchor(
    docs: &[&Source],
    ref_tokens: &[Option<String>],
    terms: &[&str],
    hard: u32,
) -> Option<(u32, String)> {
    let mut anchor_bit = 0u32;
    for (i, t) in terms.iter().enumerate() {
        let bit = 1u32 << i;
        if hard & bit == 0 {
            continue;
        }
        if ref_tokens.iter().any(|r| r.as_deref() == Some(*t)) {
            if anchor_bit != 0 {
                // Mixed-reference query: stay strict rather than merge scopes.
                return None;
            }
            anchor_bit = bit;
        }
    }
    if anchor_bit == 0 {
        return None;
    }
    let term = terms[anchor_bit.trailing_zeros() as usize];
    let scopes: BTreeSet<String> = docs
        .iter()
        .zip(ref_tokens)
        .filter(|(_, r)| r.as_deref() == Some(term))
        .map(|(d, _)| d.scope())
        .collect();
    if scopes.len() != 1 {
        // The reference is shared across senders/files: ambiguous, stay strict.
        return None;
    }
    Some((anchor_bit, scopes.into_iter().next().unwrap()))
}

pub(crate) fn rank_for_ask<'a>(
    docs: impl Iterator<Item = &'a Source>,
    query: &str,
    limit: usize,
    eligible: impl Fn(&str) -> bool,
) -> Vec<Passage> {
    let Some(sequence) = tokenize(query, QUERY_CAP, MAX_TERMS) else {
        return vec![];
    };
    let sequence: Vec<_> = sequence
        .into_iter()
        .filter(|w| !query_scaffolding(w))
        .collect();
    if sequence.is_empty() || limit == 0 {
        return vec![];
    }
    let terms: Vec<_> = sequence
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut hard = 0u32;
    for (i, t) in terms.iter().enumerate() {
        if t.bytes().any(|b| b.is_ascii_digit()) {
            hard |= 1 << i;
        }
    }

    let reviewed: Vec<&Source> = docs.filter(|d| d.meta.reviewed).collect();
    let ref_tokens: Vec<Option<String>> = reviewed.iter().map(|d| reference_token(d)).collect();
    // A pure reference query (no informative term) keeps the strict behaviour:
    // every window containing the reference is already admitted there.
    let anchor = if terms.len() > 1 {
        resolve_anchor(&reviewed, &ref_tokens, &terms, hard)
    } else {
        None
    };
    let anchor_bit = anchor.as_ref().map_or(0, |(b, _)| *b);
    // Informative query sequence used for phrase ranking inside the matched
    // original: everything except the scope-bearing reference token.
    let informative: Vec<String> = match &anchor {
        Some((bit, _)) => {
            let t = terms[bit.trailing_zeros() as usize];
            sequence
                .iter()
                .filter(|w| w.as_str() != t)
                .cloned()
                .collect()
        }
        None => sequence.clone(),
    };

    let mut hits = Vec::new();
    let mut df = vec![0usize; terms.len()];
    let mut windows = 0usize;
    for doc in &reviewed {
        let scoped = anchor
            .as_ref()
            .is_some_and(|(_, scope)| doc.scope() == *scope);
        // Scope-anchored documents satisfy the reference token at document
        // level; every other hard token must still match inside the window.
        let doc_hard = if scoped { hard & !anchor_bit } else { hard };
        each_window(&doc.body, &mut |start, end| {
            let text = &doc.body[start..end];
            if !eligible(text) {
                return;
            }
            windows += 1;
            let tokens = window_terms(&doc.body, start, end);
            let set = tokens.iter().map(String::as_str).collect();
            let mut matches = 0u32;
            for (i, word) in terms.iter().enumerate() {
                if token_matches(word, &tokens, &set) {
                    matches |= 1 << i;
                    df[i] += 1;
                }
            }
            if matches != 0 && matches & doc_hard == doc_hard {
                let (scored, phrase) = if scoped {
                    (
                        matches & !anchor_bit,
                        informative.len() > 1 && consecutive_run(&informative, &tokens),
                    )
                } else {
                    (
                        matches,
                        sequence.len() > 1 && consecutive_run(&sequence, &tokens),
                    )
                };
                hits.push(Hit {
                    doc,
                    start,
                    end,
                    scored,
                    phrase,
                    provenance: scoped && matches & anchor_bit != 0,
                    score: 0.0,
                });
            }
        });
    }

    // Binary inverse-frequency scoring prevents repeated words in boilerplate
    // from drowning out a single specific term. Preserve a boost for exact phrases.
    let weights: Vec<f64> = df
        .iter()
        .map(|n| (1.0 + (windows as f64 - *n as f64 + 0.5) / (*n as f64 + 0.5)).ln())
        .collect();
    for h in &mut hits {
        h.score = weights
            .iter()
            .enumerate()
            .filter(|(i, _)| h.scored & (1 << i) != 0)
            .map(|(_, w)| w)
            .sum::<f64>()
            * if h.phrase { 1.5 } else { 1.0 };
    }
    hits.sort_unstable_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then((a.end - a.start).cmp(&(b.end - b.start)))
            .then(a.doc.meta.id.cmp(&b.doc.meta.id))
            .then(a.start.cmp(&b.start))
    });
    // Reserve room for scope-bearing provenance: windows of the matched
    // original that themselves carry the exact reference token, bounded in
    // count (PROVENANCE_RESERVE, at most one per document) and in size
    // (WINDOW_CAP per window by construction).
    let prov_cap = match &anchor {
        Some(_) => PROVENANCE_RESERVE.min(limit).min(limit.saturating_sub(1)),
        None => 0,
    };
    let mut selected: Vec<&Hit> = Vec::new();
    if prov_cap > 0 {
        let mut prov_docs = BTreeSet::new();
        for h in &hits {
            if selected.len() >= prov_cap {
                break;
            }
            if h.provenance && prov_docs.insert(h.doc.meta.id.as_str()) {
                selected.push(h);
            }
        }
    }
    // Reserve room for competing sources. A single repetitive source must
    // not occupy the entire prompt when a different original also matched.
    let reserved: BTreeSet<(&str, usize)> = selected
        .iter()
        .map(|h| (h.doc.meta.id.as_str(), h.start))
        .collect();
    let mut seen: BTreeSet<&str> = selected.iter().map(|h| h.doc.meta.id.as_str()).collect();
    let room = limit - selected.len();
    let mut chosen: Vec<&Hit> = Vec::new();
    let mut overflow: Vec<&Hit> = Vec::new();
    for h in &hits {
        if reserved.contains(&(h.doc.meta.id.as_str(), h.start)) {
            continue;
        }
        // A provenance-only window (reference token but no informative query
        // term) never takes a per-document content slot: it is covered only by
        // the bounded provenance reserve above.
        if h.provenance && h.scored == 0 {
            continue;
        }
        if seen.insert(h.doc.meta.id.as_str()) {
            chosen.push(h);
            if chosen.len() == room {
                break;
            }
        } else if overflow.len() < limit {
            overflow.push(h)
        }
    }
    chosen.extend(overflow.into_iter().take(room - chosen.len()));
    selected.extend(chosen);
    selected
        .into_iter()
        .map(|h| Passage {
            source: h.doc.meta.id.clone(),
            start: h.start,
            end: h.end,
            text: h.doc.body[h.start..h.end].to_owned(),
            locator: Locator {
                source: h.doc.meta.id.clone(),
                projection: h.doc.projection.clone(),
                start: h.start,
                end: h.end,
            },
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn src(addr: &str, mid: &str, body: &str) -> Source {
        let raw = format!(
            "From: Desk <{addr}>\nMessage-ID: <{mid}@{addr}>\nSubject: Note\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
        )
        .into_bytes();
        Source::parse(raw, true).unwrap()
    }

    #[test]
    fn provenance_reserve_is_bounded_and_values_ride_the_parsed_reference() {
        let confirm = src(
            "desk@example.test",
            "c1",
            "Your booking reference is BH-4242.\n\nDeparture: 08:00 on 3 March 2027\n",
        );
        let revision = src(
            "desk@example.test",
            "c2",
            "Reference: BH-4242\n\nYour revised departure is 18:20 on 3 March 2027.\n",
        );
        let docs = [&confirm, &revision];
        let q = "What is the current departure for BH-4242?";
        for limit in [1usize, 2, 3, 4, 6] {
            let out = rank_for_ask(docs.iter().copied(), q, limit, |_| true);
            assert!(out.len() <= limit);
            // Provenance windows (the reference lines themselves) are prov-only
            // here, so they can appear only through the bounded reserve.
            let prov_cap = PROVENANCE_RESERVE.min(limit).min(limit.saturating_sub(1));
            let prov = out.iter().filter(|p| p.text.contains("BH-4242")).count();
            assert!(prov <= prov_cap, "limit {limit}: {prov} > {prov_cap}");
            if limit >= 4 {
                // Values in paragraphs separate from the reference are found.
                assert!(out.iter().any(|p| p.text.contains("18:20")));
                assert!(out.iter().any(|p| p.text.contains("08:00")));
            }
        }
        // Without a parsed reference there is no scope to relax into: strict
        // in-window anchoring only, so the separated value window stays out.
        let plain = src(
            "desk@example.test",
            "c3",
            "Departure: 23:30 on 3 March 2027\n",
        );
        let out = rank_for_ask([&plain].into_iter(), "current departure BH-4242", 6, |_| {
            true
        });
        assert!(out.iter().all(|p| !p.text.contains("23:30")));
    }
}
