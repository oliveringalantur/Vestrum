//! Splash on-device inference contract: bounded preparation, strict
//! verification, staleness, local admission of credential-like terms (Tier 1
//! never filters content), and model identity.
//! All model replies here are canned strings — no network involved.
use serde_json::{Value, json};
use vestrum_core::Desk;
use vestrum_core::splash::MODEL_ID;

const BASE: &[u8] = include_bytes!("../../fixtures/mail/rail-booking.eml");
const UPDATE: &[u8] = include_bytes!("../../fixtures/mail/rail-update.eml");

fn eml(from: &str, subject: &str, mid: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\r\nTo: Robin <robin@example.test>\r\nDate: Fri, 04 Dec 2026 10:00:00 +0100\r\nMessage-ID: <{mid}>\r\nSubject: {subject}\r\nContent-Type: text/plain; charset=\"utf-8\"\r\nMIME-Version: 1.0\r\n\r\n{body}"
    )
    .into_bytes()
}

fn seeded() -> Desk {
    let mut d = Desk::new();
    d.import(BASE, false, true).unwrap();
    d.import(UPDATE, false, true).unwrap();
    d
}

fn prepare(d: &Desk, q: &str) -> Value {
    serde_json::from_str(&d.splash_prepare(q, "default").unwrap()).unwrap()
}

/// Build a raw /v1/chat/completions reply with the given content string.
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

/// Index (1-based) of the first prepared excerpt containing `needle`.
fn excerpt_with(p: &Value, needle: &str) -> usize {
    p["excerpts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["text"].as_str().unwrap().contains(needle))
        .map(|e| e["index"].as_u64().unwrap() as usize)
        .unwrap()
}

fn commit(d: &Desk, p: &Value, raw: &str) -> Value {
    serde_json::from_str(&d.splash_commit(&p.to_string(), raw).unwrap()).unwrap()
}

#[test]
fn prepare_selects_bounded_reviewed_excerpts_with_locators() {
    let d = seeded();
    let p = prepare(&d, "When is the revised departure?");
    assert_eq!(p["version"], 1);
    assert_eq!(p["model"], MODEL_ID);
    let ex = p["excerpts"].as_array().unwrap();
    assert!(!ex.is_empty() && ex.len() <= 6);
    for e in ex {
        assert!(e["text"].as_str().unwrap().len() <= 1024);
        assert!(e["locator"]["projection"]["digest"].is_string());
        // Every excerpt locator resolves against the current reviewed source.
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        assert!(d.resolve(&loc).is_ok());
    }
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("QUESTION: When is the revised departure?"));
    assert!(user.len() <= 12 * 1024);
    assert_eq!(p["messages"][0]["role"], "system");
    assert_eq!(p["params"]["temperature"].as_f64().unwrap(), 0.0);
    assert_eq!(p["params"]["response_format"]["type"], "json_object");
    assert_eq!(
        p["params"]["chat_template_kwargs"]["enable_thinking"],
        false
    );
}

#[test]
fn prepare_packs_question_after_excerpt_listing() {
    let d = seeded();
    let p = prepare(&d, "When is the revised departure?");
    let user = p["messages"][1]["content"].as_str().unwrap();
    let listing_pos = user.find("EXCERPTS").unwrap();
    let question_pos = user
        .find("QUESTION: When is the revised departure?")
        .unwrap();
    let reply_pos = user.rfind("Reply with the JSON object only.").unwrap();
    // Every numbered excerpt is listed before the question, and the question
    // sits immediately before the reply instruction (recency at the decision
    // point), so no listed excerpt is primacy-anchored over the others.
    assert!(listing_pos < question_pos);
    for e in p["excerpts"].as_array().unwrap() {
        let tag = format!("[{}]", e["index"].as_u64().unwrap());
        let pos = user.find(&tag).unwrap();
        assert!(
            pos < question_pos,
            "excerpt {tag} must precede the question"
        );
    }
    assert!(question_pos < reply_pos);
}

