use crate::Source;
use std::collections::{BTreeMap, BTreeSet};

fn terms(s: &str) -> impl Iterator<Item = String> + '_ {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
}

// Small-vault BM25 baseline. Only reviewed sources participate in statistics or results.
pub fn rank<'a>(docs: impl Iterator<Item = &'a Source>, query: &str) -> Vec<&'a Source> {
    let words: BTreeSet<_> = terms(query).take(32).collect();
    let mut corpus = vec![];
    let mut df = BTreeMap::new();
    let mut total = 0;
    for doc in docs.filter(|d| d.meta.reviewed) {
        let mut counts = BTreeMap::new();
        let mut len = 0;
        for term in terms(&doc.meta.subject)
            .chain(terms(&doc.body))
            .chain(terms(&doc.meta.sender))
        {
            len += 1;
            if words.contains(&term) {
                *counts.entry(term).or_insert(0_u32) += 1;
            }
        }
        for word in counts.keys() {
            *df.entry(word.clone()).or_insert(0_u32) += 1;
        }
        total += len;
        corpus.push((doc, len, counts));
    }
    let n = corpus.len() as f64;
    let avg = total as f64 / n.max(1.0);
    let mut ranked: Vec<_> = corpus
        .into_iter()
        .filter(|(_, _, counts)| !counts.is_empty())
        .map(|(doc, len, counts)| {
            let score = counts
                .iter()
                .map(|(w, c)| {
                    let freq = df[w] as f64;
                    let tf = *c as f64;
                    ((n - freq + 0.5) / (freq + 0.5) + 1.0).ln() * tf * 2.2
                        / (tf + 1.2 * (0.25 + 0.75 * len as f64 / avg))
                })
                .sum::<f64>();
            (score, doc)
        })
        .collect();
    ranked.sort_by(|(a, x), (b, y)| b.total_cmp(a).then_with(|| x.meta.id.cmp(&y.meta.id)));
    ranked.into_iter().map(|(_, d)| d).collect()
}
