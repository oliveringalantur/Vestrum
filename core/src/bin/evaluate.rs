//! Reproducible, offline quality gate. Gold is independent of demo prompts and UI.
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Instant;
use vestrum_core::Desk;
type ExpectedRow = (String, Vec<String>, Vec<String>);
type Question = (String, String, String, String, Vec<ExpectedRow>);
#[derive(Deserialize)]
struct Gold {
    questions: Vec<Question>,
    retrieval: Vec<(String, String)>,
}
fn main() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures");
    let mut desk = Desk::new();
    let mut docs: Vec<_> = std::fs::read_dir(root.join("challenge"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    docs.sort();
    docs.reverse();
    for p in docs {
        desk.import(
            &std::fs::read(&p).unwrap(),
            false,
            p.file_stem().unwrap() != "unknown",
        )
        .unwrap();
    }
    let gold: Gold = serde_json::from_str(include_str!("../../../fixtures/gold.json")).unwrap();
    let mut matches = 0;
    let mut total_spans = 0;
    let mut grounded = 0;
    let mut failures = vec![];
    for (scope, q, tier, status, expected) in &gold.questions {
        let a = desk.answer(scope, q, tier);
        let rows: Vec<ExpectedRow> = a
            .rows
            .iter()
            .map(|r| {
                for s in r.active.iter().chain(&r.prior) {
                    total_spans += 1;
                    let v: Value = serde_json::from_str(&desk.read(&s.source).unwrap()).unwrap();
                    if v["meta"]["reviewed"] == true
                        && v["body"]
                            .as_str()
                            .unwrap()
                            .get(s.start..s.end)
                            .is_some_and(|t| t.contains(&s.value))
                    {
                        grounded += 1
                    }
                }
                (
                    r.field.clone(),
                    r.active.iter().map(|s| s.value.clone()).collect(),
                    r.prior.iter().map(|s| s.value.clone()).collect(),
                )
            })
            .collect();
        if a.status == status && rows == *expected {
            matches += 1
        } else {
            failures.push(q.clone())
        }
    }
    let mut first = 0;
    for (q, expected) in &gold.retrieval {
        let hits: Vec<Value> = serde_json::from_str(&desk.search(q)).unwrap();
        if hits
            .first()
            .and_then(|v| v["subject"].as_str())
            .unwrap_or("")
            == expected
        {
            first += 1
        } else {
            failures.push(q.clone())
        }
    }
    // Challenge with a deliberately naïve 'most recent mail wins' baseline.
    let newest = desk.snapshot()["sources"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["address"] == "strand@example.test")
        .max_by_key(|s| s["time"].as_i64())
        .unwrap()
        .clone();
    let newest_body: Value =
        serde_json::from_str(&desk.read(newest["id"].as_str().unwrap()).unwrap()).unwrap();
    let latest_only_supported = ["11:35 CET", "Two cases"]
        .into_iter()
        .filter(|v| newest_body["body"].as_str().unwrap().contains(v))
        .count();
    let mut scale = Desk::new();
    let t = Instant::now();
    for i in 0..200 {
        let raw = format!(
            "From: mail@example.test\nSubject: Receipt {i}\n\nReference: R-{i}\nAmount: EUR {i}\n"
        );
        scale.import(raw.as_bytes(), false, true).unwrap();
    }
    let ingest_ms = t.elapsed().as_secs_f64() * 1000.;
    let mut latency = vec![];
    for i in 0..50 {
        let t = Instant::now();
        std::hint::black_box(scale.search(&format!("receipt {i}")));
        latency.push(t.elapsed().as_micros());
    }
    latency.sort();
    println!("{}",serde_json::to_string_pretty(&json!({"quality":{"exact_answers":matches,"questions":gold.questions.len(),"grounded_spans":grounded,"spans":total_spans,"retrieval_top1_or_empty":first,"retrieval_cases":gold.retrieval.len()},"ablation":{"newest_message_preserves_known_ferry_values":latest_only_supported,"expected_values":2},"descriptive_only":{"messages":200,"ingest_ms":ingest_ms,"query_p50_us":latency[25],"query_p95_us":latency[47]},"failures":failures})).unwrap());
    if !failures.is_empty() || grounded != total_spans {
        std::process::exit(1)
    }
}