#[test]
fn prepare_lists_source_headers_above_exact_excerpt_text() {
    // Each numbered excerpt in the answer prompt carries a one-line
    // Subject/From/Date header from its reviewed source, directly above the
    // excerpt text — while `Excerpt.text` itself stays the exact body slice
    // (no header leaks into the stored excerpt or its locator).
    let d = seeded();
    let p = prepare(&d, "When is the revised departure?");
    let user = p["messages"][1]["content"].as_str().unwrap();
    for e in p["excerpts"].as_array().unwrap() {
        let tag = format!("[{}]", e["index"].as_u64().unwrap());
        let pos = user.find(&tag).unwrap();
        let rest = &user[pos + tag.len()..];
        let header = rest.trim_start().lines().next().unwrap();
        assert!(
            header.starts_with("Subject: ")
                && header.contains(" | From: ")
                && header.contains(" | Date: "),
            "excerpt {tag} must carry a source header line, got: {header}"
        );
        let text = e["text"].as_str().unwrap();
        assert!(
            !text.contains("Subject:"),
            "header must not leak into Excerpt.text"
        );
        assert!(
            rest.contains(text),
            "exact excerpt text must follow its header"
        );
        // The header names the excerpt's own reviewed source.
        let src = e["source"].as_str().unwrap();
        let snap = d.snapshot();
        let meta = snap["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == src)
            .unwrap();
        let subject = meta["subject"].as_str().unwrap();
        assert!(
            header.contains(subject),
            "header carries the source subject"
        );
    }
    // The SYSTEM prompt instructs broad overview questions to be answered
    // with a synthesized summary over the numbered excerpts, reserving
    // abstain for specific factual questions only.
    let system = p["messages"][0]["content"].as_str().unwrap();
    assert!(system.contains("overview") || system.contains("summar"));
    assert!(system.contains("abstain"));
}

#[test]
fn prepare_excludes_unreviewed_sources() {
    let mut d = seeded();
    let inv = include_bytes!("../../fixtures/challenge/invoice.eml");
    d.import(inv, false, false).unwrap(); // imported, NOT reviewed
    // An invoice-only question has no eligible reviewed excerpt: refused.
    let err = d
        .splash_prepare("Facture décembre Zoë", "default")
        .unwrap_err();
    assert!(err.contains("No eligible reviewed excerpts"));
    // A reviewed question works and never carries the unreviewed invoice.
    let p = prepare(&d, "revised departure");
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(!user.contains("Facture") && !user.contains("Zoë") && !user.contains("37,50"));
    assert!(p["excerpts"].as_array().unwrap().iter().all(|e| {
        let src = e["source"].as_str().unwrap();
        d.snapshot()["sources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == src)
            .unwrap()["reviewed"]
            .as_bool()
            .unwrap()
    }));
}

#[test]
fn prepare_admits_credential_like_terms_locally() {
    // Tier 1 ("On phone") never refuses content: the question runs on the
    // user's own device over the user's own vault, so credential-like terms
    // are admitted. (Any PII redaction belongs to a future remote Tier 3/4
    // privacy gateway per VADR-009, never to local Tier 1.) What can still
    // fail is size/emptiness and an empty reviewed retrieval.
    let d = seeded();
    // A credential-like question that matches reviewed mail is prepared and
    // the term is present in the prompt verbatim.
    let p = prepare(&d, "password for the revised departure");
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("QUESTION: password for the revised departure"));
    // Credential-like questions that match nothing are NOT refused as
    // sensitive — they simply find no reviewed excerpts (fail closed there).
    for q in [
        "what is my password?",
        "card number 4111 1111 1111 1111",
        "iban DE89 3704 0044 0532 0130 00",
    ] {
        let err = d.splash_prepare(q, "default").unwrap_err();
        assert!(
            err.contains("No eligible reviewed excerpts"),
            "{q} -> {err}"
        );
        assert!(!err.contains("sensitive"), "{q} -> {err}");
    }
    // "Secretary" is ordinary vocabulary: a question containing it is
    // prepared like any other when it matches reviewed mail.
    assert!(
        d.splash_prepare("secretary of the board", "default")
            .is_ok()
    );
    // Size and emptiness still fail closed.
    assert!(d.splash_prepare(&"x".repeat(501), "default").is_err());
    assert!(d.splash_prepare("   ", "default").is_err());
    // None of these were sent as a sensitive refusal; a normal question works.
    assert!(
        d.splash_prepare("when is the revised departure", "default")
            .is_ok()
    );
}

#[test]
fn prepare_admits_sensitive_excerpts_locally() {
    // Excerpt-dropping by content is gone: a reviewed mail containing an IBAN
    // is eligible evidence like any other reviewed window.
    let mut d = Desk::new();
    d.import(
        &eml(
            "Bank <bank@example.test>",
            "Statement",
            "bank1@example.test",
            "Your balance is EUR 10.\nIBAN: DE89 3704 0044 0532 0130 00",
        ),
        false,
        true,
    )
    .unwrap();
    d.import(
        &eml(
            "Rail <rail@example.test>",
            "Departure",
            "rail1@example.test",
            "Your revised departure is 12 December at 09:40.\nBalance of the ticket is unchanged.",
        ),
        false,
        true,
    )
    .unwrap();
    let p = prepare(&d, "iban balance");
    let user = p["messages"][1]["content"].as_str().unwrap();
    // The IBAN-bearing excerpt is now selected and shown to the engine.
    assert!(user.contains("DE89"));
    assert!(user.contains("revised departure"));
    let ex = p["excerpts"].as_array().unwrap();
    assert!(
        ex.iter()
            .any(|e| e["text"].as_str().unwrap().contains("DE89"))
    );
    // Every excerpt locator still resolves against the current reviewed source.
    for e in ex {
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        assert!(d.resolve(&loc).is_ok());
    }
}

#[test]
fn commit_accepts_verbatim_answered_reply_with_resolving_citations() {
    let d = seeded();
    let p = prepare(&d, "When is the revised departure?");
    let n = excerpt_with(&p, "12 December at 09:40");
    let content = json!({
        "status": "answered",
        "answer": "12 December at 09:40",
        "citations": [n],
        "reason": "The revised departure line states it.",
    })
    .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&content)));
    assert_eq!(r["status"], "answered");
    assert_eq!(r["answer"], "12 December at 09:40");
    assert_eq!(r["engine"], "splash");
    assert_eq!(r["model"], MODEL_ID);
    let cites = r["citations"].as_array().unwrap();
    assert_eq!(cites.len(), 1);
    // The citation resolves and grounds in the original body.
    let loc = serde_json::to_string(&cites[0]["locator"]).unwrap();
    let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
    assert!(
        resolved["span"]["text"]
            .as_str()
            .unwrap()
            .contains("12 December at 09:40")
    );
    assert!(
        resolved["body"]
            .as_str()
            .unwrap()
            .contains("Your revised departure is 12 December at 09:40.")
    );
}

#[test]
fn commit_rejects_wrong_model_malformed_and_truncated_replies() {
    let d = seeded();
    let p = prepare(&d, "revised departure");
    let n = excerpt_with(&p, "12 December at 09:40");
    let good =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[n],"reason":"x"})
            .to_string();
    // wrong model in envelope
    let r = commit(&d, &p, &raw_reply("some/other-model", "stop", Some(&good)));
    assert_eq!(r["status"], "rejected");
    // truncated
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "length", Some(&good)));
    assert_eq!(r["status"], "rejected");
    // null content
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", None));
    assert_eq!(r["status"], "rejected");
    // not JSON
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some("hello there")));
    assert_eq!(r["status"], "rejected");
    // JSON but wrong shape (unknown field)
    let bad = json!({"status":"answered","answer":"x","citations":[n],"reason":"r","extra":1})
        .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&bad)));
    assert_eq!(r["status"], "rejected");
    // invalid status value
    let bad = json!({"status":"maybe","answer":null,"citations":[],"reason":"r"}).to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&bad)));
    assert_eq!(r["status"], "rejected");
    // non-JSON envelope
    let r = commit(&d, &p, "{not json");
    assert_eq!(r["status"], "rejected");
    // markdown-fenced but otherwise valid JSON is tolerated
    let fenced = format!("```json\n{good}\n```");
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&fenced)));
    assert_eq!(r["status"], "answered");
}

#[test]
fn commit_fails_closed_on_missing_model_and_finish_reason_in_stream_envelopes() {
    // The browser assembles the SSE-stream envelope from what the server
    // actually reported (src/splashStream.ts): model = null when no chunk
    // named one, "" when chunks disagreed, finish_reason = null when the
    // stream never reported one. Rust must reject every one of those
    // fail-closed shapes, plus the success control.
    let d = seeded();
    let p = prepare(&d, "revised departure");
    let n = excerpt_with(&p, "12 December at 09:40");
    let good =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[n],"reason":"x"})
            .to_string();
    let envelope = |model: Value, finish: Value| {
        json!({
            "id": "chatcmpl-stream",
            "object": "chat.completion",
            "created": 0,
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": good },
                "finish_reason": finish,
            }],
            "usage": { "prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0 },
        })
        .to_string()
    };
    // no model reported by the stream (null)
    let r = commit(&d, &p, &envelope(Value::Null, json!("stop")));
    assert_eq!(r["status"], "rejected");
    assert!(r["reason"].as_str().unwrap().contains("different model"));
    // conflicting models reported by the stream (assembled as "")
    let r = commit(&d, &p, &envelope(json!(""), json!("stop")));
    assert_eq!(r["status"], "rejected");
    // finish_reason never reported (null) — truncated/incomplete stream
    let r = commit(&d, &p, &envelope(json!(MODEL_ID), Value::Null));
    assert_eq!(r["status"], "rejected");
    assert!(r["reason"].as_str().unwrap().contains("no clean stop"));
    // finish_reason key absent entirely
    let no_key = json!({
        "id": "chatcmpl-stream", "object": "chat.completion", "created": 0,
        "model": MODEL_ID,
        "choices": [{ "index": 0, "message": { "role": "assistant", "content": good } }],
    })
    .to_string();
    let r = commit(&d, &p, &no_key);
    assert_eq!(r["status"], "rejected");
    // wrong model named by the stream (as assembled from its chunks)
    let r = commit(&d, &p, &envelope(json!("some/other-model"), json!("stop")));
    assert_eq!(r["status"], "rejected");
    // success control: the pinned model + a clean "stop" commits
    let r = commit(&d, &p, &envelope(json!(MODEL_ID), json!("stop")));
    assert_eq!(r["status"], "answered");
    assert_eq!(r["answer"], "12 December at 09:40");
}

