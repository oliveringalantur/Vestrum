//! Delivery-lane harness for the correspondence audit
//! (`experiments/correspondence-delivery/`).
//!
//! Two test binaries in one file:
//! - `corpus_gold_locators_and_measurements` runs the ported prototype corpus
//!   (15 synthetic messages) against `corpus/gold.json`, verifies that every
//!   evidence span grounds in the reviewed original body AND that every
//!   evidence locator resolves via `Desk::resolve_locator`, runs the adaptive
//!   questions, and scores the latest-message / lexical baselines.
//! - `trap_cases_and_measurements` runs the authored trap set in `cases/`
//!   (topical-reply trap, explicit reply, quoted repetition, unreviewed reply,
//!   hard-wrapped question, clock-time-only answer, competing answers,
//!   cross-thread answer) and reports coverage / false-resolution /
//!   abstention metrics.
//!
//! Both print a JSON measurement report (visible with `-- --nocapture`):
//!
//!   cargo test -p vestrum-core --test audit_delivery -- --nocapture
//!
//! or via `experiments/correspondence-delivery/run.sh`, which also captures
//! the report into `measurements.json`.
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use vestrum_core::Desk;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../experiments/correspondence-delivery")
}

fn ci(hay: &str, needle: &str) -> bool {
    hay.to_lowercase().contains(&needle.to_lowercase())
}

#[derive(Deserialize)]
struct Gold {
    unreviewed_files: Vec<String>,
    requests: Vec<GoldRequest>,
    adaptive: Vec<GoldAdaptive>,
}
#[derive(Deserialize)]
struct GoldRequest {
    thread: String,
    #[serde(rename = "in")]
    in_text: String,
    status: String,
    reason: Option<String>,
    answer: Option<String>,
}
#[derive(Deserialize)]
struct GoldAdaptive {
    filter: String,
    question: String,
    expect: Vec<String>,
}

#[derive(Deserialize)]
struct Cases {
    cases: Vec<Case>,
}
#[derive(Deserialize)]
struct Case {
    id: String,
    files: Vec<CaseFile>,
    expect: Expect,
}
#[derive(Deserialize)]
struct CaseFile {
    file: String,
    reviewed: bool,
}
#[derive(Deserialize)]
struct Expect {
    items: usize,
    status: String,
    reason: Option<String>,
    answers: Option<usize>,
    answer: Option<String>,
    request_contains: Option<Vec<String>>,
    absent: Option<Vec<String>>,
}

/// Locate the single audit item matching a gold request (text substring plus
/// thread label appearing in the thread key, subjects or participants).
fn find_item<'a>(audit: &'a Value, g: &GoldRequest) -> Option<&'a Value> {
    let items = audit["items"].as_array()?;
    let threads = audit["threads"].as_array()?;
    let mut hits = items.iter().filter(|i| {
        let Some(text) = i["request"]["text"].as_str() else {
            return false;
        };
        if !ci(text, &g.in_text) {
            return false;
        }
        let Some(thread_key) = i["thread"].as_str() else {
            return false;
        };
        let Some(t) = threads
            .iter()
            .find(|t| t["key"].as_str() == Some(thread_key))
        else {
            return false;
        };
        let join = |key: &str| {
            t[key]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(|p| p.as_str())
                        .collect::<Vec<_>>()
                        .join(" ")
                })
                .unwrap_or_default()
        };
        let hay = format!(
            "{} {} {}",
            t["key"].as_str().unwrap_or(""),
            join("participants"),
            join("subjects")
        );
        ci(&hay, &g.thread)
    });
    match (hits.next(), hits.next()) {
        (Some(item), None) => Some(item),
        _ => None,
    }
}

