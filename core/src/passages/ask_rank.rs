//! Candidate admission and final context selection have different jobs.
//! Store offsets and a 32-bit match mask until selection; copy only selected quotes.
use super::*;

struct Hit<'a> {
    doc: &'a Source,
    start: usize,
    end: usize,
    matches: u32,
    phrase: bool,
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

    let mut hits = Vec::new();
    let mut df = vec![0usize; terms.len()];
    let mut windows = 0usize;
    for doc in docs.filter(|d| d.meta.reviewed) {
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
            if matches != 0 && matches & hard == hard {
                hits.push(Hit {
                    doc,
                    start,
                    end,
                    matches,
                    phrase: sequence.len() > 1 && consecutive_run(&sequence, &tokens),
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
            .filter(|(i, _)| h.matches & (1 << i) != 0)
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
    // Reserve room for competing sources. A single repetitive source must
    // not occupy the entire prompt when a different original also matched.
    let mut seen = BTreeSet::new();
    let mut chosen = Vec::new();
    let mut overflow = Vec::new();
    for h in hits {
        if seen.insert(h.doc.meta.id.as_str()) {
            chosen.push(h);
            if chosen.len() == limit {
                break;
            }
        } else if overflow.len() < limit {
            overflow.push(h)
        }
    }
    chosen.extend(overflow.into_iter().take(limit - chosen.len()));
    chosen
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