#[test]
fn commit_accepts_grounded_synthesis_and_rejects_bad_citations() {
    let d = seeded();
    let p = prepare(&d, "revised departure");
    let n = excerpt_with(&p, "12 December at 09:40");
    // A grounded paraphrase (not a verbatim substring) is now accepted: the
    // strict provenance checks (model, stop, JSON shape, citation range,
    // resolving locators, epoch) carry the guarantee, not verbatim matching.
    let c = json!({"status":"answered","answer":"The train leaves on 12 December at 09:40.","citations":[n],"reason":"r"})
        .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "answered");
    assert_eq!(r["answer"], "The train leaves on 12 December at 09:40.");
    // A longer synthesized summary within the answer cap is accepted too.
    let summary = "Revised departure: 12 December at 09:40, platform unchanged. ".repeat(20);
    let c = json!({"status":"answered","answer":summary,"citations":[n],"reason":"r"}).to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "answered");
    // citation out of range
    let c =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[99],"reason":"r"})
            .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
    // answered without citations
    let c =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[],"reason":"r"})
            .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
    // over-cap answer (ANSWER_CAP is 4096 bytes)
    let long = "x".repeat(4097);
    let c = json!({"status":"answered","answer":long,"citations":[n],"reason":"r"}).to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
    // an answer exactly at the cap is fine
    let cap = "x".repeat(4096);
    let c = json!({"status":"answered","answer":cap,"citations":[n],"reason":"r"}).to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "answered");
}

#[test]
fn commit_strips_an_optional_think_prefix_before_json_parse() {
    let d = seeded();
    let p = prepare(&d, "revised departure");
    let n = excerpt_with(&p, "12 December at 09:40");
    let good =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[n],"reason":"r"})
            .to_string();
    // A reasoning engine (think effort) may wrap the JSON in a think block.
    let content = format!("<think>the user asks about the revised departure</think>{good}");
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&content)));
    assert_eq!(r["status"], "answered");
    assert_eq!(r["answer"], "12 December at 09:40");
}

#[test]
fn commit_accepts_abstain_and_requires_two_citations_for_ambiguity() {
    let d = seeded();
    let p = prepare(&d, "revised departure");
    let n = excerpt_with(&p, "12 December at 09:40");
    let c = json!({"status":"abstain","answer":null,"citations":[],"reason":"not in excerpts"})
        .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "abstain");
    assert_eq!(r["reason"], "The excerpts do not establish an answer.");
    // abstain with an answer is malformed
    let c = json!({"status":"abstain","answer":"x","citations":[],"reason":"r"}).to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
    // ambiguous with one citation is rejected
    let c = json!({"status":"ambiguous","answer":null,"citations":[n],"reason":"r"}).to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
    // ambiguous with two resolving citations is accepted
    let ex = p["excerpts"].as_array().unwrap();
    let a = ex[0]["index"].as_u64().unwrap();
    let b = ex[1.min(ex.len() - 1)]["index"].as_u64().unwrap();
    let c = json!({"status":"ambiguous","answer":null,"citations":[a,b],"reason":"they disagree"})
        .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "ambiguous");
    assert_eq!(r["citations"].as_array().unwrap().len(), 2);
}

#[test]
fn commit_marks_stale_after_any_desk_mutation() {
    let mut d = seeded();
    let p = prepare(&d, "revised departure");
    let n = excerpt_with(&p, "12 December at 09:40");
    let good =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[n],"reason":"r"})
            .to_string();
    // exclude a source
    let id = p["excerpts"][0]["source"].as_str().unwrap().to_string();
    d.review(&id, false).unwrap();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&good)));
    assert_eq!(r["status"], "stale");
    // fresh prepare on the new epoch commits fine (rail-booking still has Departure)
    let p2 = prepare(&d, "departure");
    let n2 = excerpt_with(&p2, "12 December at 08:15");
    let good2 =
        json!({"status":"answered","answer":"12 December at 08:15","citations":[n2],"reason":"r"})
            .to_string();
    let r = commit(&d, &p2, &raw_reply(MODEL_ID, "stop", Some(&good2)));
    assert_eq!(r["status"], "answered");
    // removal also invalidates
    let id2 = p2["excerpts"][0]["source"].as_str().unwrap().to_string();
    d.remove(&id2);
    let r = commit(&d, &p2, &raw_reply(MODEL_ID, "stop", Some(&good2)));
    assert_eq!(r["status"], "stale");
}

#[test]
fn commit_downgrades_answered_to_ambiguous_on_structured_conflict() {
    let mut d = Desk::new();
    // Two reviewed messages, same reference, competing platforms, no revision.
    d.import(
        &eml(
            "Rail <rail@example.test>",
            "Boarding A",
            "c1@example.test",
            "Your booking reference is CON-1.\nPlease board at platform 11.",
        ),
        false,
        true,
    )
    .unwrap();
    d.import(
        &eml(
            "Rail <rail@example.test>",
            "Boarding B",
            "c2@example.test",
            "Your booking reference is CON-1.\nPlease board at platform 3.",
        ),
        false,
        true,
    )
    .unwrap();
    let p = prepare(&d, "Which platform should I board at for CON-1?");
    let ex = p["excerpts"].as_array().unwrap();
    assert!(ex.len() >= 2, "both competing excerpts should be eligible");
    let n = excerpt_with(&p, "platform 11");
    // The model asserts one side of the conflict.
    let c = json!({"status":"answered","answer":"platform 11","citations":[n],"reason":"r"})
        .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "ambiguous");
    assert!(r["reason"].as_str().unwrap().contains("Platform"));
    assert!(r["citations"].as_array().unwrap().len() >= 2);
}

#[test]
fn commit_allows_revision_not_conflict() {
    // rail-booking + rail-update is a legitimate revision (changed), so an
    // asserted revised value must stay answered, not be downgraded.
    let d = seeded();
    let p = prepare(&d, "revised departure platform");
    let n = excerpt_with(&p, "12 December at 09:40");
    let c =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[n],"reason":"r"})
            .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "answered");
}

