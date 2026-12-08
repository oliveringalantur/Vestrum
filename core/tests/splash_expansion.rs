//! Contract tests for the single allowed query-only vocabulary expansion:
//! typed plan, strict reply validation, original-identifier enforcement,
//! original-question answer prompt, rewrite-never-evidence, and the full
//! fail-closed matrix. All replies are canned strings — no network involved.
use serde_json::{Value, json};
use vestrum_core::Desk;
use vestrum_core::splash::MODEL_ID;

const BIKE_Q: &str = "When should I bring back the borrowed bike?";
const BIKE_NOTE: &str = "Notice: Loaner bicycles must be returned before dusk.";
const LADDER_Q: &str = "When do I need to hand over the hired ladder?";
const LADDER_NOTE: &str = "Notice: Rented ladders must be handed in before closing time.";

fn eml(from: &str, subject: &str, mid: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: Robin <robin@example.test>\r\nDate: Fri, 04 Dec 2026 10:00:00 +0100\r\nMessage-ID: <{mid}>\r\nSubject: {subject}\r\nContent-Type: text/plain; charset=\"utf-8\"\r\nMIME-Version: 1.0\r\n\r\n{body}"
    )
    .into_bytes()
}

fn note(mid: &str, body: &str) -> Vec<u8> {
    eml("Desk <desk@example.test>", "Notice", mid, body)
}

/// Reviewed distractor notices plus two zero-overlap affairs under test.
fn seeded() -> Desk {
    let mut d = Desk::new();
    for (mid, body) in [
        ("px314", "Notice: Parcel PX-314 pickup counter is Amber."),
        ("px341", "Notice: Parcel PX-341 pickup counter is Violet."),
        (
            "lk72a",
            "Notice: LK-72. Replacement badges cost sixteen euros.",
        ),
        (
            "lk72b",
            "Notice: LK-72. Overnight parking costs eight euros.",
        ),
        ("bike", BIKE_NOTE),
        ("ladder", LADDER_NOTE),
    ] {
        d.import(&note(mid, body), false, true).unwrap();
    }
    d
}

fn raw_reply(model: &str, finish: &str, content: Option<&str>) -> String {
    json!({
        "id": "chatcmpl-test",
        "object": "chat.completion",
        "created": 0,
        "model": model,
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": content },
            "finish_reason": finish,
        }],
        "usage": { "prompt_tokens": 1, "completion_tokens": 1, "total_tokens": 2 },
    })
    .to_string()
}

fn terms_reply(terms: &[&str]) -> String {
    raw_reply(
        MODEL_ID,
        "stop",
        Some(&json!({ "terms": terms }).to_string()),
    )
}

fn plan(d: &Desk, q: &str) -> Value {
    serde_json::from_str(&d.splash_expand_prepare(q).unwrap()).unwrap()
}

fn expand(d: &Desk, q: &str, raw: &str) -> Result<String, String> {
    let p = d.splash_expand_prepare(q)?;
    d.splash_expand_commit(&p, raw)
}

/// First source id whose decoded body contains `needle`.
fn source_with(d: &Desk, needle: &str) -> String {
    let v: Value = serde_json::from_str(&d.overview()).unwrap();
    for s in v["sources"].as_array().unwrap() {
        let id = s["id"].as_str().unwrap().to_string();
        let read: Value = serde_json::from_str(&d.read(&id).unwrap()).unwrap();
        if read["body"].as_str().unwrap().contains(needle) {
            return id;
        }
    }
    panic!("no source contains {needle}");
}