/// Every evidence span must ground in the reviewed original body and carry a
/// locator that resolves via Desk::resolve_locator against the current
/// reviewed source.
fn check_evidence(desk: &Desk, ev: &Value, failures: &mut Vec<String>) -> bool {
    let src = ev["source"].as_str().unwrap_or("");
    let (Some(start), Some(end)) = (
        ev["start"].as_u64().map(|n| n as usize),
        ev["end"].as_u64().map(|n| n as usize),
    ) else {
        failures.push(format!("evidence without span: {ev}"));
        return false;
    };
    let Ok(raw) = desk.read(src) else {
        failures.push(format!("evidence source unreadable: {src}"));
        return false;
    };
    let v: Value = serde_json::from_str(&raw).unwrap();
    let grounded = v["meta"]["reviewed"] == true
        && v["body"]
            .as_str()
            .and_then(|b| b.get(start..end))
            .is_some_and(|s| s.trim() == ev["text"].as_str().unwrap_or(""));
    if !grounded {
        failures.push(format!("ungrounded span {:?}", ev["text"]));
        return false;
    }
    let loc: vestrum_core::Locator = serde_json::from_value(ev["locator"].clone()).unwrap();
    match desk.resolve_locator(&loc) {
        Ok(r) => {
            if r.span.text.trim() != ev["text"].as_str().unwrap_or("") {
                failures.push(format!("locator text mismatch {:?}", ev["text"]));
                return false;
            }
        }
        Err(e) => {
            failures.push(format!("locator does not resolve {:?}: {e}", ev["text"]));
            return false;
        }
    }
    true
}