#[test]
fn commit_rejects_citation_that_no_longer_resolves() {
    // Prepared epoch matches, but we simulate a locator that cannot resolve by
    // corrupting the prepared excerpt locator after prepare (host tamper).
    let d = seeded();
    let mut p = prepare(&d, "revised departure");
    let n = excerpt_with(&p, "12 December at 09:40");
    p["excerpts"][n - 1]["locator"]["start"] = json!(999999);
    let c =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[n],"reason":"r"})
            .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
    d.splash_commit("{}", "{}").unwrap_err(); // invalid prepared request is Err
}

#[test]
fn check_models_requires_the_exact_resident_model() {
    let d = Desk::new();
    let ok = json!({"object":"list","data":[{"id":MODEL_ID,"object":"model"}]}).to_string();
    assert_eq!(d.splash_models(&ok).unwrap(), MODEL_ID);
    let wrong = json!({"object":"list","data":[{"id":"other/model"}]}).to_string();
    assert!(d.splash_models(&wrong).is_err());
    assert!(d.splash_models("{nope").is_err());
    assert!(d.splash_models("{\"data\":{}}").is_err());
}

#[test]
fn incomplete_fences_and_trailing_claims_fail_closed() {
    let desk = seeded();
    let prepared = prepare(&desk, "When is the revised departure?");
    for content in [
        "```",
        "```json\n{\"status\":\"abstain\",\"citations\":[]}\n``` extra claim",
    ] {
        let reply = raw_reply(MODEL_ID, "stop", Some(content));
        assert_eq!(commit(&desk, &prepared, &reply)["status"], "rejected");
    }
}

#[test]
fn bridge_excerpt_must_equal_the_text_in_the_current_original() {
    let desk = seeded();
    let mut prepared = prepare(&desk, "When is the revised departure?");
    prepared["excerpts"][0]["text"] = json!("An unsupported departure time of midnight.");
    let content = json!({"status":"answered","answer":"midnight","citations":[1],"reason":"misleading explanation"});
    let reply = raw_reply(MODEL_ID, "stop", Some(&content.to_string()));
    assert_eq!(commit(&desk, &prepared, &reply)["status"], "rejected");
}

#[test]
fn ask_keeps_weak_reviewed_evidence_after_stronger_matches() {
    let mut d = Desk::new();
    for (id, body, reviewed) in [
        (
            "strong",
            "The platform and boarding schedule is provisional.",
            true,
        ),
        ("weak", "Please board at platform 12.", true),
        ("private", "The correct platform is 9.", false),
    ] {
        d.import(
            &eml("Desk <desk@example.test>", "Note", id, body),
            false,
            reviewed,
        )
        .unwrap();
    }
    let p = prepare(&d, "Which platform do I need?");
    assert!(
        p["excerpts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["text"] == "Please board at platform 12.")
    );
    let p = prepare(&d, "What is the boarding schedule and platform?");
    let excerpts = p["excerpts"].as_array().unwrap();
    assert!(
        excerpts[0]["text"]
            .as_str()
            .unwrap()
            .contains("boarding schedule")
    );
    assert!(
        excerpts
            .iter()
            .any(|e| e["text"] == "Please board at platform 12.")
    );
    assert!(!p.to_string().contains("platform is 9"));
    assert!(d.splash_prepare("which do I need?", "default").is_err());
    assert!(
        d.splash_prepare("What platform for ZZ-999?", "default")
            .is_err()
    );
}

#[test]
fn conflicting_ranked_originals_survive_import_order_and_model_preference() {
    let a = include_bytes!("../../review/splash-browser-replay/context-cases/fixtures/self-a.eml")
        .as_slice();
    let b = include_bytes!("../../review/splash-browser-replay/context-cases/fixtures/self-b.eml")
        .as_slice();
    for order in [[a, b], [b, a]] {
        let mut d = Desk::new();
        for mail in order {
            d.import(mail, false, true).unwrap();
        }
        let p = prepare(&d, "What amount is on record for SPL-SELF-1?");
        let old = excerpt_with(&p, "EUR 200");
        let new = excerpt_with(&p, "EUR 500");
        assert_ne!(old, new);
        let c = json!({"status":"answered","answer":"EUR 500","citations":[new],"reason":"newer"});
        let out = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c.to_string())));
        assert_eq!(out["status"], "ambiguous");
        assert!(out["answer"].is_null());
    }
}

#[test]
fn rare_evidence_survives_boilerplate_at_the_prompt_cutoff() {
    let mut d = Desk::new();
    for i in 0..8 {
        d.import(
            &eml(
                "Desk <desk@example.test>",
                "Note",
                &format!("desk-{i}"),
                "Office hours.\n\nOffice hours updated.\n\nOffice hours reminder.",
            ),
            false,
            true,
        )
        .unwrap();
    }
    d.import(
        &eml(
            "Desk <desk@example.test>",
            "Note",
            "locker",
            "Your locker is upstairs.",
        ),
        false,
        true,
    )
    .unwrap();
    let p = prepare(&d, "What are the locker office hours?");
    let excerpts = p["excerpts"].as_array().unwrap();
    assert_eq!(excerpts.len(), 6);
    assert_eq!(excerpts[0]["text"], "Your locker is upstairs.");
    let sources: std::collections::BTreeSet<_> = excerpts
        .iter()
        .map(|e| e["source"].as_str().unwrap())
        .collect();
    assert_eq!(sources.len(), 6);
}

const PIN_MODEL: &str = "litertlm/LFM3-1.7B_mixed_int4_ekv4096.litertlm@sha256:662dd1c3d844081ccfaaac8ee26daf477788f08aedbc7588d52465296064de64";
const PIN_SHA: &str = "662dd1c3d844081ccfaaac8ee26daf477788f08aedbc7588d52465296064de64";