#[test]
fn expand_prepare_is_only_allowed_when_original_retrieval_is_empty() {
    let d = seeded();
    // Lexical questions keep the existing path: prepare succeeds, no expansion.
    assert!(
        d.splash_prepare("Which pickup counter for PX-314?", "default")
            .is_ok()
    );
    let err = d
        .splash_expand_prepare("Which pickup counter for PX-314?")
        .unwrap_err();
    assert!(err.contains("not empty"), "{err}");
    // Zero-overlap questions: prepare still fails exactly as before, and the
    // typed expansion plan is offered instead.
    let err = d.splash_prepare(BIKE_Q, "default").unwrap_err();
    assert!(err.contains("No eligible reviewed excerpts"), "{err}");
    let p = plan(&d, BIKE_Q);
    assert_eq!(p["version"], 1);
    assert_eq!(p["kind"], "query-expansion");
    assert_eq!(p["model"], MODEL_ID);
    assert_eq!(p["question"], BIKE_Q);
    assert!(p["epoch"].is_u64());
    assert!(p["excerpts"].is_null(), "the plan carries no excerpts");
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.starts_with(&format!("QUESTION: {BIKE_Q}\n")));
    assert!(
        !user.contains("EXCERPTS"),
        "query-only: no evidence in the plan"
    );
    assert!(user.len() <= 12 * 1024);
    assert_eq!(p["params"]["temperature"].as_f64().unwrap(), 0.0);
    assert_eq!(p["params"]["response_format"]["type"], "json_object");
    assert_eq!(
        p["params"]["chat_template_kwargs"]["enable_thinking"],
        false
    );
}

#[test]
fn expand_prepare_refuses_only_invalid_questions() {
    let d = seeded();
    for q in ["", "   ", &"x".repeat(501)] {
        assert!(d.splash_expand_prepare(q).is_err(), "{q}");
    }
    // Tier 1 admits credential-like terms locally: such a question gets a
    // typed plan like any other (it simply has no reviewed match here).
    for q in [
        "what is my password?",
        "card number 4111 1111 1111 1111",
        "iban DE89 3704 0044 0532 0130 00",
        "secretary of the board",
    ] {
        let p = plan(&d, q);
        assert_eq!(p["question"], q);
        assert_eq!(p["kind"], "query-expansion");
    }
}

#[test]
fn expand_commit_builds_answer_plan_with_original_prompt_and_evidence() {
    let d = seeded();
    let prepared = expand(
        &d,
        BIKE_Q,
        &terms_reply(&["loaner", "bicycles", "returned", "dusk"]),
    )
    .expect("expansion should rescue the bike affair");
    let p: Value = serde_json::from_str(&prepared).unwrap();
    assert_eq!(p["model"], MODEL_ID);
    assert_eq!(p["question"], BIKE_Q);
    assert_eq!(
        p["expansion"]["terms"],
        json!(["loaner", "bicycles", "returned", "dusk"])
    );
    // The answer prompt carries the ORIGINAL question, not the rewrite: the
    // excerpts are listed first and the original question sits immediately
    // before the reply instruction.
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.starts_with("EXCERPTS (exact slices from reviewed messages):"));
    assert!(user.ends_with(&format!(
        "QUESTION: {BIKE_Q}\n\nReply with the JSON object only."
    )));
    // Evidence is the original bike excerpt only, with a resolving locator.
    let ex = p["excerpts"].as_array().unwrap();
    assert_eq!(ex.len(), 1);
    assert_eq!(ex[0]["text"], BIKE_NOTE);
    let loc = serde_json::to_string(&ex[0]["locator"]).unwrap();
    let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
    assert_eq!(resolved["span"]["text"], BIKE_NOTE);
    assert!(resolved["body"].as_str().unwrap().contains(BIKE_NOTE));
    // The full 24-term bound is accepted when every term is valid.
    let padded: Vec<String> = ["loaner", "bicycles", "returned", "dusk"]
        .into_iter()
        .map(str::to_string)
        .chain((0..20).map(|i| format!("filler{}", (b'a' + i) as char)))
        .collect();
    let padded_refs: Vec<&str> = padded.iter().map(String::as_str).collect();
    let prepared16 = expand(&d, BIKE_Q, &terms_reply(&padded_refs)).unwrap();
    let p16: Value = serde_json::from_str(&prepared16).unwrap();
    assert_eq!(p16["expansion"]["terms"].as_array().unwrap().len(), 24);
    assert_eq!(p16["excerpts"].as_array().unwrap()[0]["text"], BIKE_NOTE);
    // Deterministic: the same plan + reply yields the identical prepared JSON.
    let again = expand(
        &d,
        BIKE_Q,
        &terms_reply(&["loaner", "bicycles", "returned", "dusk"]),
    )
    .unwrap();
    assert_eq!(prepared, again);
    // The full answer path then works and reports the expansion in the result.
    let content = json!({
        "status": "answered",
        "answer": "must be returned before dusk",
        "citations": [ex[0]["index"]],
        "reason": "The notice states the deadline.",
    })
    .to_string();
    let r: Value = serde_json::from_str(
        &d.splash_commit(&prepared, &raw_reply(MODEL_ID, "stop", Some(&content)))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["status"], "answered");
    assert_eq!(r["answer"], "must be returned before dusk");
    assert_eq!(
        r["expansion"]["terms"],
        json!(["loaner", "bicycles", "returned", "dusk"])
    );
    let cites = r["citations"].as_array().unwrap();
    assert_eq!(cites.len(), 1);
    let loc = serde_json::to_string(&cites[0]["locator"]).unwrap();
    let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
    assert!(
        resolved["span"]["text"]
            .as_str()
            .unwrap()
            .contains("before dusk")
    );
}

