//! Reviewer-authored challenge. Semantic probes measure gaps without rewarding weak matches.
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use vestrum_core::Desk;

#[derive(Deserialize)]
struct Corpus {
    mail: Vec<(String, String, bool)>,
    queries: Vec<(String, String, String, String)>,
}
fn main() {
    let corpus: Corpus =
        serde_json::from_str(include_str!("../../../evaluation/passage-challenge.json")).unwrap();
    let mut desk = Desk::new();
    let mut subjects = BTreeMap::new();
    for (i, (subject, body, reviewed)) in corpus.mail.iter().enumerate() {
        let raw = format!(
            "From: sender{i}@example.test\r\nSubject: {subject}\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n{body}\r\n"
        );
        desk.import(raw.as_bytes(), false, *reviewed).unwrap();
    }
    for s in desk.snapshot()["sources"].as_array().unwrap() {
        subjects.insert(s["id"].as_str().unwrap().to_string(), s["subject"].clone());
    }
    let mut failures = 0;
    let mut rows = vec![];
    for (q, subject, expected, kind) in corpus.queries {
        let hits: Vec<Value> = serde_json::from_str(&desk.passages(&q)).unwrap();
        let legacy: Vec<Value> = serde_json::from_str(&desk.search(&q)).unwrap();
        assert!(hits.len() <= 8);
        for h in &hits {
            let original: Value =
                serde_json::from_str(&desk.read(h["source"].as_str().unwrap()).unwrap()).unwrap();
            assert_eq!(original["meta"]["reviewed"], true);
            let start = h["start"].as_u64().unwrap() as usize;
            let end = h["end"].as_u64().unwrap() as usize;
            assert_eq!(
                original["body"].as_str().unwrap().get(start..end),
                h["text"].as_str()
            );
        }
        let rank = hits
            .iter()
            .position(|h| {
                subjects[h["source"].as_str().unwrap()] == subject
                    && h["text"].as_str().unwrap().contains(&expected)
            })
            .map(|r| r + 1);
        let ok = match kind.as_str() {
            "negative" => hits.is_empty(),
            "tie" => rank.is_some(),
            "positive" => rank == Some(1),
            _ => true,
        };
        if !ok {
            failures += 1
        }
        rows.push(json!({"query":q,"class":kind,"relevant_passage_rank":rank,"passages":hits.len(),"source_only_top1":legacy.first().map(|s|&s["subject"]),"passed_gate":ok}));
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({"failures":failures,"queries":rows})).unwrap()
    );
    if failures > 0 {
        std::process::exit(1)
    }
}