#[test]
fn dynamic_engine_pin_replaces_the_default_identity() {
    let mut d = seeded();
    let pin = json!({"model": PIN_MODEL, "sha256": PIN_SHA}).to_string();
    d.splash_set_engine_pin(&pin).unwrap();
    // prepare stamps the pinned id, not the compile-time default
    let p = prepare(&d, "When is the revised departure?");
    assert_eq!(p["model"], PIN_MODEL);
    // the models listing must carry the pinned id AND repeat the digest
    let ok = json!({"object":"list","data":[{"id":PIN_MODEL,"object":"model","sha256":PIN_SHA}]})
        .to_string();
    assert_eq!(d.splash_models(&ok).unwrap(), PIN_MODEL);
    let no_digest = json!({"object":"list","data":[{"id":PIN_MODEL,"object":"model"}]}).to_string();
    assert!(d.splash_models(&no_digest).is_err());
    let wrong_digest = json!({"object":"list","data":[{"id":PIN_MODEL,"sha256":"00"}]}).to_string();
    assert!(d.splash_models(&wrong_digest).is_err());
    let default_id = json!({"object":"list","data":[{"id":MODEL_ID,"object":"model"}]}).to_string();
    assert!(d.splash_models(&default_id).is_err());
    // a reply naming the pinned model verifies; the default id no longer does
    let n = excerpt_with(&p, "12 December at 09:40");
    let c =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[n],"reason":"r"})
            .to_string();
    let r = commit(&d, &p, &raw_reply(PIN_MODEL, "stop", Some(&c)));
    assert_eq!(r["status"], "answered");
    assert_eq!(r["model"], PIN_MODEL);
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
    // a prepared request stamped with the old default is rejected too
    let mut old = p.clone();
    old["model"] = json!(MODEL_ID);
    let r = commit(&d, &old, &raw_reply(PIN_MODEL, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
}

#[test]
fn engine_pin_validation_and_restore_preserve_it() {
    let mut d = seeded();
    assert!(d.splash_set_engine_pin("not json").is_err());
    assert!(d.splash_set_engine_pin("{\"model\":\"\"}").is_err());
    assert!(
        d.splash_set_engine_pin("{\"model\":\"x\",\"sha256\":\"zz\"}")
            .is_err()
    );
    assert!(
        d.splash_set_engine_pin("{\"model\":\"x\",\"extra\":1}")
            .is_err()
    );
    assert!(
        d.splash_set_engine_pin(&json!({"model": "x".repeat(300)}).to_string())
            .is_err()
    );
    let pin = json!({"model": PIN_MODEL, "sha256": PIN_SHA}).to_string();
    d.splash_set_engine_pin(&pin).unwrap();
    // archive/restore replaces the whole desk but keeps the host pin
    let archive = d.archive();
    d.restore(&archive).unwrap();
    assert_eq!(prepare(&d, "revised departure")["model"], PIN_MODEL);
    // a fresh desk without a pin still uses the default identity
    let fresh = seeded();
    assert_eq!(prepare(&fresh, "revised departure")["model"], MODEL_ID);
    let ok = json!({"object":"list","data":[{"id":MODEL_ID,"object":"model"}]}).to_string();
    assert_eq!(fresh.splash_models(&ok).unwrap(), MODEL_ID);
}

#[test]
fn effort_levels_set_real_token_budgets() {
    let d = seeded();
    // unknown effort is refused before anything is prepared
    assert!(d.splash_prepare("revised departure", "verbose").is_err());
    for (effort, tokens, thinking) in [
        ("instant", 512u64, false),
        ("default", 2048, false),
        ("think", 4096, true),
    ] {
        let p: Value =
            serde_json::from_str(&d.splash_prepare("revised departure", effort).unwrap()).unwrap();
        assert_eq!(p["params"]["max_tokens"], json!(tokens), "{effort}");
        assert_eq!(
            p["params"]["chat_template_kwargs"]["enable_thinking"],
            json!(thinking),
            "{effort}"
        );
        // non-effort params stay pinned
        assert_eq!(p["params"]["temperature"], json!(0.0));
        assert_eq!(p["params"]["stream"], json!(false));
    }
}

// ---------------------------------------------------------------------------
// Bounded multi-turn conversation memory (same thread & same vault epoch).
// History is prompt context marked NOT evidence; EXCERPTS stay the sole
// evidence pool and every commit() invariant is unchanged.
// ---------------------------------------------------------------------------

/// JSON array of prior turns as the host sends it.
fn hist_json(pairs: &[(&str, &str)]) -> String {
    json!(
        pairs
            .iter()
            .map(|(r, c)| json!({ "role": r, "content": c }))
            .collect::<Vec<_>>()
    )
    .to_string()
}

#[test]
fn prepare_history_carries_bounded_prior_turns_as_context_not_evidence() {
    let d = seeded();
    let h = hist_json(&[
        ("user", "When is the revised departure?"),
        ("assistant", "The purple elephant parade starts at noon."),
    ]);
    let p: Value = serde_json::from_str(
        &d.splash_prepare_history("Which platform do I need?", "default", &h)
            .unwrap(),
    )
    .unwrap();
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("PRIOR CONVERSATION"), "{user}");
    assert!(user.contains("NOT evidence"), "{user}");
    assert!(user.contains("User: When is the revised departure?"));
    assert!(user.contains("Assistant: The purple elephant parade starts at noon."));
    assert!(user.contains("QUESTION: Which platform do I need?"));
    // Ordering: history block, then the excerpt listing, then the question.
    let hp = user.find("PRIOR CONVERSATION").unwrap();
    let ep = user.find("EXCERPTS").unwrap();
    let qp = user.find("QUESTION: Which platform do I need?").unwrap();
    assert!(hp < ep && ep < qp, "{user}");
    assert!(user.len() <= 12 * 1024);
    // The history is stored on the typed plan...
    let hist = p["history"].as_array().unwrap();
    assert_eq!(hist.len(), 2);
    assert_eq!(hist[0]["role"], "user");
    // ...and never enters an excerpt: EXCERPTS stay the sole evidence pool.
    for e in p["excerpts"].as_array().unwrap() {
        assert!(!e["text"].as_str().unwrap().contains("purple elephant"));
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        assert!(d.resolve(&loc).is_ok());
    }
    // A reply against the history-carrying plan still verifies with all
    // commit() invariants intact.
    let n = excerpt_with(&p, "12 December at 09:40");
    let c =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[n],"reason":"r"})
            .to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "answered");
    assert_eq!(r["answer"], "12 December at 09:40");
    let loc = serde_json::to_string(&r["citations"][0]["locator"]).unwrap();
    assert!(d.resolve(&loc).is_ok());
}