#[test]
fn expand_commit_fail_closed_matrix() {
    let d = seeded();
    let p = d.splash_expand_prepare(BIKE_Q).unwrap();
    // Envelope failures.
    assert!(
        d.splash_expand_commit(
            &p,
            &raw_reply("other/model", "stop", Some("{\"terms\":[\"a\"]}"))
        )
        .is_err()
    );
    assert!(
        d.splash_expand_commit(
            &p,
            &raw_reply(MODEL_ID, "length", Some("{\"terms\":[\"a\"]}"))
        )
        .is_err()
    );
    assert!(
        d.splash_expand_commit(&p, &raw_reply(MODEL_ID, "stop", None))
            .is_err()
    );
    assert!(d.splash_expand_commit(&p, "{not json").is_err());
    assert!(
        d.splash_expand_commit(&p, &raw_reply(MODEL_ID, "stop", Some("hello")))
            .is_err()
    );
    // Wrong reply shapes.
    let bad_shapes = [
        json!({"terms": [], "extra": 1}).to_string(), // unknown field
        json!({"status": "abstain", "terms": ["a"]}).to_string(), // answer-shaped
        json!({"terms": "loaner"}).to_string(),       // wrong type
        json!({}).to_string(),                        // missing terms
        json!({"terms": []}).to_string(),             // empty expansion
        json!({"terms": (0..25).map(|i| format!("t{i}")).collect::<Vec<_>>()}).to_string(), // too many
        json!({"terms": ["x".repeat(49)]}).to_string(), // over-long term
        json!({"terms": ["lk-72"]}).to_string(),        // identifier term
        json!({"terms": ["4111"]}).to_string(),         // numeric term
    ];
    for c in bad_shapes {
        let raw = raw_reply(MODEL_ID, "stop", Some(&c));
        assert!(d.splash_expand_commit(&p, &raw).is_err(), "{c}");
    }
    // A credential-like term is NOT refused: Tier 1 admits it (it is search
    // vocabulary for the user's own vault, never evidence).
    let with_secret = expand(
        &d,
        "What does the secretary know about the vault?",
        &terms_reply(&["secretary", "vault"]),
    );
    assert!(
        with_secret.is_ok(),
        "credential-like terms are admitted locally"
    );
    // The digit-bearing term must be refused specifically.
    let err = d
        .splash_expand_commit(
            &p,
            &raw_reply(MODEL_ID, "stop", Some("{\"terms\":[\"lk-72\"]}")),
        )
        .unwrap_err();
    assert!(err.contains("number or identifier"), "{err}");
    // Stale plan: any desk mutation between plan and commit fails closed.
    let mut d2 = seeded();
    let p2 = d2.splash_expand_prepare(BIKE_Q).unwrap();
    let id = source_with(&d2, "PX-314");
    d2.review(&id, false).unwrap();
    let err = d2
        .splash_expand_commit(&p2, &terms_reply(&["loaner", "bicycles"]))
        .unwrap_err();
    assert!(err.contains("desk changed"), "{err}");
    // Tampered plans.
    let mut tampered = plan(&d, BIKE_Q);
    tampered["kind"] = json!("answer");
    assert!(
        d.splash_expand_commit(&tampered.to_string(), &terms_reply(&["a"]))
            .is_err()
    );
    let mut tampered = plan(&d, BIKE_Q);
    tampered["model"] = json!("other/model");
    assert!(
        d.splash_expand_commit(&tampered.to_string(), &terms_reply(&["a"]))
            .is_err()
    );
    let mut tampered = plan(&d, BIKE_Q);
    tampered["question"] = json!("x".repeat(501));
    let err = d
        .splash_expand_commit(&tampered.to_string(), &terms_reply(&["a"]))
        .unwrap_err();
    assert!(err.contains("too long"), "{err}");
    // A hand-crafted plan whose original retrieval is NOT empty is refused
    // even with a matching epoch: expansion is only a fallback.
    let mut forged = plan(&d, BIKE_Q);
    forged["question"] = json!("Which pickup counter for PX-314?");
    let err = d
        .splash_expand_commit(&forged.to_string(), &terms_reply(&["amber"]))
        .unwrap_err();
    assert!(err.contains("not empty"), "{err}");
    // Expanded retrieval still empty AND the question is broad (no hard
    // token): fall back to bounded excerpts from the most recent reviewed
    // sources so the local model can still inspect the vault. Every fallback
    // excerpt is an exact, resolving slice of a reviewed original.
    let prepared = expand(
        &d,
        "Is there a sauna in the basement?",
        &terms_reply(&["sauna", "basement", "cellar"]),
    )
    .expect("broad question falls back to recent reviewed excerpts");
    let p: Value = serde_json::from_str(&prepared).unwrap();
    let ex = p["excerpts"].as_array().unwrap();
    assert!(!ex.is_empty() && ex.len() <= 6);
    for e in ex {
        assert!(e["text"].as_str().unwrap().len() <= 1024);
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["span"]["text"], e["text"]);
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
    // The answer prompt still carries the ORIGINAL question.
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("QUESTION: Is there a sauna in the basement?"));
    // ...and a synthesized answer over the fallback excerpts commits fine.
    let content = json!({
        "status": "answered",
        "answer": "No sauna is mentioned in these reviewed messages.",
        "citations": [ex[0]["index"]],
        "reason": "Nothing in the excerpts mentions a sauna.",
    })
    .to_string();
    let r: Value = serde_json::from_str(
        &d.splash_commit(&prepared, &raw_reply(MODEL_ID, "stop", Some(&content)))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["status"], "answered");
    assert_eq!(
        r["answer"],
        "No sauna is mentioned in these reviewed messages."
    );
}