#[test]
fn corpus_gold_locators_and_measurements() {
    let dir = root().join("corpus");
    let gold: Gold =
        serde_json::from_str(&std::fs::read_to_string(dir.join("gold.json")).unwrap()).unwrap();
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir.join("fixtures"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    let mut desk = Desk::new();
    for p in &files {
        let name = p.file_name().unwrap().to_string_lossy().to_string();
        let reviewed = !gold.unreviewed_files.iter().any(|f| f == &name);
        desk.import(&std::fs::read(p).unwrap(), false, reviewed)
            .unwrap();
    }
    let audit: Value = serde_json::from_str(
        &serde_json::to_string(&desk.audit_report("", "all questions")).unwrap(),
    )
    .unwrap();

    let mut failures: Vec<String> = vec![];
    let mut matched = 0;
    let mut status_ok = 0;
    let mut reason_ok = 0;
    let mut answer_ok = 0;
    let mut false_answered = 0;
    let mut missed = 0;
    for g in &gold.requests {
        let Some(item) = find_item(&audit, g) else {
            failures.push(format!("no unique item for {:?}", g.in_text));
            continue;
        };
        matched += 1;
        if item["status"].as_str() == Some(&g.status) {
            status_ok += 1;
        } else {
            failures.push(format!(
                "status {:?} != {} for {:?}",
                item["status"].as_str(),
                g.status,
                g.in_text
            ));
        }
        if item["status"] == "answered" && g.status != "answered" {
            false_answered += 1;
        }
        if item["status"] != "answered" && g.status == "answered" {
            missed += 1;
        }
        if let Some(reason) = &g.reason {
            if ci(item["reason"].as_str().unwrap_or(""), reason) {
                reason_ok += 1;
            } else {
                failures.push(format!(
                    "reason {:?} lacks {reason:?} for {:?}",
                    item["reason"], g.in_text
                ));
            }
        }
        if let Some(answer) = &g.answer {
            let hit = item["answers"]
                .as_array()
                .unwrap_or(&vec![])
                .iter()
                .any(|a| ci(a["text"].as_str().unwrap_or(""), answer));
            if hit {
                answer_ok += 1;
            } else {
                failures.push(format!(
                    "no answer containing {answer:?} for {:?}",
                    g.in_text
                ));
            }
        }
    }

    // grounding + locator resolution for every evidence span
    let mut spans = 0;
    let mut grounded_n = 0;
    for item in audit["items"].as_array().unwrap() {
        for ev in std::iter::once(&item["request"]).chain(item["answers"].as_array().unwrap()) {
            spans += 1;
            if check_evidence(&desk, ev, &mut failures) {
                grounded_n += 1;
            }
        }
    }

    // the unreviewed reply never leaks into the audit JSON
    let raw = serde_json::to_string(&desk.audit_report("", "all questions")).unwrap();
    if raw.contains("typically covers parquet damage") {
        failures.push("unreviewed reply leaked into audit JSON".into());
    }

    // adaptive questions
    let mut adaptive_passed = 0;
    for case in &gold.adaptive {
        let a: Value = serde_json::from_str(
            &serde_json::to_string(&desk.audit_report(&case.filter, &case.question)).unwrap(),
        )
        .unwrap();
        let items = a["items"].as_array().unwrap();
        let mut ok = items.len() == case.expect.len();
        for e in &case.expect {
            let hits = items
                .iter()
                .filter(|i| ci(i["request"]["text"].as_str().unwrap_or(""), e))
                .count();
            if hits != 1 {
                ok = false;
            }
        }
        if ok {
            adaptive_passed += 1;
        } else {
            failures.push(format!("adaptive {:?} / {:?}", case.filter, case.question));
        }
    }

    // baselines vs the same gold
    let bval: Value =
        serde_json::from_str(&serde_json::to_string(&desk.audit_baselines()).unwrap()).unwrap();
    let mut methods = json!({});
    {
        let items = audit["items"].as_array().unwrap();
        let answered = items.iter().filter(|i| i["status"] == "answered").count();
        let unresolved = items.iter().filter(|i| i["status"] == "unresolved").count();
        let uncertain = items.len() - answered - unresolved;
        let mut agree = 0;
        for g in &gold.requests {
            let Some(item) = find_item(&audit, g) else {
                continue;
            };
            if item["status"].as_str() == Some(&g.status) {
                agree += 1;
            }
        }
        methods["audit"] = json!({
            "requests": items.len(),
            "answered": answered,
            "unresolved": unresolved,
            "uncertain": uncertain,
            "gold_agreement": agree,
            "gold_total": gold.requests.len(),
            "false_answered": false_answered,
            "missed_answered": missed,
        });
    }
    for (name, key) in [("latest_message", "latest_message"), ("lexical", "lexical")] {
        let rows = bval[key].as_array().unwrap();
        let answered = rows.iter().filter(|r| r["predicted"] == "answered").count();
        let mut agree = 0;
        let mut detected = 0;
        let mut false_answered = 0;
        let mut missed = 0;
        let mut via_quote = 0;
        for row in rows {
            let Some(g) = gold
                .requests
                .iter()
                .find(|g| ci(row["request"].as_str().unwrap_or(""), &g.in_text))
            else {
                continue;
            };
            detected += 1;
            let pred = row["predicted"].as_str().unwrap_or("");
            if pred == g.status {
                agree += 1;
            }
            if pred == "answered" && g.status != "answered" {
                false_answered += 1;
            }
            if pred != "answered" && g.status == "answered" {
                missed += 1;
            }
            if pred == "answered" && row["evidence_quoted"] == true {
                via_quote += 1;
            }
        }
        methods[name] = json!({
            "requests": rows.len(),
            "answered": answered,
            "gold_matched_requests": detected,
            "gold_agreement": agree,
            "gold_total": gold.requests.len(),
            "false_answered": false_answered,
            "missed_answered": missed,
            "answered_via_quoted_repetition": via_quote,
        });
    }

    let report = json!({
        "corpus": {
            "messages": files.len(),
            "reviewed": files.len() - gold.unreviewed_files.len(),
            "threads": audit["threads"].as_array().unwrap().len(),
            "requests": audit["summary"]["requests"],
        },
        "gold_check": {
            "matched": matched,
            "total": gold.requests.len(),
            "status_ok": status_ok,
            "reason_ok": reason_ok,
            "answer_evidence_ok": answer_ok,
        },
        "grounding": {"spans": spans, "grounded_and_resolvable": grounded_n},
        "adaptive": {"passed": adaptive_passed, "total": gold.adaptive.len()},
        "methods": methods,
        "failures": failures,
    });
    println!("CORPUS_REPORT {}", serde_json::to_string(&report).unwrap());
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(grounded_n, spans);
    assert_eq!(matched, gold.requests.len());
    assert_eq!(status_ok, gold.requests.len());
}

#[test]
fn trap_cases_and_measurements() {
    let dir = root().join("cases");
    let cases: Cases =
        serde_json::from_str(&std::fs::read_to_string(dir.join("cases.json")).unwrap()).unwrap();
    let mut failures: Vec<String> = vec![];
    let mut rows = vec![];
    let mut authored = 0;
    let mut detected = 0;
    let mut false_resolutions = 0;
    let mut abstentions = 0;
    for case in &cases.cases {
        let mut desk = Desk::new();
        for f in &case.files {
            let raw = std::fs::read(dir.join(&case.id).join(&f.file)).unwrap();
            desk.import(&raw, false, f.reviewed).unwrap();
        }
        let report: Value = serde_json::from_str(
            &serde_json::to_string(&desk.audit_report("", "all questions")).unwrap(),
        )
        .unwrap();
        let raw = serde_json::to_string(&report).unwrap();
        let items = report["items"].as_array().unwrap();
        let e = &case.expect;
        authored += e.items;
        detected += items.len();
        if items.len() != e.items {
            failures.push(format!(
                "{}: {} items, expected {}",
                case.id,
                items.len(),
                e.items
            ));
        }
        let mut row = json!({"id": case.id, "detected": items.len(), "expected": e.items});
        if items.len() == 1 {
            let item = &items[0];
            let status = item["status"].as_str().unwrap_or("");
            let reason = item["reason"].as_str().unwrap_or("");
            let answers = item["answers"].as_array().unwrap().len();
            row["status"] = json!(status);
            row["reason"] = json!(reason);
            row["answers"] = json!(answers);
            if status != e.status {
                failures.push(format!("{}: status {status} != {}", case.id, e.status));
            }
            if status == "answered" && e.status != "answered" {
                false_resolutions += 1;
            }
            if status == "uncertain" {
                abstentions += 1;
            }
            if let Some(r) = &e.reason
                && !ci(reason, r)
            {
                failures.push(format!("{}: reason {reason:?} lacks {r:?}", case.id));
            }
            if let Some(n) = e.answers
                && answers != n
            {
                failures.push(format!("{}: {answers} answers, expected {n}", case.id));
            }
            if let Some(a) = &e.answer {
                let hit = item["answers"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|x| ci(x["text"].as_str().unwrap_or(""), a));
                if !hit {
                    failures.push(format!("{}: no answer containing {a:?}", case.id));
                }
            }
            if let Some(parts) = &e.request_contains {
                let text = item["request"]["text"].as_str().unwrap_or("");
                for p in parts {
                    if !text.contains(p.as_str()) {
                        failures.push(format!("{}: request text lacks {p:?}: {text:?}", case.id));
                    }
                }
            }
            // grounding + locator resolution for every evidence span
            for ev in std::iter::once(&item["request"]).chain(item["answers"].as_array().unwrap()) {
                check_evidence(&desk, ev, &mut failures);
            }
        }
        if let Some(absent) = &e.absent {
            for a in absent {
                if raw.contains(a.as_str()) {
                    failures.push(format!("{}: leaked {a:?}", case.id));
                }
            }
        }
        rows.push(row);
    }
    let report = json!({
        "cases": rows,
        "coverage": {"detected": detected, "authored": authored},
        "false_resolutions": false_resolutions,
        "abstentions_uncertain": abstentions,
        "failures": failures,
    });
    println!("CASES_REPORT {}", serde_json::to_string(&report).unwrap());
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(
        detected, authored,
        "every authored request must be detected"
    );
    assert_eq!(false_resolutions, 0, "no false resolutions on the trap set");
}