#[test]
fn prepare_history_is_bounded_and_backward_compatible() {
    let d = seeded();
    // The existing 2-arg prepare is unchanged: no history field, prompt
    // starts with the excerpt listing exactly as before.
    let p = prepare(&d, "revised departure");
    assert!(p.get("history").is_none());
    assert!(
        p["messages"][1]["content"]
            .as_str()
            .unwrap()
            .starts_with("EXCERPTS (exact slices from reviewed messages):")
    );
    // "" means no history — same byte-for-byte prompt as the 2-arg call.
    let p2: Value = serde_json::from_str(
        &d.splash_prepare_history("revised departure", "default", "")
            .unwrap(),
    )
    .unwrap();
    assert!(p2.get("history").is_none());
    assert_eq!(
        p2["messages"][1]["content"].as_str().unwrap(),
        p["messages"][1]["content"].as_str().unwrap()
    );
    // More than 3 turns (6 messages): only the LAST 3 pairs are kept.
    let many: Vec<Value> = (0..8)
        .map(|i| {
            json!({ "role": if i % 2 == 0 { "user" } else { "assistant" },
                    "content": format!("note number {i}") })
        })
        .collect();
    let p: Value = serde_json::from_str(
        &d.splash_prepare_history(
            "revised departure",
            "default",
            &serde_json::to_string(&many).unwrap(),
        )
        .unwrap(),
    )
    .unwrap();
    let hist = p["history"].as_array().unwrap();
    assert_eq!(hist.len(), 6, "3 turns = 6 messages max");
    assert!(
        hist[0]["content"]
            .as_str()
            .unwrap()
            .contains("note number 2")
    );
    assert!(
        hist[5]["content"]
            .as_str()
            .unwrap()
            .contains("note number 7")
    );
    // Oversized history is truncated to the 1,500-byte cap, not refused.
    let big = json!([{ "role": "user", "content": "x".repeat(6000) }]).to_string();
    let p: Value = serde_json::from_str(
        &d.splash_prepare_history("revised departure", "default", &big)
            .unwrap(),
    )
    .unwrap();
    let hist = p["history"].as_array().unwrap();
    let total: usize = hist
        .iter()
        .map(|t| t["content"].as_str().unwrap().len())
        .sum();
    assert!(total <= 1500, "total {total}");
    // The final prompt stays under PROMPT_CAP even with maximum history.
    let huge = json!([
        { "role": "user", "content": "y".repeat(1500) },
        { "role": "assistant", "content": "z".repeat(1500) },
    ])
    .to_string();
    let p: Value = serde_json::from_str(
        &d.splash_prepare_history("revised departure", "default", &huge)
            .unwrap(),
    )
    .unwrap();
    assert!(p["messages"][1]["content"].as_str().unwrap().len() <= 12 * 1024);
    // Malformed history fails closed — nothing is sent to the engine.
    assert!(
        d.splash_prepare_history("revised departure", "default", "not json")
            .is_err()
    );
    assert!(
        d.splash_prepare_history(
            "revised departure",
            "default",
            &json!([{ "role": "system", "content": "x" }]).to_string()
        )
        .is_err()
    );
    assert!(
        d.splash_prepare_history(
            "revised departure",
            "default",
            &json!([{ "role": "user", "content": "   " }]).to_string()
        )
        .is_err()
    );
    assert!(
        d.splash_prepare_history(
            "revised departure",
            "default",
            &json!([{ "role": "user", "content": "x", "extra": 1 }]).to_string()
        )
        .is_err()
    );
    assert!(
        d.splash_prepare_history(
            "revised departure",
            "default",
            &json!({"role":"user"}).to_string()
        )
        .is_err()
    );
}

#[test]
fn commit_rejects_tampered_history_and_stale_history_plans() {
    let d = seeded();
    let h = hist_json(&[
        ("user", "When is the revised departure?"),
        ("assistant", "12 December at 09:40"),
    ]);
    let p: Value = serde_json::from_str(
        &d.splash_prepare_history("revised departure", "default", &h)
            .unwrap(),
    )
    .unwrap();
    let n = excerpt_with(&p, "12 December at 09:40");
    let good =
        json!({"status":"answered","answer":"12 December at 09:40","citations":[n],"reason":"r"})
            .to_string();
    let raw = raw_reply(MODEL_ID, "stop", Some(&good));
    // The honest history-carrying plan commits.
    let r = commit(&d, &p, &raw);
    assert_eq!(r["status"], "answered");
    // Tampered role -> rejected.
    let mut t = p.clone();
    t["history"][0]["role"] = json!("system");
    assert_eq!(commit(&d, &t, &raw)["status"], "rejected");
    // Tampered history text (no longer matching the prompt) -> rejected.
    let mut t = p.clone();
    t["history"][1]["content"] = json!("something else entirely");
    assert_eq!(commit(&d, &t, &raw)["status"], "rejected");
    // Over-cap history injected into the plan -> rejected.
    let mut t = p.clone();
    t["history"] = json!([{ "role": "user", "content": "x".repeat(2000) }]);
    assert_eq!(commit(&d, &t, &raw)["status"], "rejected");
    // Too many history messages injected -> rejected.
    let mut t = p.clone();
    t["history"] = json!(
        (0..8)
            .map(|i| json!({"role":"user","content":format!("m{i}")}))
            .collect::<Vec<_>>()
    );
    assert_eq!(commit(&d, &t, &raw)["status"], "rejected");
    // A desk mutation (review revocation) still marks the history-carrying
    // plan stale: prior turns can never bypass Desk::resolve / the epoch.
    let mut d2 = seeded();
    let p2: Value = serde_json::from_str(
        &d2.splash_prepare_history("revised departure", "default", &h)
            .unwrap(),
    )
    .unwrap();
    let id = p2["excerpts"][0]["source"].as_str().unwrap().to_string();
    d2.review(&id, false).unwrap();
    let r = commit(&d2, &p2, &raw);
    assert_eq!(r["status"], "stale");
    assert!(r["answer"].is_null());
}

#[test]
fn expand_prepare_history_sees_prior_context_but_stays_query_only() {
    let d = seeded();
    let q = "When should I bring back the borrowed bike?";
    assert!(
        d.splash_prepare(q, "default").is_err(),
        "zero-overlap question"
    );
    // No history: the plan message starts with QUESTION (existing contract).
    let p0: Value = serde_json::from_str(&d.splash_expand_prepare(q).unwrap()).unwrap();
    assert!(
        p0["messages"][1]["content"]
            .as_str()
            .unwrap()
            .starts_with(&format!("QUESTION: {q}\n"))
    );
    assert!(p0.get("history").is_none());
    // With history: the expander sees the bounded prior turn so it can
    // resolve coreference ("that") into vocabulary — but the plan still
    // carries NO excerpts and NO reviewed mail text.
    let h = hist_json(&[
        ("user", "Tell me about the Middle East trip"),
        ("assistant", "Your visa appointment is on 5 December."),
    ]);
    let p: Value = serde_json::from_str(&d.splash_expand_prepare_history(q, &h).unwrap()).unwrap();
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.contains("PRIOR CONVERSATION"), "{user}");
    assert!(user.contains("Tell me about the Middle East trip"));
    assert!(user.contains("Your visa appointment is on 5 December."));
    assert!(user.contains(&format!("QUESTION: {q}")));
    assert!(!user.contains("EXCERPTS"), "query-only: {user}");
    assert!(
        !user.contains("12 December at 09:40"),
        "no reviewed mail text in the expansion plan"
    );
    assert!(user.len() <= 12 * 1024);
    assert_eq!(p["history"].as_array().unwrap().len(), 2);
    // Malformed history fails closed.
    assert!(d.splash_expand_prepare_history(q, "{nope").is_err());
    assert!(
        d.splash_expand_prepare_history(
            q,
            &json!([{ "role": "assistant", "content": "" }]).to_string()
        )
        .is_err()
    );
    // expand_commit re-validates the plan's history strictly.
    let raw = raw_reply(
        MODEL_ID,
        "stop",
        Some(
            &json!({ "terms": ["loaner","bicycles","returned","dusk","before","closing"] })
                .to_string(),
        ),
    );
    let mut t = p.clone();
    t["history"][0]["role"] = json!("system");
    assert!(d.splash_expand_commit(&t.to_string(), &raw).is_err());
    // A valid history-carrying plan commits: the broad question falls back to
    // bounded recent-reviewed excerpts, and the answer prompt carries the
    // original question plus the prior context (marked NOT evidence).
    let prepared = d.splash_expand_commit(&p.to_string(), &raw).unwrap();
    let pr: Value = serde_json::from_str(&prepared).unwrap();
    let au = pr["messages"][1]["content"].as_str().unwrap();
    assert!(au.contains("PRIOR CONVERSATION"));
    assert!(au.contains("NOT evidence"));
    assert!(au.contains(&format!("QUESTION: {q}")));
    assert!(au.starts_with("PRIOR CONVERSATION") || au.contains("EXCERPTS"));
    let slot = au.rsplit("QUESTION: ").next().unwrap();
    assert_eq!(slot, format!("{q}\n\nReply with the JSON object only."));
    for e in pr["excerpts"].as_array().unwrap() {
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
    // ...and a verified reply against that plan still commits cleanly.
    let ex = pr["excerpts"].as_array().unwrap();
    let c = json!({"status":"answered","answer":"before dusk","citations":[ex[0]["index"]],"reason":"r"})
        .to_string();
    let r = commit(&d, &pr, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "answered");
}