#[test]
fn expand_commit_enforces_original_compound_identifiers() {
    let d = seeded();
    // ZZ-9 exists in no reviewed window: the expansion cannot drop or weaken
    // the original hard token, and a question carrying an unmatched identifier
    // never falls back to recent excerpts — it fails closed.
    let q = "For ZZ-9, when should I bring back the borrowed bike?";
    assert!(d.splash_prepare(q, "default").is_err());
    let err = expand(
        &d,
        q,
        &terms_reply(&["loaner", "bicycles", "returned", "dusk"]),
    )
    .unwrap_err();
    assert!(err.contains("No eligible reviewed excerpts"), "{err}");
}

#[test]
fn fallback_prefers_substantive_windows_from_distinct_recent_sources() {
    // A tiny header stub ("Hi.") must lose to the substantive body paragraph
    // of the same source, and each fallback excerpt comes from a distinct
    // reviewed source (diverse overview context, most recent first).
    let mut d = Desk::new();
    let long_a = "Notice: The warehouse lease renewal talks cover storage fees, insurance and the north loading dock schedule for next quarter.";
    let long_b = "Notice: The office move thread covers the moving company, the elevator booking and the key handover at the front desk.";
    d.import(&note("stub-a", &format!("Hi.\n\n{long_a}")), false, true)
        .unwrap();
    d.import(&note("stub-b", &format!("Hey.\n\n{long_b}")), false, true)
        .unwrap();
    let prepared = expand(
        &d,
        "What's most important in vault?",
        &terms_reply(&["important", "vault", "matters"]),
    )
    .expect("broad vault question uses the recent-reviewed fallback");
    let p: Value = serde_json::from_str(&prepared).unwrap();
    let ex = p["excerpts"].as_array().unwrap();
    assert_eq!(ex.len(), 2, "one excerpt per distinct source");
    let sources: std::collections::BTreeSet<&str> =
        ex.iter().map(|e| e["source"].as_str().unwrap()).collect();
    assert_eq!(sources.len(), 2, "diverse: distinct sources only");
    let texts: Vec<&str> = ex.iter().map(|e| e["text"].as_str().unwrap()).collect();
    assert!(texts.iter().any(|t| t.contains("north loading dock")));
    assert!(texts.iter().any(|t| t.contains("key handover")));
    assert!(
        !texts.iter().any(|t| *t == "Hi." || *t == "Hey."),
        "no stub windows"
    );
    for e in ex {
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["span"]["text"], e["text"]);
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
    // Every listed excerpt carries its Subject/From/Date header in the
    // answer prompt, directly above the exact excerpt text.
    let user = p["messages"][1]["content"].as_str().unwrap();
    for e in ex {
        let tag = format!("[{}]", e["index"].as_u64().unwrap());
        let pos = user.find(&tag).unwrap();
        let rest = &user[pos + tag.len()..];
        let header = rest.trim_start().lines().next().unwrap();
        assert!(
            header.starts_with(
                "Subject: Notice | From: Desk <desk@example.test> | Date: 2026-12-04 09:00 UTC"
            ),
            "header line expected, got: {header}"
        );
        assert!(rest.contains(e["text"].as_str().unwrap()));
    }
}

