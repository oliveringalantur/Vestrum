//! Multi-affair benchmark harness. Evaluates the current desk AS-IS.
//!
//! Reads ONLY the label-free public artifact (`public.json` + `mail/*.eml`)
//! from the corpus directory — never the sealed key. For every item it
//! records structured-answer, passage-retrieval and document-search
//! predictions, asserts that every returned span is an exact UTF-8 slice of
//! the reviewed original body that contains the claimed value, and dumps a
//! deterministic predictions JSON for the separate scorer.
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Instant;
use vestrum_core::Desk;

#[derive(Deserialize)]
struct Public {
    messages: Vec<MsgSpec>,
    items: Vec<Item>,
}
#[derive(Deserialize)]
struct MsgSpec {
    file: String,
    reviewed: bool,
}
#[derive(Deserialize)]
struct Item {
    id: String,
    kind: String,
    query: String,
    #[serde(default)]
    scopes: Vec<String>,
}

fn body_of(desk: &Desk, source: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(&desk.read(source)?).map_err(|e| e.to_string())?;
    v["body"]
        .as_str()
        .map(str::to_string)
        .ok_or("no body".into())
}

/// Every span the system returns must slice the decoded original exactly and
/// contain the claimed value (answer rows) or equal the slice (passages).
fn ground(desk: &Desk, source: &str, start: usize, end: usize, value: &str) -> Result<(), String> {
    let body = body_of(desk, source)?;
    match body.get(start..end) {
        Some(slice) if slice.contains(value) => Ok(()),
        _ => Err(format!(
            "ungrounded span {source} {start}..{end} value {value:?}"
        )),
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 3 {
        eprintln!("usage: evaluate_affairs <corpus_dir> <out.json> [base_commit]");
        std::process::exit(2);
    }
    let corpus = Path::new(&args[1]);
    let base_commit = args.get(3).cloned().unwrap_or_default();
    let public: Public = serde_json::from_str(
        &std::fs::read_to_string(corpus.join("public.json")).expect("public.json"),
    )
    .expect("valid public.json");

    let mut desk = Desk::new();
    let mut messages = vec![];
    let t = Instant::now();
    for m in &public.messages {
        let raw = std::fs::read(corpus.join("mail").join(&m.file)).expect("mail file");
        let id = format!("{:x}", Sha256::digest(&raw));
        desk.import(&raw, false, m.reviewed).expect("import");
        messages.push(json!({"file": m.file, "id": id, "reviewed": m.reviewed}));
    }
    let import_ms = t.elapsed().as_secs_f64() * 1000.0;

    let all_scopes: Vec<String> = desk.snapshot()["files"]
        .as_array()
        .map(|files| {
            files
                .iter()
                .map(|f| f["key"].as_str().unwrap().to_string())
                .collect()
        })
        .unwrap_or_default();

    let mut corpus_dump = vec![];
    for m in &messages {
        let v: Value =
            serde_json::from_str(&desk.read(m["id"].as_str().unwrap()).unwrap()).unwrap();
        corpus_dump.push(json!({
            "file": m["file"], "id": m["id"], "reviewed": m["reviewed"],
            "subject": v["meta"]["subject"], "address": v["meta"]["address"],
            "time": v["meta"]["time"], "body": v["body"],
        }));
    }

    let mut predictions = vec![];
    let mut grounding_errors: Vec<String> = vec![];
    let mut answer_us = vec![];
    let mut retrieval_us = vec![];
    for item in &public.items {
        match item.kind.as_str() {
            "answer" => {
                let t = Instant::now();
                let scopes = if item.scopes.iter().any(|s| s == "*") {
                    all_scopes.clone()
                } else {
                    item.scopes.clone()
                };
                let mut answers = vec![];
                for scope in &scopes {
                    let a = desk.answer(scope, &item.query, "Local");
                    for r in &a.rows {
                        for s in r.active.iter().chain(&r.prior) {
                            if let Err(e) = ground(&desk, &s.source, s.start, s.end, &s.value) {
                                grounding_errors.push(e);
                            }
                        }
                    }
                    answers.push(json!({"scope": scope, "status": a.status, "rows": a.rows}));
                }
                answer_us.push(t.elapsed().as_micros() as u64);
                predictions.push(json!({"id": item.id, "kind": "answer", "query": item.query, "answers": answers}));
            }
            "retrieval" => {
                let t = Instant::now();
                let passages: Vec<Value> =
                    serde_json::from_str(&desk.passages(&item.query)).unwrap();
                for p in &passages {
                    let (source, start, end, text) = (
                        p["source"].as_str().unwrap(),
                        p["start"].as_u64().unwrap() as usize,
                        p["end"].as_u64().unwrap() as usize,
                        p["text"].as_str().unwrap(),
                    );
                    if let Err(e) = ground(&desk, source, start, end, text) {
                        grounding_errors.push(e);
                    }
                }
                let search: Vec<Value> = serde_json::from_str(&desk.search(&item.query)).unwrap();
                let search_top: Vec<Value> = search
                    .iter()
                    .take(8)
                    .map(|s| json!({"id": s["id"], "subject": s["subject"]}))
                    .collect();
                retrieval_us.push(t.elapsed().as_micros() as u64);
                predictions.push(
                    json!({"id": item.id, "kind": "retrieval", "query": item.query,
                    "passages": passages, "search_top": search_top}),
                );
            }
            other => panic!("unknown item kind {other}"),
        }
    }

    let mut out = json!({
        "harness": "evaluate_affairs",
        "harness_version": 1,
        "base_commit": base_commit,
        "corpus": corpus_dump,
        "messages": messages,
        "predictions": predictions,
        "runtime": {
            "note": "descriptive only, not part of the deterministic comparison",
            "import_ms": import_ms,
            "answer_us": answer_us,
            "retrieval_us": retrieval_us,
        },
    });
    if !grounding_errors.is_empty() {
        out["grounding_errors"] = json!(grounding_errors);
    }
    std::fs::write(&args[2], serde_json::to_string_pretty(&out).unwrap() + "\n")
        .expect("write out");
    if !grounding_errors.is_empty() {
        eprintln!("{} grounding errors", grounding_errors.len());
        std::process::exit(1);
    }
}