#[test]
fn anaphoric_followup_routes_through_coreference_expansion_even_when_filler_words_match() {
    let mut d = seeded();
    // Add an unrelated reviewed message containing the filler words "first"
    // and "mentioned" so naive retrieval on the follow-up would be non-empty.
    let filler = "From: Noise <noise@example.test>\r\nDate: Mon, 07 Dec 2026 09:00:00 +0000\r\nMessage-ID: <filler-1@example.test>\r\nSubject: Filler note\r\n\r\nThe first point mentioned here is unrelated to any train departure.\r\n";
    d.ingest(filler.as_bytes(), false, true).unwrap();

    let h = hist_json(&[
        ("user", "What is in my vault?"),
        (
            "assistant",
            "(1) Your revised train departure to Chur from platform 4.",
        ),
    ]);
    let q = "Tell me more about the first one you mentioned";
    // Concrete follow-ups that already name domain nouns stay on direct prepare.
    assert!(
        d.splash_prepare_history(
            "Which platform do I need for that departure?",
            "default",
            &h
        )
        .is_ok()
    );
    // Pure anaphoric follow-ups decline direct prepare so the host routes through coreference expansion.
    assert!(d.splash_prepare_history(q, "default", &h).is_err());
    // Expand prepare succeeds EVEN THOUGH "first" and "mentioned" exist in filler mail.
    let plan: Value =
        serde_json::from_str(&d.splash_expand_prepare_history(q, &h).unwrap()).unwrap();
    let raw_exp = raw_reply(
        MODEL_ID,
        "stop",
        Some(&json!({ "terms": ["chur", "revised", "departure", "platform"] }).to_string()),
    );
    let prepared: Value =
        serde_json::from_str(&d.splash_expand_commit(&plan.to_string(), &raw_exp).unwrap())
            .unwrap();
    // The retrieved excerpts come from the resolved Chur departure, NOT the filler note.
    let n = excerpt_with(&prepared, "09:40");
    let ans = json!({"status":"answered","answer":"The revised departure is 09:40.","citations":[n],"reason":"ok"})
        .to_string();
    let committed = commit(&d, &prepared, &raw_reply(MODEL_ID, "stop", Some(&ans)));
    assert_eq!(committed["status"], "answered");
}

// ===== Multi-window drill-down into a focused / follow-up top source =====

fn terms_reply(terms: &[&str]) -> String {
    raw_reply(
        MODEL_ID,
        "stop",
        Some(&json!({ "terms": terms }).to_string()),
    )
}

/// A long synthetic email: one paragraph per window (each well under the window
/// cap), so the body offers several adjacent windows in document order.
fn long_note_body() -> String {
    [
        "Greetings from the consulate desk.",
        "Public diplomacy rests on three pillars: listening, advocacy and exchange programs run with local partners.",
        "The listening pillar maps how audiences receive our messages before we speak again.",
        "Advocacy then tailors the message to what those audiences value most.",
        "Exchange programs bring artists and students so relationships outlast any single campaign.",
        "Warm regards from the desk.",
    ]
    .join("\n\n")
}