#[test]
fn broad_vault_overview_questions_fall_back_to_recent_reviewed_sources() {
    // "What's most important in vault?" matches nothing lexically; after the
    // one allowed expansion also finds nothing, the plan falls back to up to
    // MAX_EXCERPTS bounded excerpts from the most recent reviewed sources.
    let d = seeded();
    let prepared = expand(
        &d,
        "What's most important in vault?",
        &terms_reply(&["important", "vault", "matters", "notices"]),
    )
    .expect("broad vault question uses the recent-reviewed fallback");
    let p: Value = serde_json::from_str(&prepared).unwrap();
    assert_eq!(p["question"], "What's most important in vault?");
    let ex = p["excerpts"].as_array().unwrap();
    assert!(!ex.is_empty() && ex.len() <= 6);
    for e in ex {
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["span"]["text"], e["text"]);
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
    // commit re-validates the fallback set exactly (tamper-evidence).
    let mut t: Value = serde_json::from_str(&prepared).unwrap();
    t["excerpts"][0]["text"] = json!("Fabricated evidence.");
    let raw = raw_reply(
        MODEL_ID,
        "stop",
        Some(&json!({"status":"answered","answer":"x","citations":[1],"reason":"r"}).to_string()),
    );
    let r: Value = serde_json::from_str(&d.splash_commit(&t.to_string(), &raw).unwrap()).unwrap();
    assert_eq!(r["status"], "rejected");
}

#[test]
fn fallback_needs_reviewed_sources() {
    // No reviewed sources at all: even a broad question fails closed.
    let mut d = Desk::new();
    d.import(&note("only", BIKE_NOTE), false, false).unwrap(); // unreviewed
    let err = expand(
        &d,
        "What's most important in vault?",
        &terms_reply(&["important", "vault"]),
    )
    .unwrap_err();
    assert!(err.contains("No eligible reviewed excerpts"), "{err}");
}

