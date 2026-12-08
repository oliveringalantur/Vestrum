//! Benchmark-only measurement driver for the reference-scoped Ask candidate
//! preparation (see docs/results/reference-scope.md). Runs the *production*
//! `Desk::splash_prepare` (which calls `passages::rank_for_ask`) over the
//! synthetic worker-study corpus and case sets extracted verbatim from git
//! commit 8a04b54 into `fixtures/reference-study/`, and prints the retrieval
//! metrics (recall@6, all-needed@6, wrong-scope/unreviewed leakage at the
//! 6-excerpt cap) as JSON on stdout. No network I/O, no model calls, not part
//! of any product gate.
//!
//! Usage: reference_study [fixtures_dir]
//!   fixtures_dir defaults to `<repo>/fixtures/reference-study`.
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::env;
use std::path::{Path, PathBuf};
use vestrum_core::Desk;

#[derive(Deserialize)]
struct CorpusFile {
    docs: Vec<CorpusDoc>,
}

#[derive(Deserialize)]
struct CorpusDoc {
    id: String,
    #[serde(rename = "from")]
    from: String,
    date: String,
    subject: String,
    mid: String,
    #[serde(rename = "inReplyTo")]
    in_reply_to: Option<String>,
    reviewed: bool,
    body: String,
}

#[derive(Deserialize)]
struct CasesFile {
    cases: Vec<Case>,
}

#[derive(Deserialize)]
struct Case {
    id: String,
    #[serde(default)]
    split: String,
    question: String,
    #[serde(default)]
    required: Vec<Required>,
    #[serde(rename = "wrongScope", default)]
    wrong_scope: Vec<String>,
    #[serde(default)]
    unreviewed: Vec<String>,
}

#[derive(Deserialize)]
struct Required {
    doc: String,
    needle: String,
}

/// Byte-exact port of `experiments/hybrid-retrieval/src/corpus.mjs` `emlOf`.
fn eml_of(doc: &CorpusDoc) -> String {
    assert!(doc.body.is_ascii() && !doc.body.contains('\r'));
    let mut h = format!(
        "From: {}\r\nTo: Robin <robin@example.test>\r\nDate: {}\r\nMessage-ID: <{}>\r\n",
        doc.from, doc.date, doc.mid
    );
    if let Some(irt) = &doc.in_reply_to {
        h.push_str(&format!("In-Reply-To: <{irt}>\r\n"));
    }
    h.push_str("Subject: ");
    h.push_str(&doc.subject);
    h.push_str("\r\nContent-Type: text/plain; charset=\"utf-8\"\r\nMIME-Version: 1.0\r\n\r\n");
    h.push_str(&doc.body.replace('\n', "\r\n"));
    h.push_str("\r\n");
    h
}

fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

struct Loaded {
    desk: Desk,
    /// alias -> (source id, decoded body)
    alias: Vec<(String, String, String)>,
    cases: Vec<Case>,
}