fn long_note_desk(unreviewed_copy: bool) -> (Desk, String, String) {
    let mut d = Desk::new();
    let reviewed = eml(
        "Consulate <consulate@example.test>",
        "Public Diplomacy",
        "nye-reviewed@example.test",
        &long_note_body(),
    );
    let rid = {
        let v: Value = serde_json::from_str(&d.overview()).unwrap();
        let before: std::collections::BTreeSet<&str> = v["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        d.import(&reviewed, false, true).unwrap();
        let v: Value = serde_json::from_str(&d.overview()).unwrap();
        v["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .find(|id| !before.contains(id))
            .unwrap()
            .to_string()
    };
    let mut unreviewed_id = String::new();
    if unreviewed_copy {
        let copy = eml(
            "Consulate <consulate@example.test>",
            "Public Diplomacy",
            "nye-unreviewed@example.test",
            &long_note_body(),
        );
        let v: Value = serde_json::from_str(&d.overview()).unwrap();
        let before: std::collections::BTreeSet<&str> = v["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .collect();
        d.import(&copy, false, false).unwrap();
        let v: Value = serde_json::from_str(&d.overview()).unwrap();
        unreviewed_id = v["sources"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["id"].as_str().unwrap())
            .find(|id| !before.contains(id))
            .unwrap()
            .to_string();
    }
    // A reviewed distractor so the desk is not single-source.
    d.import(
        &eml(
            "Desk <desk@example.test>",
            "Notice",
            "locker@example.test",
            "Your locker is upstairs.",
        ),
        false,
        true,
    )
    .unwrap();
    (d, rid, unreviewed_id)
}

#[test]
fn focused_single_email_query_drills_into_multiple_windows_of_the_top_source() {
    let (d, rid, _) = long_note_desk(false);
    // A focused query whose terms live in exactly one paragraph of one reviewed email.
    let p = prepare(&d, "public diplomacy pillars");
    let ex = p["excerpts"].as_array().unwrap();
    // The top window plus up to 2 continuation windows, all from that email.
    assert!(
        (2..=3).contains(&ex.len()),
        "expected 2-3 drilled windows, got {}",
        ex.len()
    );
    let sources: std::collections::BTreeSet<&str> =
        ex.iter().map(|e| e["source"].as_str().unwrap()).collect();
    assert_eq!(sources.len(), 1, "all windows from the top source");
    assert_eq!(sources.iter().next().unwrap(), &rid);
    // Distinct, non-overlapping, valid locators, all resolving via Desk::resolve
    // against the current reviewed source.
    let mut spans: Vec<(usize, usize)> = Vec::new();
    for e in ex {
        let (s, en) = (
            e["start"].as_u64().unwrap() as usize,
            e["end"].as_u64().unwrap() as usize,
        );
        assert!(s < en && en - s <= 1024);
        assert!(!spans.iter().any(|&(a, b)| s < b && a < en), "overlap");
        spans.push((s, en));
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["span"]["text"], e["text"]);
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
    // Bounds: excerpt cap and prompt cap both hold.
    assert!(ex.len() <= 6);
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.len() <= 12 * 1024, "prompt cap");
    // The drilled windows are the paragraphs around the matched one (substance of
    // the email, not just the single matched slice).
    let joined = ex
        .iter()
        .map(|e| e["text"].as_str().unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(joined.contains("listening pillar maps"));
    assert!(joined.contains("Advocacy then tailors"));
    // commit() re-derives the exact same list: an honest reply verifies, a
    // tampered excerpt is rejected.
    let c = json!({"status":"answered","answer":"Three pillars: listening, advocacy and exchange.","citations":[1,2,3],"reason":"r"}).to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "answered");
    let mut t = p.clone();
    t["excerpts"][1]["text"] = json!("Fabricated continuation.");
    let r = commit(&d, &t, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
}

#[test]
fn anaphoric_followup_drills_into_the_resolved_email_with_valid_locators() {
    let (d, rid, _) = long_note_desk(false);
    let h = hist_json(&[
        ("user", "What did the consulate write about diplomacy?"),
        (
            "assistant",
            "The note describes the three pillars of public diplomacy.",
        ),
    ]);
    let q = "Tell me more about the first one you mentioned";
    // Direct prepare refuses the pure anaphoric follow-up (coreference expansion).
    assert!(d.splash_prepare_history(q, "default", &h).is_err());
    let plan = d.splash_expand_prepare_history(q, &h).unwrap();
    let prepared = d
        .splash_expand_commit(&plan, &terms_reply(&["diplomacy", "pillars"]))
        .unwrap();
    let p: Value = serde_json::from_str(&prepared).unwrap();
    assert_eq!(p["question"], q);
    let ex = p["excerpts"].as_array().unwrap();
    assert!(
        (2..=3).contains(&ex.len()),
        "follow-up drills to 2-3 windows, got {}",
        ex.len()
    );
    assert!(ex.len() <= 6, "MAX_EXCERPTS");
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.len() <= 12 * 1024, "PROMPT_CAP");
    assert!(user.contains("PRIOR CONVERSATION"));
    for e in ex {
        assert_eq!(e["source"].as_str().unwrap(), rid);
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["span"]["text"], e["text"]);
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
    let starts: std::collections::BTreeSet<u64> =
        ex.iter().map(|e| e["start"].as_u64().unwrap()).collect();
    assert_eq!(starts.len(), ex.len(), "distinct windows");
    // The full answer path commits against the drilled plan, and a tampered
    // drilled window is rejected by the deterministic re-derivation.
    let c = json!({"status":"answered","answer":"Listening, advocacy and exchange.","citations":[1,2],"reason":"r"}).to_string();
    let r = commit(&d, &p, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "answered");
    let mut t = p.clone();
    t["excerpts"][2]["start"] = json!(0);
    let r = commit(&d, &t, &raw_reply(MODEL_ID, "stop", Some(&c)));
    assert_eq!(r["status"], "rejected");
}

#[test]
fn drill_down_never_includes_unreviewed_mail() {
    let (d, rid, unreviewed_id) = long_note_desk(true);
    assert!(!unreviewed_id.is_empty());
    // The same body exists reviewed AND unreviewed: only the reviewed copy may
    // ever become evidence, before or after drill-down.
    let p = prepare(&d, "public diplomacy pillars");
    for e in p["excerpts"].as_array().unwrap() {
        assert_ne!(e["source"].as_str().unwrap(), unreviewed_id);
        assert_eq!(e["source"].as_str().unwrap(), rid);
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
    // The follow-up/expansion path is equally clean.
    let h = hist_json(&[
        ("user", "Anything about diplomacy in my vault?"),
        ("assistant", "Yes, the consulate note on public diplomacy."),
    ]);
    let q = "Tell me more about it";
    let plan = d.splash_expand_prepare_history(q, &h).unwrap();
    let prepared = d
        .splash_expand_commit(&plan, &terms_reply(&["diplomacy", "pillars"]))
        .unwrap();
    let p: Value = serde_json::from_str(&prepared).unwrap();
    let ex = p["excerpts"].as_array().unwrap();
    assert!(!ex.is_empty());
    for e in ex {
        assert_ne!(e["source"].as_str().unwrap(), unreviewed_id);
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let resolved: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(resolved["meta"]["reviewed"], true);
    }
}

#[test]
fn drill_down_respects_max_excerpts_when_retrieval_is_already_full() {
    // Two long reviewed emails whose windows all match the query terms: retrieval
    // fills the whole MAX_EXCERPTS budget, so drill-down must not add (or
    // exceed) anything.
    let mut d = Desk::new();
    for mid in ["multi-a@example.test", "multi-b@example.test"] {
        d.import(
            &eml(
                "Desk <desk@example.test>",
                "Report",
                mid,
                &[
                    "Quarterly report alpha segment on diplomacy and exchange.",
                    "Segment beta continues the diplomacy discussion.",
                    "Segment gamma covers exchange programs.",
                    "Segment delta adds listening notes.",
                    "Segment epsilon closes the report.",
                ]
                .join("\n\n"),
            ),
            false,
            true,
        )
        .unwrap();
    }
    let p = prepare(&d, "diplomacy exchange report segment");
    let ex = p["excerpts"].as_array().unwrap();
    assert!(ex.len() <= 6, "MAX_EXCERPTS holds: {}", ex.len());
    let user = p["messages"][1]["content"].as_str().unwrap();
    assert!(user.len() <= 12 * 1024, "PROMPT_CAP holds");
    for e in ex {
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        assert!(d.resolve(&loc).is_ok());
    }
    // And the drilled top source never exceeds 3 windows when there is budget: a
    // single-source shallow retrieval is capped at MAX_TOP_SOURCE_WINDOWS.
    let (d2, rid2, _) = long_note_desk(false);
    let p2 = prepare(&d2, "public diplomacy pillars");
    let from_top = p2["excerpts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["source"].as_str().unwrap() == rid2)
        .count();
    assert!(from_top <= 3, "at most 3 windows from the top source");
}