#[test]
fn expansion_respects_review_eligibility() {
    let mut d = Desk::new();
    for (mid, body) in [
        ("px314", "Notice: Parcel PX-314 pickup counter is Amber."),
        ("px341", "Notice: Parcel PX-341 pickup counter is Violet."),
    ] {
        d.import(&note(mid, body), false, true).unwrap();
    }
    // The bike note is imported but NOT reviewed: it can never be evidence.
    // The broad fallback still answers, but only from REVIEWED sources.
    d.import(&note("bike", BIKE_NOTE), false, false).unwrap();
    let prepared = expand(
        &d,
        BIKE_Q,
        &terms_reply(&["loaner", "bicycles", "returned", "dusk"]),
    )
    .expect("broad fallback works from reviewed sources");
    let p: Value = serde_json::from_str(&prepared).unwrap();
    for e in p["excerpts"].as_array().unwrap() {
        assert!(
            !e["text"].as_str().unwrap().contains("bicycles"),
            "unreviewed mail never becomes evidence"
        );
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
    // After review the same expansion retrieves exactly the reviewed original.
    let bike_id = source_with(&d, BIKE_NOTE);
    d.review(&bike_id, true).unwrap();
    let prepared = expand(
        &d,
        BIKE_Q,
        &terms_reply(&["loaner", "bicycles", "returned", "dusk"]),
    )
    .unwrap();
    let p: Value = serde_json::from_str(&prepared).unwrap();
    assert_eq!(p["excerpts"].as_array().unwrap()[0]["text"], BIKE_NOTE);
}

#[test]
fn commit_rejects_tampered_expansion_plans() {
    let d = seeded();
    let prepared = expand(
        &d,
        BIKE_Q,
        &terms_reply(&["loaner", "bicycles", "returned", "dusk"]),
    )
    .unwrap();
    let good = json!({
        "status": "answered",
        "answer": "must be returned before dusk",
        "citations": [1],
        "reason": "r",
    })
    .to_string();
    let raw = raw_reply(MODEL_ID, "stop", Some(&good));

    // Tampered excerpt text: recompute mismatch -> rejected.
    let mut t: Value = serde_json::from_str(&prepared).unwrap();
    t["excerpts"][0]["text"] = json!("Loaner bicycles may be kept forever.");
    let r: Value = serde_json::from_str(&d.splash_commit(&t.to_string(), &raw).unwrap()).unwrap();
    assert_eq!(r["status"], "rejected");

    // Tampered expansion terms (a term that changes retrieval) -> rejected.
    let mut t: Value = serde_json::from_str(&prepared).unwrap();
    t["expansion"]["terms"] = json!(["parking", "euros"]);
    let r: Value = serde_json::from_str(&d.splash_commit(&t.to_string(), &raw).unwrap()).unwrap();
    assert_eq!(r["status"], "rejected");

    // Digit-bearing term injected into the plan -> rejected.
    let mut t: Value = serde_json::from_str(&prepared).unwrap();
    t["expansion"]["terms"] = json!(["lk-72"]);
    let r: Value = serde_json::from_str(&d.splash_commit(&t.to_string(), &raw).unwrap()).unwrap();
    assert_eq!(r["status"], "rejected");

    // Answer prompt whose question slot is not exactly the original question
    // (rewrite appended) -> rejected. The correctly formatted prompt carries
    // the excerpt's Subject/From/Date header line above the exact text.
    let mut t: Value = serde_json::from_str(&prepared).unwrap();
    t["messages"][1]["content"] = json!(format!(
        "EXCERPTS (exact slices from reviewed messages):\n[1] Subject: Notice | From: Desk <desk@example.test> | Date: 2026-12-04 09:00 UTC\n{BIKE_NOTE}\n\nQUESTION: {BIKE_Q} loaner bicycles returned dusk\n\nReply with the JSON object only."
    ));
    let r: Value = serde_json::from_str(&d.splash_commit(&t.to_string(), &raw).unwrap()).unwrap();
    assert_eq!(r["status"], "rejected");

    // Desk mutation after prepare -> stale (typed, never an answer).
    let mut d2 = seeded();
    let prepared2 = expand(
        &d2,
        LADDER_Q,
        &terms_reply(&["rented", "ladders", "handed", "closing"]),
    )
    .unwrap();
    let id = source_with(&d2, "PX-314");
    d2.review(&id, false).unwrap();
    let content = json!({"status": "answered", "answer": "before closing time", "citations": [1], "reason": "r"}).to_string();
    let r: Value = serde_json::from_str(
        &d2.splash_commit(&prepared2, &raw_reply(MODEL_ID, "stop", Some(&content)))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(r["status"], "stale");
    assert!(r["answer"].is_null());
}

#[test]
fn rewrite_text_is_never_evidence() {
    let d = seeded();
    let terms = ["loaner", "bicycles", "returned", "dusk"];
    let prepared = expand(&d, BIKE_Q, &terms_reply(&terms)).unwrap();
    let p: Value = serde_json::from_str(&prepared).unwrap();
    // Every excerpt is an exact, resolving slice of a reviewed original.
    for e in p["excerpts"].as_array().unwrap() {
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["span"]["text"], e["text"].as_str().unwrap());
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
    // The question slot of the answer prompt is exactly the original question:
    // no expansion term leaks into the answer prompt as question text.
    let user = p["messages"][1]["content"].as_str().unwrap();
    let question_slot = user.rsplit("QUESTION: ").next().unwrap();
    assert_eq!(
        question_slot,
        format!("{BIKE_Q}\n\nReply with the JSON object only.")
    );
    for t in terms {
        assert!(!question_slot.contains(t));
    }
}