fn load(dir: &Path) -> Loaded {
    let mut desk = Desk::new();
    let mut alias = Vec::new();
    let mut cases = Vec::new();
    for split in ["dev", "heldout"] {
        let corpus: CorpusFile = serde_json::from_str(
            &std::fs::read_to_string(dir.join(format!("corpus-{split}.json"))).unwrap(),
        )
        .unwrap();
        let mut split_cases: CasesFile = serde_json::from_str(
            &std::fs::read_to_string(dir.join(format!("cases-{split}.json"))).unwrap(),
        )
        .unwrap();
        for c in &mut split_cases.cases {
            c.split = split.to_string();
        }
        for doc in &corpus.docs {
            let eml = eml_of(doc);
            let id = sha256_hex(eml.as_bytes());
            desk.import(eml.as_bytes(), false, doc.reviewed).unwrap();
            assert!(desk.read(&id).is_ok(), "import did not register {}", doc.id);
            let body = {
                let v: Value = serde_json::from_str(&desk.read(&id).unwrap()).unwrap();
                v["body"].as_str().unwrap().to_string()
            };
            alias.push((doc.id.clone(), id, body));
        }
        cases.extend(split_cases.cases);
    }
    Loaded { desk, alias, cases }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let dir = if args.len() > 1 {
        PathBuf::from(&args[1])
    } else {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../fixtures/reference-study")
    };
    let loaded = load(&dir);
    let desk = &loaded.desk;
    let id_to_alias: std::collections::BTreeMap<&str, &str> = loaded
        .alias
        .iter()
        .map(|(a, id, _)| (id.as_str(), a.as_str()))
        .collect();

    let mut per_case = Vec::new();
    for case in &loaded.cases {
        let mut excerpts: Vec<(String, String)> = Vec::new(); // (alias, text)
        let mut error: Option<String> = None;
        match desk.splash_prepare(&case.question, "default") {
            Ok(prepared) => {
                let p: Value = serde_json::from_str(&prepared).unwrap();
                for e in p["excerpts"].as_array().unwrap() {
                    let src = e["source"].as_str().unwrap();
                    let alias = id_to_alias
                        .get(src)
                        .unwrap_or_else(|| panic!("unknown source id {src}"))
                        .to_string();
                    let text = e["text"].as_str().unwrap().to_string();
                    // Evidence discipline: every excerpt is an exact slice of a
                    // reviewed corpus body and its locator resolves.
                    let (_, id, body) = loaded.alias.iter().find(|(a, _, _)| *a == alias).unwrap();
                    let start = e["start"].as_u64().unwrap() as usize;
                    let end = e["end"].as_u64().unwrap() as usize;
                    assert_eq!(&body[start..end], text, "excerpt not a body slice");
                    let loc = serde_json::to_string(&e["locator"]).unwrap();
                    assert!(desk.resolve(&loc).is_ok(), "locator does not resolve");
                    assert!(desk.snapshot()["sources"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|m| m["id"].as_str() == Some(id.as_str()) && m["reviewed"] == true));
                    excerpts.push((alias, text));
                }
            }
            Err(e) => error = Some(e),
        }
        let top6: Vec<(String, String)> = excerpts.into_iter().take(6).collect();
        let hits = case
            .required
            .iter()
            .filter(|r| {
                top6.iter()
                    .any(|(d, t)| *d == r.doc && t.contains(&r.needle))
            })
            .count();
        let wrong_scope_hits: Vec<&str> = top6
            .iter()
            .map(|(d, _)| d.as_str())
            .filter(|d| case.wrong_scope.iter().any(|w| w == d))
            .collect();
        let unreviewed_hits: Vec<&str> = top6
            .iter()
            .map(|(d, _)| d.as_str())
            .filter(|d| case.unreviewed.iter().any(|u| u == d))
            .collect();
        let missing: Vec<Value> = case
            .required
            .iter()
            .filter(|r| {
                !top6
                    .iter()
                    .any(|(d, t)| *d == r.doc && t.contains(&r.needle))
            })
            .map(|r| json!({"doc": r.doc, "needle": r.needle}))
            .collect();
        per_case.push(json!({
            "id": case.id,
            "split": case.split,
            "question": case.question,
            "ok": error.is_none(),
            "error": error,
            "n_excerpts": top6.len(),
            "excerpts": top6.iter().map(|(d, t)| json!({"doc": d, "text": t})).collect::<Vec<_>>(),
            "required": case.required.len(),
            "hits": hits,
            "missing": missing,
            "wrong_scope_hits": wrong_scope_hits,
            "unreviewed_hits": unreviewed_hits,
        }));
    }

    fn aggregate(cases: &[Value]) -> Value {
        let with_req: Vec<&Value> = cases
            .iter()
            .filter(|c| c["required"].as_u64().unwrap() > 0)
            .collect();
        let n = with_req.len();
        let recall6 = if n == 0 {
            Value::Null
        } else {
            json!(
                with_req
                    .iter()
                    .map(|c| c["hits"].as_u64().unwrap() as f64
                        / c["required"].as_u64().unwrap() as f64)
                    .sum::<f64>()
                    / n as f64
            )
        };
        let all_needed = with_req
            .iter()
            .filter(|c| c["hits"].as_u64().unwrap() == c["required"].as_u64().unwrap())
            .count();
        json!({
            "cases": cases.len(),
            "cases_with_required": n,
            "all_needed_at_6": all_needed,
            "all_needed_at_6_frac": if n == 0 { Value::Null } else { json!(all_needed as f64 / n as f64) },
            "recall_at_6": recall6,
            "wrong_scope_cases_at_6": cases.iter().filter(|c| !c["wrong_scope_hits"].as_array().unwrap().is_empty()).count(),
            "unreviewed_cases_at_6": cases.iter().filter(|c| !c["unreviewed_hits"].as_array().unwrap().is_empty()).count(),
            "prepare_errors": cases.iter().filter(|c| c["ok"] == false).map(|c| &c["id"]).collect::<Vec<_>>(),
        })
    }

    let overall = aggregate(&per_case);
    let mut by_split = serde_json::Map::new();
    for split in ["dev", "heldout"] {
        let subset: Vec<Value> = per_case
            .iter()
            .filter(|c| c["split"] == split)
            .cloned()
            .collect();
        by_split.insert(split.to_string(), aggregate(&subset));
    }
    let out = json!({
        "version": 1,
        "suite": "reference-scope-study (fixtures extracted verbatim from git 8a04b54)",
        "path": "Desk::splash_prepare -> passages::rank_for_ask (production candidate preparation), MAX_EXCERPTS=6",
        "git_head": git_head(),
        "overall": overall,
        "by_split": Value::Object(by_split),
        "per_case": per_case,
    });
    println!("{}", serde_json::to_string_pretty(&out).unwrap());
}

fn git_head() -> String {
    std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|| "unknown".into())
}
