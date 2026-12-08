//! Rust-owned incremental multimodal evidence index + hybrid search slice.
//! All data is synthetic (generated mail and generated records). The only
//! encoder is the test-only token-hash stand-in in `mm_synth/`, submitted
//! through the external `submit_vector` admission path exactly like a real
//! on-device EmbeddingGemma2 job would be; the product itself never encodes
//! and searches lexical/graph only until an adapter registers a model space.
mod mm_synth;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use vestrum_core::mm_index::{INDEX_SCHEMA_VERSION, STRUCTURAL_BUDGET};
use vestrum_core::{Desk, PROJECTION_VERSION};

const BASE: &[u8] = include_bytes!("../../fixtures/mail/rail-booking.eml");
const UPDATE: &[u8] = include_bytes!("../../fixtures/mail/rail-update.eml");

fn mail(mid: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: Desk <desk@example.test>\nMessage-ID: <{mid}@example.test>\nSubject: {subject}\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    )
    .into_bytes()
}

fn hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn status(d: &mut Desk) -> Value {
    serde_json::from_str(&d.mm_operate(r#"{"op":"status"}"#).unwrap()).unwrap()
}

/// Product search path (`mm_search`): no query vector, so lexical + graph.
fn search(d: &mut Desk, q: &str, k: u32) -> Vec<Value> {
    serde_json::from_str(&d.mm_search(q, k)).unwrap()
}

/// Adapter `search` op, optionally with an externally computed query vector.
fn search_op(d: &mut Desk, q: &str, k: usize, qv: Option<&Value>) -> Result<Vec<Value>, String> {
    let mut op = json!({"op": "search", "query": q, "k": k});
    if let Some(v) = qv {
        op["query_vector"] = v.clone();
    }
    operate(d, &op).map(|v| v.as_array().unwrap().clone())
}

fn operate(d: &mut Desk, op: &Value) -> Result<Value, String> {
    d.mm_operate(&op.to_string())
        .map(|s| serde_json::from_str(&s).unwrap())
}

fn upsert(d: &mut Desk, record: Value) -> Result<Value, String> {
    operate(d, &json!({"op": "upsert", "record": record}))
}

fn rec_a(
    owner: &str,
    local: &str,
    blob: &str,
    modality: &str,
    span: Value,
    text: &str,
    anchors: Value,
) -> Value {
    json!({
        "schema": INDEX_SCHEMA_VERSION,
        "occurrence": format!("{owner}/{local}"),
        "owner": owner,
        "blob": blob,
        "modality": modality,
        "projection": {"version": PROJECTION_VERSION, "source": blob, "part": "none", "digest": hex(text.as_bytes())},
        "span": span,
        "text": text,
        "anchors": anchors,
    })
}

/// A synthetic multimodal record for `owner`/`local`, with `blob` as the
/// shared content digest and `text` as the projection digest stand-in.
fn rec(
    owner: &str,
    local: &str,
    blob: &str,
    modality: &str,
    span: Value,
    text: &str,
    reference: &str,
) -> Value {
    rec_a(
        owner,
        local,
        blob,
        modality,
        span,
        text,
        json!({"reference": reference, "message_id": "", "parent": ""}),
    )
}

fn utf8_span(start: usize, end: usize) -> Value {
    json!({"kind": "utf8", "start": start, "end": end})
}

fn find_id(d: &Desk, subject: &str) -> String {
    d.snapshot()["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["subject"] == subject)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}

fn space_state(d: &mut Desk) -> (String, u32, usize, String) {
    let st = status(d);
    let s = &st["space"];
    assert!(s.is_object(), "a model space must be registered here");
    (
        s["space_digest"].as_str().unwrap().to_string(),
        s["version"].as_u64().unwrap() as u32,
        s["dim"].as_u64().unwrap() as usize,
        s["name"].as_str().unwrap().to_string(),
    )
}

fn register(d: &mut Desk, sp: Value) -> Result<String, String> {
    operate(d, &json!({"op": "register_space", "space": sp}))
        .map(|o| o["space_digest"].as_str().unwrap().to_string())
}

/// Drain the pending external job queue through the real admission path,
/// encoding each job's original text with the test-only stand-in (exactly
/// what an external EmbeddingGemma2 host would do). Returns the number of
/// admitted completions.
fn pump(d: &mut Desk) -> usize {
    let (sd, mv, dim, name) = space_state(d);
    let mut n = 0;
    loop {
        let jobs = operate(d, &json!({"op": "pending_jobs", "limit": 4096})).unwrap()["jobs"]
            .as_array()
            .unwrap()
            .clone();
        if jobs.is_empty() {
            break;
        }
        for job in &jobs {
            let vals = mm_synth::encode(job["text"].as_str().unwrap(), dim);
            let payload = mm_synth::doc_payload(
                &name,
                &sd,
                &vals,
                job["original_digest"].as_str().unwrap(),
                job["epoch"].as_u64().unwrap(),
                job["projection_digest"].as_str().unwrap(),
                mv,
            );
            let out = operate(d, &mm_synth::submit_op(job, &payload)).unwrap();
            assert_eq!(out["state"], json!("admitted"), "submission: {out}");
            n += 1;
        }
    }
    n
}

/// An externally computed query vector for the currently registered space.
fn qvec(d: &mut Desk, q: &str) -> Value {
    let (sd, mv, dim, name) = space_state(d);
    mm_synth::query_vector(&name, &sd, &mm_synth::encode(q, dim), mv)
}

fn pending_jobs(d: &mut Desk) -> Vec<Value> {
    operate(d, &json!({"op": "pending_jobs", "limit": 4096})).unwrap()["jobs"]
        .as_array()
        .unwrap()
        .clone()
}

/// The `schema` op publishes the versioned adapter contract, and every
/// operation/record is strict: unknown ops, unknown fields, bad schema
/// versions, malformed JSON, reserved owners and slash-bearing owners or
/// local ids all fail closed.
#[test]
fn schema_op_is_versioned_and_operations_are_strict() {
    let mut d = Desk::new();
    let schema = operate(&mut d, &json!({"op": "schema"})).unwrap();
    assert_eq!(schema["version"], json!(INDEX_SCHEMA_VERSION));
    assert_eq!(
        schema["$id"],
        json!("https://vestrum.local/schemas/mm-index/v2.json")
    );
    assert!(schema["definitions"]["record"].is_object());
    assert!(schema["definitions"]["typedSpan"]["oneOf"].is_array());
    assert!(schema["definitions"]["modelSpace"].is_object());
    assert!(schema["definitions"]["vectorPayload"].is_object());
    assert!(schema["definitions"]["queryVector"].is_object());
    assert_eq!(
        schema["properties"]["op"]["enum"],
        json!([
            "status",
            "schema",
            "upsert",
            "revoke",
            "unrevoke",
            "delete",
            "register_space",
            "submit_vector",
            "pending_jobs",
            "search"
        ])
    );

    let st = status(&mut d);
    assert_eq!(st["schema"], json!(INDEX_SCHEMA_VERSION));
    assert_eq!(st["epoch"], json!(0));
    assert_eq!(st["space"], Value::Null, "no model space by default");
    assert!(st["fusion"]["structural_budget"] == json!(STRUCTURAL_BUDGET));

    assert!(
        operate(&mut d, &json!({"op": "merge", "a": "x"}))
            .unwrap_err()
            .contains("Unknown op")
    );
    // The old internal-encoder ops are gone from the contract.
    assert!(operate(&mut d, &json!({"op": "set_encoder", "profile": {}})).is_err());
    assert!(operate(&mut d, &json!({"op": "process_jobs"})).is_err());
    assert!(
        operate(&mut d, &json!({"op": "status", "extra": 1}))
            .unwrap_err()
            .contains("Unknown field")
    );
    assert!(
        d.mm_operate("{not json")
            .unwrap_err()
            .contains("Invalid operation JSON")
    );
    assert!(operate(&mut d, &json!({"op": "search"})).is_err());
    assert!(operate(&mut d, &json!({"op": "upsert", "record": {"op": 1}})).is_err());

    // Record-level strictness.
    let base = rec(
        "lab",
        "x",
        &hex(b"blob-x"),
        "text",
        utf8_span(0, 5),
        "hello world",
        "",
    );
    let mut r = base.clone();
    r["surprise"] = json!(1);
    assert!(upsert(&mut d, r).unwrap_err().contains("unknown field"));
    let mut v = base.clone();
    v["schema"] = json!(99);
    assert!(
        upsert(&mut d, v)
            .unwrap_err()
            .contains("Unsupported record schema version")
    );
    let mut o = base.clone();
    o["occurrence"] = json!("other/x"); // not '{owner}/...'
    assert!(upsert(&mut d, o).is_err());
    // The desk owner is reserved for Desk-derived records.
    let mut dk = base.clone();
    dk["owner"] = json!("desk");
    dk["occurrence"] = json!("desk/x");
    assert!(upsert(&mut d, dk).unwrap_err().contains("reserved"));
    // Overlapping owner ids cannot collide into one occurrence.
    let mut sl = base.clone();
    sl["owner"] = json!("a/b");
    sl["occurrence"] = json!("a/b/x");
    assert!(
        upsert(&mut d, sl)
            .unwrap_err()
            .contains("must not contain '/'")
    );
    let mut sl2 = base.clone();
    sl2["owner"] = json!("a");
    sl2["occurrence"] = json!("a/b/x");
    assert!(
        upsert(&mut d, sl2)
            .unwrap_err()
            .contains("single path segments")
    );
    // Op-level occurrence references need a single '/' too.
    assert!(
        operate(&mut d, &json!({"op": "revoke", "occurrence": "a/b/c"}))
            .unwrap_err()
            .contains("single '/'")
    );
    let mut b = base;
    b["blob"] = json!("not-hex");
    assert!(upsert(&mut d, b).unwrap_err().contains("SHA-256"));
}

/// Product without an adapter: `mm_search` is lexical + bounded graph
/// only — never a token-hash dense channel — and no model space exists.
/// Once an adapter registers a space and submits real external vectors,
/// the dense channel appears.
#[test]
fn product_without_adapter_is_lexical_and_graph_only() {
    let mut d = Desk::new();
    d.import(BASE, false, true).unwrap();
    d.import(UPDATE, false, true).unwrap();

    let st = status(&mut d);
    assert_eq!(st["space"], Value::Null);
    assert!(st["items"].as_u64().unwrap() > 0);

    let hits = search(&mut d, "revised departure 09:40", 8);
    assert!(!hits.is_empty());
    for h in &hits {
        let chans = h["channels"].as_array().unwrap();
        assert!(
            chans.iter().all(|c| c == "lexical" || c == "structural"),
            "no dense channel without an adapter: {chans:?}"
        );
        assert_eq!(h["similarity"], Value::Null);
        assert_eq!(h["role"], json!("candidate"));
    }

    // An adapter registers a model space and drains the external job queue;
    // only then does the dense channel exist, and it uses real admitted
    // vectors compared against an admitted query vector.
    let sd = register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    assert_eq!(
        sd,
        mm_synth::space_digest(&mm_synth::space(1, mm_synth::SYNTH_DIM, &[]))
    );
    assert_eq!(
        pump(&mut d),
        status(&mut d)["items"].as_u64().unwrap() as usize
    );
    let st = status(&mut d);
    assert_eq!(
        st["vectors"].as_u64().unwrap(),
        st["items"].as_u64().unwrap()
    );
    assert_eq!(st["pending"], json!(0));

    let qv = qvec(&mut d, "revised departure 09:40");
    let hits = search_op(&mut d, "revised departure 09:40", 8, Some(&qv)).unwrap();
    assert!(!hits.is_empty());
    let h = hits
        .iter()
        .find(|h| {
            h["channels"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c == "dense")
        })
        .expect("dense hit after adapter registration");
    assert!(h["similarity"].as_f64().unwrap() > 0.0);
}

/// Mail ingestion feeds the index; a search hit carries a `desk_locator`
/// that resolves through the existing fail-closed reader path to the exact
/// original. An adapter record may not borrow desk evidence even when it
/// reuses a real source's blob digest.
#[test]
fn ingestion_feeds_index_and_hits_resolve_to_originals() {
    let mut d = Desk::new();
    d.import(BASE, false, true).unwrap();
    d.import(UPDATE, false, true).unwrap();
    let update_id = find_id(&d, "A new departure for Chur");
    let st = status(&mut d);
    assert!(st["items"].as_u64().unwrap() > 0);
    assert!(st["epoch"].as_u64().unwrap() > 0);

    let hits = search(&mut d, "revised departure 09:40", 8);
    assert!(!hits.is_empty());
    let h = hits
        .iter()
        .find(|h| {
            h["channels"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c == "lexical")
        })
        .expect("lexical hit");
    assert_eq!(h["role"], json!("candidate"));
    assert!(h["desk_locator"].is_object());
    // Hits expose their exact structural anchors for audit.
    assert!(h["anchors"].is_object());
    let resolved: Value =
        serde_json::from_str(&d.resolve(&h["desk_locator"].to_string()).unwrap()).unwrap();
    assert!(
        resolved["span"]["text"]
            .as_str()
            .unwrap()
            .contains("revised departure")
    );

    // An adapter record reusing the update's blob digest under its own
    // owner is self-contained: it must NOT carry a desk_locator.
    let borrow = rec(
        "lab",
        "borrow",
        &update_id,
        "text",
        utf8_span(0, 20),
        "revised departure 09:40 appears here",
        "ALP-204",
    );
    upsert(&mut d, borrow).unwrap();
    let hits = search(&mut d, "revised departure 09:40", 16);
    let borrowed = hits
        .iter()
        .find(|h| h["owner"] == "lab")
        .expect("adapter record is searchable");
    assert!(
        borrowed.get("desk_locator").is_none(),
        "a caller-provided record never borrows desk evidence"
    );

    // The reply edge (In-Reply-To) plus shared reference ALP-204 makes the
    // booking's windows structurally reachable from the update's hit.
    let hits = search(&mut d, "platform 11", 32);
    let structural: Vec<&Value> = hits
        .iter()
        .filter(|h| {
            h["channels"]
                .as_array()
                .unwrap()
                .contains(&json!("structural"))
        })
        .collect();
    assert!(
        !structural.is_empty(),
        "reply/reference edge should admit the booking"
    );
    for s in structural {
        let r: Value =
            serde_json::from_str(&d.resolve(&s["desk_locator"].to_string()).unwrap()).unwrap();
        assert!(r["meta"]["reviewed"] == true);
    }

    // With an adapter space + vectors, the dense channel also admits hits.
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    pump(&mut d);
    let qv = qvec(&mut d, "revised departure 09:40");
    let hits = search_op(&mut d, "revised departure 09:40", 8, Some(&qv)).unwrap();
    assert!(
        hits.iter()
            .any(|h| h["channels"].as_array().unwrap().contains(&json!("dense")))
    );
}

/// Identical re-import and identical re-upsert are strict no-ops: no epoch
/// bump, no new pending jobs, unchanged status. External job submissions
/// are idempotent per digest+epoch stamp.
#[test]
fn reimport_and_duplicate_upsert_are_idempotent() {
    let mut d = Desk::new();
    let raw = mail("idem1", "Idem note", "The idempotent needle is here.\n");
    assert_eq!(d.import(&raw, false, true), Ok(1));
    let before = status(&mut d);
    assert!(before["pending"].as_u64().unwrap() > 0);

    assert_eq!(d.import(&raw, false, true), Ok(0));
    let after = status(&mut d);
    assert_eq!(before, after);

    let r = rec(
        "lab",
        "doc",
        &hex(b"blob"),
        "text",
        utf8_span(0, 11),
        "hello world",
        "",
    );
    assert_eq!(
        upsert(&mut d, r.clone()).unwrap()["outcome"],
        json!("changed")
    );
    let e1 = status(&mut d)["epoch"].clone();
    assert_eq!(upsert(&mut d, r).unwrap()["outcome"], json!("unchanged"));
    assert_eq!(status(&mut d)["epoch"], e1);

    // The external job queue lists exactly the new item once.
    let jobs = pending_jobs(&mut d);
    let lab_jobs: Vec<&Value> = jobs.iter().filter(|j| j["owner"] == "lab").collect();
    assert_eq!(lab_jobs.len(), 1);
    assert_eq!(lab_jobs[0]["state"], Value::Null); // listing, not execution
    assert!(lab_jobs[0]["text"].as_str().unwrap() == "hello world");

    // Admit it through the external path; the queue drains and stays drained.
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    assert!(pump(&mut d) >= 1);
    assert!(pending_jobs(&mut d).iter().all(|j| j["owner"] != "lab"));
    let e2 = status(&mut d)["epoch"].clone();
    let jobs = operate(&mut d, &json!({"op": "pending_jobs"})).unwrap();
    assert_eq!(jobs["jobs"].as_array().unwrap().len(), 0);
    assert_eq!(status(&mut d)["epoch"], e2);
}

/// The index grows incrementally: importing a second source leaves the
/// first source's items at their original indexed epochs.
#[test]
fn index_grows_incrementally_per_import() {
    let mut d = Desk::new();
    d.import(
        &mail("incA", "Alpha incremental", "Alpha harbor needle.\n"),
        false,
        true,
    )
    .unwrap();
    let id_a = find_id(&d, "Alpha incremental");
    let a_epochs: Vec<u64> = status(&mut d)["items_sample"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["occurrence"] == format!("desk/{id_a}"))
        .map(|i| i["indexed_epoch"].as_u64().unwrap())
        .collect();
    assert!(!a_epochs.is_empty());

    d.import(
        &mail("incB", "Beta incremental", "Beta harbor needle.\n"),
        false,
        true,
    )
    .unwrap();
    let id_b = find_id(&d, "Beta incremental");
    let st = status(&mut d);
    let b_epoch = st["items_sample"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["occurrence"] == format!("desk/{id_b}"))
        .unwrap()["indexed_epoch"]
        .as_u64()
        .unwrap();
    // A's items kept their epochs; every B item is newer.
    for e in &a_epochs {
        assert!(*e < b_epoch);
    }
    let a_now: Vec<u64> = st["items_sample"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["occurrence"] == format!("desk/{id_a}"))
        .map(|i| i["indexed_epoch"].as_u64().unwrap())
        .collect();
    assert_eq!(a_epochs, a_now);
}

/// Review exclusion revokes the occurrence (search and passage retrieval
/// both fail closed), re-review restores it, and removal deletes it.
#[test]
fn revocation_and_deletion_fail_closed() {
    let mut d = Desk::new();
    let raw = mail(
        "life2",
        "Lifecycle note",
        "The lifecycle harbor needle is here.\n",
    );
    d.import(&raw, false, true).unwrap();
    let id = find_id(&d, "Lifecycle note");
    let hits = search(&mut d, "lifecycle harbor needle", 8);
    assert_eq!(hits.len(), 1);
    let loc = hits[0]["desk_locator"].clone();
    assert!(d.resolve(&loc.to_string()).is_ok());

    d.review(&id, false).unwrap();
    assert!(search(&mut d, "lifecycle harbor needle", 8).is_empty());
    assert_eq!(d.passages("lifecycle harbor needle"), "[]");
    assert!(d.resolve(&loc.to_string()).is_err());
    let st = status(&mut d);
    assert_eq!(st["revoked"].as_u64().unwrap(), 1);
    assert_eq!(st["active"].as_u64().unwrap(), 0);
    assert_eq!(st["revoked_occurrences"], json!([format!("desk/{id}")]));

    // Canonical user reauthorization lifts the revocation.
    d.review(&id, true).unwrap();
    assert_eq!(search(&mut d, "lifecycle harbor needle", 8).len(), 1);
    assert!(d.resolve(&loc.to_string()).is_ok());
    assert_eq!(status(&mut d)["revoked_occurrences"], json!([]));

    d.remove(&id);
    assert!(search(&mut d, "lifecycle harbor needle", 8).is_empty());
    assert!(
        d.resolve(&loc.to_string())
            .unwrap_err()
            .contains("no longer exists")
    );
    let st = status(&mut d);
    assert_eq!(st["items"].as_u64().unwrap(), 0);
    assert_eq!(st["df_terms"].as_u64().unwrap(), 0);
}

/// RELEASE BLOCKER (reproduced on 0f189c4): upsert span "yellow ink",
/// revoke the occurrence, search returns none, upsert a new span "orchid"
/// on the same occurrence — mm_search used to return it. Fixed at the
/// occurrence authority boundary: revocation is occurrence-level, so the
/// new span is born revoked. Covers revoke-before-first-item, deletion and
/// stale completions; only an explicit unrevoke (canonical user
/// reauthorization) restores visibility.
#[test]
fn revoked_occurrence_cannot_be_resurrected_by_upsert() {
    let mut d = Desk::new();
    let blob = hex(b"case-blob");
    upsert(
        &mut d,
        rec(
            "lab",
            "case",
            &blob,
            "text",
            utf8_span(0, 9),
            "yellow ink",
            "",
        ),
    )
    .unwrap();
    assert_eq!(search(&mut d, "yellow ink", 8).len(), 1);

    // Revoke the occurrence: search fails closed.
    let out = operate(&mut d, &json!({"op": "revoke", "occurrence": "lab/case"})).unwrap();
    assert_eq!(out["revoked"], json!(1));
    assert!(search(&mut d, "yellow ink", 8).is_empty());
    assert_eq!(status(&mut d)["revoked_occurrences"], json!(["lab/case"]));

    // THE BLOCKER: upsert a new span on the same revoked occurrence.
    upsert(
        &mut d,
        rec(
            "lab",
            "case",
            &blob,
            "text",
            utf8_span(100, 106),
            "orchid",
            "",
        ),
    )
    .unwrap();
    assert!(
        search(&mut d, "orchid", 8).is_empty(),
        "BLOCKER: a new span on a revoked occurrence must not be searchable"
    );
    let st = status(&mut d);
    assert_eq!(st["items"].as_u64().unwrap(), 2);
    assert_eq!(st["revoked"].as_u64().unwrap(), 2);
    assert_eq!(st["active"].as_u64().unwrap(), 0);

    // No vector is admitted for a revoked occurrence either.
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    assert!(
        pending_jobs(&mut d).is_empty(),
        "revoked occurrences expose no external jobs"
    );
    let ghost = json!({
        "op": "submit_vector",
        "occurrence": "lab/case",
        "owner": "lab",
        "projection_digest": hex(b"yellow ink"),
        "span": utf8_span(0, 9),
        "vector": mm_synth::doc_payload(
            mm_synth::SYNTH_NAME,
            &space_state(&mut d).0,
            &mm_synth::encode("yellow ink", mm_synth::SYNTH_DIM),
            status(&mut d)["items_sample"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["occurrence"] == "lab/case")
                .unwrap()["digest"]
                .as_str()
                .unwrap(),
            1,
            &hex(b"yellow ink"),
            1,
        ),
    });
    assert!(
        operate(&mut d, &ghost).unwrap_err().contains("revoked"),
        "no vector admission for a revoked occurrence"
    );

    // Canonical reauthorization (unrevoke) restores every span.
    let out = operate(&mut d, &json!({"op": "unrevoke", "occurrence": "lab/case"})).unwrap();
    assert_eq!(out["unrevoked"], json!(2));
    assert_eq!(search(&mut d, "yellow ink", 8).len(), 1);
    assert_eq!(search(&mut d, "orchid", 8).len(), 1);

    // Revoke again, then delete: deletion does NOT lift the revocation, and
    // a later upsert on the deleted occurrence stays revoked.
    operate(&mut d, &json!({"op": "revoke", "occurrence": "lab/case"})).unwrap();
    let out = operate(&mut d, &json!({"op": "delete", "occurrence": "lab/case"})).unwrap();
    assert_eq!(out["deleted"], json!(2));
    assert!(search(&mut d, "yellow ink", 8).is_empty());
    assert_eq!(status(&mut d)["revoked_occurrences"], json!(["lab/case"]));
    upsert(
        &mut d,
        rec(
            "lab",
            "case",
            &blob,
            "text",
            utf8_span(200, 206),
            "violet",
            "",
        ),
    )
    .unwrap();
    assert!(
        search(&mut d, "violet", 8).is_empty(),
        "deletion must not resurrect a revoked occurrence via upsert"
    );

    // Revoke-before-first-item: the registry holds the occurrence even with
    // no items yet.
    let out = operate(&mut d, &json!({"op": "revoke", "occurrence": "lab/ghost"})).unwrap();
    assert_eq!(out["revoked"], json!(0), "no items yet");
    assert_eq!(
        status(&mut d)["revoked_occurrences"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    upsert(
        &mut d,
        rec(
            "lab",
            "ghost",
            &blob,
            "text",
            utf8_span(0, 6),
            "phantom",
            "",
        ),
    )
    .unwrap();
    assert!(
        search(&mut d, "phantom", 8).is_empty(),
        "revoke-before-first-item must hold for later upserts"
    );
    operate(
        &mut d,
        &json!({"op": "unrevoke", "occurrence": "lab/ghost"}),
    )
    .unwrap();
    assert_eq!(search(&mut d, "phantom", 8).len(), 1);
}

/// Reordered / delayed external completions: a completion is admitted only
/// when its original digest AND epoch match the current committed record
/// version; a superseded or reordered stale completion fails closed.
#[test]
fn reordered_delayed_completions_are_admitted_only_for_current_original() {
    let mut d = Desk::new();
    let blob = hex(b"reorder");
    let r1 = rec(
        "lab",
        "a",
        &blob,
        "text",
        utf8_span(0, 18),
        "alpha version one",
        "",
    );
    upsert(&mut d, r1.clone()).unwrap();
    let job1 = pending_jobs(&mut d)
        .into_iter()
        .find(|j| j["occurrence"] == "lab/a")
        .unwrap();
    let d1 = job1["original_digest"].as_str().unwrap().to_string();
    let e1 = job1["epoch"].as_u64().unwrap();

    // A second upsert of the SAME item (same projection digest and span,
    // so same item key) supersedes the first job with a new digest/epoch.
    let mut r2 = r1.clone();
    r2["text"] = json!("alpha version two");
    upsert(&mut d, r2).unwrap();
    let job2 = pending_jobs(&mut d)
        .into_iter()
        .find(|j| j["occurrence"] == "lab/a")
        .unwrap();
    let d2 = job2["original_digest"].as_str().unwrap().to_string();
    let e2 = job2["epoch"].as_u64().unwrap();
    assert_ne!(d1, d2);
    assert!(e2 > e1);

    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    let (sd, mv, dim, _name) = space_state(&mut d);

    // The stale (v1) completion arrives late: rejected.
    let stale = mm_synth::submit_op(
        &job1,
        &mm_synth::doc_payload(
            mm_synth::SYNTH_NAME,
            &sd,
            &mm_synth::encode("alpha version one", dim),
            &d1,
            e1,
            job1["projection_digest"].as_str().unwrap(),
            mv,
        ),
    );
    let err = operate(&mut d, &stale).unwrap_err();
    assert!(
        err.contains("Stale completion"),
        "stale digest must be rejected: {err}"
    );
    // A completion stamped with the right digest but the old epoch: rejected.
    let wrong_epoch = mm_synth::submit_op(
        &job2,
        &mm_synth::doc_payload(
            mm_synth::SYNTH_NAME,
            &sd,
            &mm_synth::encode("alpha version two", dim),
            &d2,
            e1,
            job2["projection_digest"].as_str().unwrap(),
            mv,
        ),
    );
    assert!(operate(&mut d, &wrong_epoch).unwrap_err().contains("epoch"));
    // The current completion: admitted.
    let cur = mm_synth::submit_op(
        &job2,
        &mm_synth::doc_payload(
            mm_synth::SYNTH_NAME,
            &sd,
            &mm_synth::encode("alpha version two", dim),
            &d2,
            e2,
            job2["projection_digest"].as_str().unwrap(),
            mv,
        ),
    );
    let out = operate(&mut d, &cur).unwrap();
    assert_eq!(out["state"], json!("admitted"));
    assert_eq!(out["epoch"], json!(e2));
    let st = status(&mut d);
    let item = st["items_sample"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["occurrence"] == "lab/a")
        .unwrap();
    assert_eq!(item["vector_epoch"], json!(e2));
    assert_eq!(item["vector_role"], json!("document"));

    // Two items whose delayed completions arrive in reverse order are both
    // admitted against their own originals.
    let rb = rec(
        "lab",
        "b",
        &hex(b"reorder-b"),
        "text",
        utf8_span(0, 10),
        "beta marker",
        "",
    );
    upsert(&mut d, rb).unwrap();
    let jobs = pending_jobs(&mut d);
    let mut rev = jobs.clone();
    rev.reverse();
    for job in &rev {
        let vals = mm_synth::encode(job["text"].as_str().unwrap(), dim);
        let payload = mm_synth::doc_payload(
            mm_synth::SYNTH_NAME,
            &sd,
            &vals,
            job["original_digest"].as_str().unwrap(),
            job["epoch"].as_u64().unwrap(),
            job["projection_digest"].as_str().unwrap(),
            mv,
        );
        let out = operate(&mut d, &mm_synth::submit_op(job, &payload)).unwrap();
        assert_eq!(out["state"], json!("admitted"));
    }
    assert_eq!(pending_jobs(&mut d).len(), 0);
    let qv = qvec(&mut d, "alpha beta marker");
    let hits = search_op(&mut d, "alpha beta marker", 8, Some(&qv)).unwrap();
    let owners: Vec<&str> = hits.iter().map(|h| h["key"].as_str().unwrap()).collect();
    assert!(owners.iter().any(|k| k.contains("lab/a")));
    assert!(owners.iter().any(|k| k.contains("lab/b")));
}

/// Model space changes: a compatible space keeps every stored embedding
/// verbatim; an incompatible space invalidates all vectors and re-queues
/// every item; submissions and query vectors from an incompatible space
/// fail closed.
#[test]
fn space_changes_keep_compatible_and_reject_incompatible() {
    let mut d = Desk::new();
    d.import(BASE, false, true).unwrap();
    let sd1 = register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    assert_eq!(
        pump(&mut d),
        status(&mut d)["items"].as_u64().unwrap() as usize
    );
    let qv_before = qvec(&mut d, "departure 08:15");
    let before = search_op(&mut d, "departure 08:15", 8, Some(&qv_before)).unwrap();
    let st = status(&mut d);
    assert_eq!(
        st["vectors"].as_u64().unwrap(),
        st["items"].as_u64().unwrap()
    );
    let digests_before: Vec<String> = st["items_sample"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["vector"] == true)
        .map(|i| i["vector_digest"].as_str().unwrap().to_string())
        .collect();
    assert!(!digests_before.is_empty());

    // Compatible v2: same name/dim/normalization, declares v1 compatible.
    let sd2 = register(&mut d, mm_synth::space(2, mm_synth::SYNTH_DIM, &[1])).unwrap();
    let out = operate(
        &mut d,
        &json!({"op": "register_space", "space": mm_synth::space(2, mm_synth::SYNTH_DIM, &[1])}),
    )
    .unwrap();
    assert_eq!(
        out["outcome"],
        json!("unchanged"),
        "identical re-register is a no-op"
    );
    assert_ne!(sd1, sd2);
    let st = status(&mut d);
    assert_eq!(st["space"]["version"], json!(2));
    assert_eq!(
        st["pending"],
        json!(0),
        "compatible change must not re-queue"
    );
    let digests_after: Vec<String> = st["items_sample"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["vector"] == true)
        .map(|i| i["vector_digest"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(digests_before, digests_after, "embeddings kept verbatim");
    let qv2 = qvec(&mut d, "departure 08:15");
    assert_eq!(
        search_op(&mut d, "departure 08:15", 8, Some(&qv2)).unwrap(),
        before,
        "search must be unchanged across a compatible space change"
    );

    // Incompatible space (different model name): everything is re-queued.
    let other = json!({"name": "test/other-model", "version": 1, "dim": 32, "normalization": "l2", "compatible_with": []});
    let out = operate(&mut d, &json!({"op": "register_space", "space": other})).unwrap();
    assert_eq!(out["outcome"], json!("requeued"));
    let st = status(&mut d);
    assert_eq!(st["space"]["dim"], json!(32));
    assert_eq!(st["vectors"].as_u64().unwrap(), 0, "vectors invalidated");
    assert_eq!(
        st["pending"].as_u64().unwrap(),
        st["items"].as_u64().unwrap()
    );

    // Submissions and query vectors from the old space fail closed.
    let jobs = pending_jobs(&mut d);
    let job = &jobs[0];
    let stale = mm_synth::submit_op(
        job,
        &mm_synth::doc_payload(
            mm_synth::SYNTH_NAME,
            &sd2,
            &mm_synth::encode(job["text"].as_str().unwrap(), 32),
            job["original_digest"].as_str().unwrap(),
            job["epoch"].as_u64().unwrap(),
            job["projection_digest"].as_str().unwrap(),
            2,
        ),
    );
    assert!(
        operate(&mut d, &stale)
            .unwrap_err()
            .contains("Incompatible space")
    );
    let old_qv = mm_synth::query_vector(
        mm_synth::SYNTH_NAME,
        &sd2,
        &mm_synth::encode("departure 08:15", mm_synth::SYNTH_DIM),
        2,
    );
    assert!(
        search_op(&mut d, "departure 08:15", 8, Some(&old_qv)).is_err(),
        "query vector from an incompatible space must fail the whole search"
    );

    // Re-registering the incompatible space is a no-op; pumping it in the
    // new space works again.
    let out = operate(&mut d, &json!({"op": "register_space", "space": other})).unwrap();
    assert_eq!(out["outcome"], json!("unchanged"));
    let sd3 = register(&mut d, other).unwrap();
    assert_eq!(
        sd3,
        status(&mut d)["space"]["space_digest"].as_str().unwrap()
    );
    pump(&mut d);
    let qv3 = qvec(&mut d, "departure 08:15");
    let hits = search_op(&mut d, "departure 08:15", 8, Some(&qv3)).unwrap();
    assert!(!hits.is_empty());
    assert!(
        hits.iter()
            .any(|h| h["channels"].as_array().unwrap().contains(&json!("dense")))
    );
}

/// Space/profile validation: reserved `synthetic/` names, bad dims,
/// non-l2 normalization, zero versions and self-referential compatibility
/// are all rejected at the boundary, leaving the index untouched.
#[test]
fn malformed_model_spaces_are_rejected() {
    let mut d = Desk::new();
    d.import(BASE, false, true).unwrap();
    let before = status(&mut d);
    let reject = |d: &mut Desk, space: Value| -> String {
        let err = operate(d, &json!({"op": "register_space", "space": space})).unwrap_err();
        assert_eq!(
            status(d)["epoch"],
            before["epoch"],
            "rejection must not mutate"
        );
        err
    };
    assert!(
        reject(
            &mut d,
            json!({"name": "synthetic/token-hash", "version": 1, "dim": 64, "normalization": "l2"})
        )
        .contains("reserved")
    );
    reject(
        &mut d,
        json!({"name": "test/x", "version": 1, "dim": 4, "normalization": "l2"}),
    );
    reject(
        &mut d,
        json!({"name": "test/x", "version": 1, "dim": 64, "normalization": "none"}),
    );
    reject(
        &mut d,
        json!({"name": "test/x", "version": 0, "dim": 64, "normalization": "l2"}),
    );
    reject(
        &mut d,
        json!({"name": "test/x", "version": 2, "dim": 64, "normalization": "l2", "compatible_with": [2]}),
    );
    assert!(operate(&mut d, &json!({"op": "register_space", "space": {"name": "test/x", "version": 1, "dim": 64, "normalization": "l2", "extra": 1}})).is_err());
    let st = status(&mut d);
    assert_eq!(st["space"], Value::Null);
    assert_eq!(st["epoch"], before["epoch"]);
}

/// External vector admission checks: provenance (owner, original digest,
/// epoch, projection digest, space digest, model ref), role, dimension,
/// finiteness and normalization all fail closed and leave the index
/// untouched; the query/document roles never mix.
#[test]
fn vector_admission_checks_fail_closed() {
    let mut d = Desk::new();
    let blob = hex(b"admit");
    upsert(
        &mut d,
        rec(
            "lab",
            "v",
            &blob,
            "text",
            utf8_span(0, 11),
            "admit needle",
            "",
        ),
    )
    .unwrap();
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    let (sd, mv, dim, _name) = space_state(&mut d);
    let job = pending_jobs(&mut d)
        .into_iter()
        .find(|j| j["occurrence"] == "lab/v")
        .unwrap();
    let od = job["original_digest"].as_str().unwrap();
    let ep = job["epoch"].as_u64().unwrap();
    let pd = job["projection_digest"].as_str().unwrap();
    let vals = mm_synth::encode("admit needle", dim);

    let submit = |d: &mut Desk, payload: Value| operate(d, &mm_synth::submit_op(&job, &payload));
    let good = mm_synth::doc_payload(mm_synth::SYNTH_NAME, &sd, &vals, od, ep, pd, mv);
    let before = status(&mut d);

    let mut bad = good.clone();
    bad["role"] = json!("query");
    assert!(submit(&mut d, bad).unwrap_err().contains("document"));
    let mut bad = good.clone();
    bad["original_digest"] = json!(hex(b"other"));
    assert!(
        submit(&mut d, bad)
            .unwrap_err()
            .contains("Stale completion")
    );
    let mut bad = good.clone();
    bad["epoch"] = json!(ep + 1);
    assert!(submit(&mut d, bad).unwrap_err().contains("epoch"));
    let mut bad = good.clone();
    bad["projection_digest"] = json!(hex(b"other-proj"));
    assert!(
        submit(&mut d, bad)
            .unwrap_err()
            .contains("Projection digest")
    );
    let mut bad = good.clone();
    bad["space_digest"] = json!(hex(b"other-space"));
    assert!(
        submit(&mut d, bad)
            .unwrap_err()
            .contains("Incompatible space")
    );
    let mut bad = good.clone();
    bad["model"]["version"] = json!(99);
    assert!(submit(&mut d, bad).unwrap_err().contains("Model mismatch"));
    let mut bad = good.clone();
    bad["values"] = json!(vec![0.5f64; dim - 1]);
    assert!(submit(&mut d, bad).unwrap_err().contains("dim"));
    let mut bad = good.clone();
    bad["values"] = json!(vec![2.0f64; dim]);
    assert!(submit(&mut d, bad).unwrap_err().contains("normalized"));
    let mut bad = good.clone();
    bad["values"] = json!(vec![1.0f64 / (dim as f64).sqrt(); dim]);
    bad["values"][0] = json!("1e999"); // not a finite JSON number
    assert!(submit(&mut d, bad).is_err(), "non-finite value rejected");
    // Owner mismatch: same occurrence shape, different claimed owner.
    let mut wrong_owner = mm_synth::submit_op(&job, &good);
    wrong_owner["owner"] = json!("other");
    assert!(operate(&mut d, &wrong_owner).is_err());

    // Every rejection left the index untouched.
    let after = status(&mut d);
    assert_eq!(after["epoch"], before["epoch"]);
    assert_eq!(after["vectors"], json!(0));
    assert_eq!(after["pending"], before["pending"]);

    // The good submission is admitted.
    let out = submit(&mut d, good.clone()).unwrap();
    assert_eq!(out["state"], json!("admitted"));

    // Query-vector admission: role must be 'query'; a document-role query
    // vector fails the whole search op, as do wrong space/dim.
    let mut dqv = mm_synth::query_vector(mm_synth::SYNTH_NAME, &sd, &vals, mv);
    assert!(search_op(&mut d, "admit needle", 8, Some(&dqv)).is_ok());
    dqv["role"] = json!("document");
    assert!(search_op(&mut d, "admit needle", 8, Some(&dqv)).is_err());
    let mut dqv = mm_synth::query_vector(mm_synth::SYNTH_NAME, &sd, &vals, mv);
    dqv["space_digest"] = json!(hex(b"nope"));
    assert!(search_op(&mut d, "admit needle", 8, Some(&dqv)).is_err());
    let mut dqv = mm_synth::query_vector(
        mm_synth::SYNTH_NAME,
        &sd,
        &mm_synth::encode("admit needle", dim - 1),
        mv,
    );
    // dim mismatch: build values of the wrong length explicitly
    dqv["values"] = json!(vec![1.0f64 / ((dim - 1) as f64).sqrt(); dim - 1]);
    assert!(search_op(&mut d, "admit needle", 8, Some(&dqv)).is_err());
}

/// Deleted records: deletion removes items and pending jobs; search,
/// job listing and vector submission all fail closed for the deleted
/// occurrence, while another occurrence of the same blob survives intact.
#[test]
fn deleted_records_fail_closed() {
    let mut d = Desk::new();
    let blob = hex(b"shared-del");
    upsert(
        &mut d,
        rec(
            "lab",
            "a",
            &blob,
            "text",
            utf8_span(0, 12),
            "owned needle one",
            "R",
        ),
    )
    .unwrap();
    upsert(
        &mut d,
        rec(
            "field",
            "b",
            &blob,
            "text",
            utf8_span(0, 12),
            "owned needle two",
            "R",
        ),
    )
    .unwrap();
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    let (sd, mv, dim, _name) = space_state(&mut d);
    let jobs = pending_jobs(&mut d);
    let job_a = jobs
        .iter()
        .find(|j| j["occurrence"] == "lab/a")
        .unwrap()
        .clone();

    let out = operate(&mut d, &json!({"op": "delete", "occurrence": "lab/a"})).unwrap();
    assert_eq!(out["deleted"], json!(1));
    assert!(
        search(&mut d, "owned needle", 8)
            .iter()
            .all(|h| h["owner"] == "field")
    );
    assert!(
        pending_jobs(&mut d)
            .iter()
            .all(|j| j["occurrence"] != "lab/a")
    );
    // A delayed completion for the deleted record is rejected.
    let late = mm_synth::submit_op(
        &job_a,
        &mm_synth::doc_payload(
            mm_synth::SYNTH_NAME,
            &sd,
            &mm_synth::encode("owned needle one", dim),
            job_a["original_digest"].as_str().unwrap(),
            job_a["epoch"].as_u64().unwrap(),
            job_a["projection_digest"].as_str().unwrap(),
            mv,
        ),
    );
    assert!(
        operate(&mut d, &late).unwrap_err().contains("Unknown item"),
        "deleted record completions must fail closed"
    );

    // The surviving occurrence still gets its vector and dense hits.
    pump(&mut d);
    let qv = qvec(&mut d, "owned needle two");
    let hits = search_op(&mut d, "owned needle two", 8, Some(&qv)).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["owner"], json!("field"));
    assert!(
        hits[0]["channels"]
            .as_array()
            .unwrap()
            .contains(&json!("dense"))
    );
    assert_eq!(
        sd,
        status(&mut d)["space"]["space_digest"].as_str().unwrap()
    );
}

/// Dual required spans on one occurrence: both spans are found with their
/// exact spans and anchors, and revoking the occurrence removes both.
#[test]
fn dual_required_spans_are_both_reachable_and_both_revoked() {
    let mut d = Desk::new();
    let blob = hex(b"dual");
    let anchors = json!({"reference": "DUAL-1", "message_id": "<dual@example.test>", "parent": ""});
    upsert(
        &mut d,
        rec_a(
            "lab",
            "dual",
            &blob,
            "text",
            utf8_span(0, 19),
            "yellow ink on paper",
            anchors.clone(),
        ),
    )
    .unwrap();
    upsert(
        &mut d,
        rec_a(
            "lab",
            "dual",
            &blob,
            "text",
            utf8_span(100, 118),
            "orchid gloss finish",
            anchors.clone(),
        ),
    )
    .unwrap();
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    pump(&mut d);

    // Both required spans are reachable, each with its exact span/anchors.
    let qv = qvec(&mut d, "yellow ink orchid gloss");
    let hits = search_op(&mut d, "yellow ink orchid gloss", 8, Some(&qv)).unwrap();
    assert_eq!(hits.len(), 2);
    let s1 = hits.iter().find(|h| h["span"]["start"] == 0).unwrap();
    let s2 = hits.iter().find(|h| h["span"]["start"] == 100).unwrap();
    assert_eq!(s1["span"]["end"], json!(19));
    assert_eq!(s2["span"]["end"], json!(118));
    assert_eq!(s1["anchors"], anchors);
    assert_eq!(s2["anchors"], anchors);
    assert!(hits.iter().all(|h| h["role"] == "candidate"));
    // Same reference also links them structurally.
    assert!(
        s1["channels"]
            .as_array()
            .unwrap()
            .contains(&json!("structural"))
            || s1["channels"]
                .as_array()
                .unwrap()
                .contains(&json!("lexical"))
    );

    // Revoking the occurrence removes BOTH spans; a new span upserted
    // afterwards stays invisible (the release blocker).
    operate(&mut d, &json!({"op": "revoke", "occurrence": "lab/dual"})).unwrap();
    assert!(search(&mut d, "yellow ink", 8).is_empty());
    assert!(search(&mut d, "orchid gloss", 8).is_empty());
    upsert(
        &mut d,
        rec_a(
            "lab",
            "dual",
            &blob,
            "text",
            utf8_span(200, 206),
            "violet",
            anchors,
        ),
    )
    .unwrap();
    assert!(search(&mut d, "violet", 8).is_empty());
    // Reauthorization restores all three spans (same-reference structural
    // edges may add the siblings to a hit list, so assert presence).
    operate(&mut d, &json!({"op": "unrevoke", "occurrence": "lab/dual"})).unwrap();
    for (q, start) in [("yellow ink", 0), ("orchid gloss", 100), ("violet", 200)] {
        let hits = search(&mut d, q, 8);
        assert!(
            hits.iter().any(|h| h["span"]["start"] == json!(start)),
            "span at {start} must be searchable after reauthorization (query {q}): {hits:?}"
        );
    }
}

/// Hybrid fusion: lexical and dense channels admit the same strong item,
/// and a same-reference item with no query term enters only through the
/// bounded structural channel. Hits are auditable: exact anchors, channel
/// list, similarity only for the dense channel.
#[test]
fn hybrid_fusion_unions_lexical_dense_and_structural() {
    let mut d = Desk::new();
    let blob_a = hex(b"doc-a");
    let blob_b = hex(b"doc-b");
    let blob_c = hex(b"doc-c");
    let a = rec(
        "lab",
        "a",
        &blob_a,
        "text",
        utf8_span(0, 42),
        "Harbor lantern schedule for the north pier",
        "REF-1",
    );
    let b = rec(
        "lab",
        "b",
        &blob_b,
        "text",
        utf8_span(0, 29),
        "Harbor beacon maintenance notes",
        "REF-1",
    );
    let c = rec(
        "lab",
        "c",
        &blob_c,
        "document",
        json!({"kind":"page_bbox","page":1,"x0":0,"y0":0,"x1":9000,"y1":9000}),
        "Gardening catalog entry about roses",
        "REF-1",
    );
    for r in [a, b, c] {
        assert_eq!(upsert(&mut d, r).unwrap()["outcome"], json!("changed"));
    }
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    assert_eq!(pump(&mut d), 3);
    let qv = qvec(&mut d, "harbor lantern");
    let hits = search_op(&mut d, "harbor lantern", 8, Some(&qv)).unwrap();
    let by_key = |k: &str| hits.iter().find(|h| h["key"].as_str().unwrap().contains(k));
    let ha = by_key("lab/a").expect("strong item");
    assert!(
        ha["channels"]
            .as_array()
            .unwrap()
            .contains(&json!("lexical"))
    );
    assert!(ha["channels"].as_array().unwrap().contains(&json!("dense")));
    assert!(ha["similarity"].as_f64().unwrap() > 0.0);
    assert_eq!(ha["anchors"]["reference"], json!("REF-1"));
    let hb = by_key("lab/b").expect("partial lexical item");
    assert!(
        hb["channels"]
            .as_array()
            .unwrap()
            .contains(&json!("lexical"))
    );
    let hc = by_key("lab/c").expect("structural-only item");
    assert_eq!(hc["channels"], json!(["structural"]));
    assert_eq!(hc["similarity"], Value::Null);
    assert!(ha["score"].as_f64().unwrap() > hc["score"].as_f64().unwrap());
    assert_eq!(ha["role"], json!("candidate"));
}

/// Structural expansion is bounded by STRUCTURAL_BUDGET traversals and
/// never crosses owners — even with identical references and parent
/// anchors that name another owner's occurrence.
#[test]
fn structural_edges_are_bounded_and_owner_scoped() {
    let mut d = Desk::new();
    for i in 0..13 {
        let text = if i == 0 {
            "seedtoken unicorn alpha".to_string()
        } else {
            format!("filler words number {i} bravo")
        };
        let r = rec(
            "lab",
            &format!("chain{i}"),
            &hex(format!("chain{i}").as_bytes()),
            "text",
            utf8_span(0, 10),
            &text,
            "CHAIN",
        );
        upsert(&mut d, r).unwrap();
    }
    // Same reference, different owner, no query tokens: must never be
    // reached by any channel.
    upsert(
        &mut d,
        rec(
            "other",
            "chain0",
            &hex(b"other"),
            "text",
            utf8_span(0, 10),
            "quiet unrelated words",
            "CHAIN",
        ),
    )
    .unwrap();
    // A parent anchor naming the OTHER owner's occurrence must not bridge.
    upsert(
        &mut d,
        rec_a(
            "lab",
            "bridged",
            &hex(b"bridged"),
            "text",
            utf8_span(0, 10),
            "more filler words",
            json!({"reference": "", "message_id": "", "parent": "other/chain0"}),
        ),
    )
    .unwrap();

    let hits = search(&mut d, "seedtoken unicorn", 32);
    let structural: Vec<&Value> = hits
        .iter()
        .filter(|h| {
            h["channels"]
                .as_array()
                .unwrap()
                .contains(&json!("structural"))
        })
        .collect();
    assert_eq!(
        structural.len(),
        STRUCTURAL_BUDGET,
        "budget must cap edge traversals"
    );
    assert!(
        hits.iter().all(|h| h["owner"] == "lab"),
        "no cross-owner leakage: {:?}",
        hits.iter()
            .map(|h| h["owner"].as_str().unwrap())
            .collect::<Vec<_>>()
    );
    assert!(
        hits.iter()
            .any(|h| h["key"].as_str().unwrap().contains("lab/chain0")),
        "the seed itself must be a hit"
    );

    // The `owners` filter scopes every channel, graph included.
    let scoped = operate(
        &mut d,
        &json!({"op":"search","query":"seedtoken unicorn","owners":["other"]}),
    )
    .unwrap();
    assert!(
        scoped
            .as_array()
            .unwrap()
            .iter()
            .all(|h| h["owner"] == "other")
    );
}

/// Overlapping owner ids are rejected at the boundary, so occurrence
/// strings always determine their owner and cannot collide.
#[test]
fn overlapping_owner_ids_are_rejected_at_the_boundary() {
    let mut d = Desk::new();
    let blob = hex(b"ov");
    // Valid single-segment owner/local pair works.
    assert!(
        upsert(
            &mut d,
            rec("a", "b", &blob, "text", utf8_span(0, 5), "plain needle", "")
        )
        .is_ok()
    );
    // owner with a slash
    let mut r = rec("a", "b", &blob, "text", utf8_span(0, 5), "x", "");
    r["owner"] = json!("a/b");
    r["occurrence"] = json!("a/b/b");
    assert!(upsert(&mut d, r).is_err());
    // local id with a slash (occurrence 'a/b/c' under owner 'a')
    let mut r = rec("a", "b", &blob, "text", utf8_span(0, 5), "x", "");
    r["occurrence"] = json!("a/b/c");
    assert!(upsert(&mut d, r).is_err());
    // submit_vector with a two-slash occurrence
    let sd = register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    let _ = &sd;
    let bad = json!({
        "op": "submit_vector",
        "occurrence": "a/b/c",
        "owner": "a",
        "projection_digest": hex(b"p"),
        "span": utf8_span(0, 5),
        "vector": {"space_digest": sd, "model": {"name": mm_synth::SYNTH_NAME, "version": 1}, "role": "document", "original_digest": hex(b"o"), "epoch": 1, "projection_digest": hex(b"p"), "values": vec![1.0; mm_synth::SYNTH_DIM]},
    });
    assert!(operate(&mut d, &bad).is_err());
    // Search still finds the one valid item.
    assert_eq!(search(&mut d, "plain needle", 8).len(), 1);
}

/// Similarity suggests candidates only: identical content under two
/// occurrences stays two distinct candidates, and the contract has no
/// merge/entity/authority operation.
#[test]
fn similarity_never_merges_candidates() {
    let mut d = Desk::new();
    let blob = hex(b"shared-blob");
    upsert(
        &mut d,
        rec(
            "lab",
            "x",
            &blob,
            "text",
            utf8_span(0, 20),
            "twin needle content",
            "REF-T",
        ),
    )
    .unwrap();
    upsert(
        &mut d,
        rec(
            "field",
            "y",
            &blob,
            "text",
            utf8_span(0, 20),
            "twin needle content",
            "REF-T",
        ),
    )
    .unwrap();
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    pump(&mut d);
    let qv = qvec(&mut d, "twin needle");
    let hits = search_op(&mut d, "twin needle", 8, Some(&qv)).unwrap();
    assert_eq!(hits.len(), 2, "same blob, two occurrences: no merge");
    assert!(hits.iter().all(|h| h["role"] == "candidate"));
    let owners: Vec<&str> = hits.iter().map(|h| h["owner"].as_str().unwrap()).collect();
    assert!(owners.contains(&"lab") && owners.contains(&"field"));
    assert!(
        hits.iter()
            .all(|h| h.get("entity").is_none() && h.get("authority").is_none())
    );
    // No merge op exists in the contract.
    assert!(
        operate(
            &mut d,
            &json!({"op": "merge", "a": "lab/x", "b": "field/y"})
        )
        .unwrap_err()
        .contains("Unknown op")
    );
}

/// Modality-neutral typed locators round-trip through the contract:
/// UTF-8, page/bbox and frame/time spans all survive search output
/// exactly, and invalid spans are rejected at the boundary.
#[test]
fn modality_neutral_locators_roundtrip_and_invalid_spans_fail() {
    let mut d = Desk::new();
    let doc = rec(
        "lab",
        "scan",
        &hex(b"scan"),
        "document",
        json!({"kind":"page_bbox","page":3,"x0":100,"y0":200,"x1":900,"y1":800}),
        "scanned page with lighthouse marker",
        "",
    );
    let call = rec(
        "lab",
        "call",
        &hex(b"call"),
        "audio",
        json!({"kind":"frame_time","frame_start":10,"frame_end":250,"start_ms":400,"end_ms":10000}),
        "recorded call mentions lighthouse marker",
        "",
    );
    let vid = rec(
        "lab",
        "clip",
        &hex(b"clip"),
        "video",
        json!({"kind":"frame_time","frame_start":0,"frame_end":120,"start_ms":0,"end_ms":4000}),
        "clip transcript lighthouse marker",
        "",
    );
    for r in [doc, call, vid] {
        upsert(&mut d, r).unwrap();
    }
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    pump(&mut d);
    let qv = qvec(&mut d, "lighthouse marker");
    let hits = search_op(&mut d, "lighthouse marker", 8, Some(&qv)).unwrap();
    assert_eq!(hits.len(), 3);
    let span_of =
        |modality: &str| hits.iter().find(|h| h["modality"] == modality).unwrap()["span"].clone();
    assert_eq!(
        span_of("document"),
        json!({"kind":"page_bbox","page":3,"x0":100,"y0":200,"x1":900,"y1":800})
    );
    assert_eq!(
        span_of("audio"),
        json!({"kind":"frame_time","frame_start":10,"frame_end":250,"start_ms":400,"end_ms":10000})
    );
    assert_eq!(span_of("video")["frame_end"], json!(120));
    // External records are self-contained: no desk_locator is attached.
    assert!(hits.iter().all(|h| h.get("desk_locator").is_none()));

    let mut bad = |span: Value| {
        let r = rec(
            "lab",
            "bad",
            &hex(b"bad"),
            "text",
            span,
            "some text here",
            "",
        );
        upsert(&mut d, r).unwrap_err()
    };
    assert!(bad(json!({"kind":"utf8","start":5,"end":5})).contains("non-empty"));
    assert!(bad(json!({"kind":"utf8","start":0,"end":2000})).contains("window cap"));
    assert!(bad(json!({"kind":"page_bbox","page":0,"x0":0,"y0":0,"x1":1,"y1":1})).contains("Page"));
    assert!(
        bad(json!({"kind":"page_bbox","page":1,"x0":900,"y0":0,"x1":100,"y1":1}))
            .contains("normalized")
    );
    assert!(
        bad(json!({"kind":"page_bbox","page":1,"x0":0,"y0":0,"x1":20000,"y1":1}))
            .contains("per-mille")
    );
    assert!(
        bad(json!({"kind":"frame_time","frame_start":9,"frame_end":9,"start_ms":0,"end_ms":5}))
            .contains("non-empty")
    );
    assert!(bad(json!({"kind":"latlon","lat":1,"lon":2})).contains("Unknown span kind"));
    assert!(bad(json!({"kind":"utf8","start":0,"end":5,"extra":1})).contains("Unknown field"));
}

/// Ownership: the search op can scope by owner, and deleting one
/// occurrence of a shared blob never touches the other occurrence.
#[test]
fn ownership_scoping_and_cross_occurrence_delete() {
    let mut d = Desk::new();
    let blob = hex(b"shared");
    upsert(
        &mut d,
        rec(
            "lab",
            "a",
            &blob,
            "text",
            utf8_span(0, 12),
            "owned needle one",
            "R",
        ),
    )
    .unwrap();
    upsert(
        &mut d,
        rec(
            "field",
            "b",
            &blob,
            "text",
            utf8_span(0, 12),
            "owned needle two",
            "R",
        ),
    )
    .unwrap();

    let scoped = operate(
        &mut d,
        &json!({"op":"search","query":"owned needle","owners":["lab"]}),
    )
    .unwrap();
    assert_eq!(scoped.as_array().unwrap().len(), 1);
    assert_eq!(scoped[0]["owner"], json!("lab"));
    let all = operate(&mut d, &json!({"op":"search","query":"owned needle"})).unwrap();
    assert_eq!(all.as_array().unwrap().len(), 2);

    let out = operate(&mut d, &json!({"op":"delete","occurrence":"lab/a"})).unwrap();
    assert_eq!(out["deleted"], json!(1));
    let hits = search(&mut d, "owned needle", 8);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["owner"], json!("field"));
    // Revoke/unrevoke are idempotent and counted.
    assert_eq!(
        operate(&mut d, &json!({"op":"revoke","occurrence":"field/b"})).unwrap()["revoked"],
        json!(1)
    );
    assert_eq!(
        operate(&mut d, &json!({"op":"revoke","occurrence":"field/b"})).unwrap()["revoked"],
        json!(0)
    );
    assert!(search(&mut d, "owned needle", 8).is_empty());
    assert_eq!(
        operate(&mut d, &json!({"op":"unrevoke","occurrence":"field/b"})).unwrap()["unrevoked"],
        json!(1)
    );
    assert_eq!(search(&mut d, "owned needle", 8).len(), 1);
}

/// Arrival order does not change hybrid search results.
#[test]
fn search_is_deterministic_across_arrival_orders() {
    let a = mail("detA", "Det alpha", "Deterministic harbor needle alpha.\n");
    let b = mail("detB", "Det beta", "Deterministic harbor needle beta.\n");
    let mut d1 = Desk::new();
    d1.import(&a, false, true).unwrap();
    d1.import(&b, false, true).unwrap();
    let mut d2 = Desk::new();
    d2.import(&b, false, true).unwrap();
    d2.import(&a, false, true).unwrap();
    assert_eq!(
        d1.mm_search("harbor needle", 8),
        d2.mm_search("harbor needle", 8)
    );
    // External records in different upsert orders give identical results too.
    let r1 = rec(
        "lab",
        "one",
        &hex(b"1"),
        "text",
        utf8_span(0, 10),
        "harbor needle extra",
        "",
    );
    let r2 = rec(
        "lab",
        "two",
        &hex(b"2"),
        "text",
        utf8_span(0, 10),
        "harbor needle other",
        "",
    );
    upsert(&mut d1, r1.clone()).unwrap();
    upsert(&mut d1, r2.clone()).unwrap();
    upsert(&mut d2, r2).unwrap();
    upsert(&mut d2, r1).unwrap();
    assert_eq!(
        d1.mm_search("harbor needle", 8),
        d2.mm_search("harbor needle", 8)
    );
    // Archive/restore rebuilds the mail-derived slice of the index
    // identically (the v1 archive intentionally persists only canonical
    // mail; adapter-submitted records are session-scoped).
    let mut d3 = Desk::new();
    d3.restore(&d1.archive()).unwrap();
    let mut d4 = Desk::new();
    d4.import(&a, false, true).unwrap();
    d4.import(&b, false, true).unwrap();
    assert_eq!(
        d3.mm_search("harbor needle", 8),
        d4.mm_search("harbor needle", 8)
    );
}

/// Unreviewed imports start revoked in the index as well (mirroring the
/// canonical review state), and re-review restores them.
#[test]
fn unreviewed_import_starts_revoked() {
    let mut d = Desk::new();
    let raw = mail(
        "unrev1",
        "Unreviewed note",
        "The unreviewed needle is here.\n",
    );
    d.import(&raw, false, false).unwrap();
    let id = find_id(&d, "Unreviewed note");
    assert!(search(&mut d, "unreviewed needle", 8).is_empty());
    assert_eq!(
        status(&mut d)["revoked_occurrences"],
        json!([format!("desk/{id}")])
    );
    d.review(&id, true).unwrap();
    assert_eq!(search(&mut d, "unreviewed needle", 8).len(), 1);
    // Removal deletes; reimport of identical bytes as unreviewed starts
    // revoked again, as reviewed is visible.
    d.remove(&id);
    assert!(search(&mut d, "unreviewed needle", 8).is_empty());
    d.import(&raw, false, false).unwrap();
    assert!(search(&mut d, "unreviewed needle", 8).is_empty());
    let id2 = find_id(&d, "Unreviewed note");
    d.review(&id2, true).unwrap();
    assert_eq!(search(&mut d, "unreviewed needle", 8).len(), 1);
}

/// Status is auditable: fusion configuration, revoked occurrences, pending
/// job queue and per-item vector provenance are all exposed.
#[test]
fn status_is_auditable() {
    let mut d = Desk::new();
    d.import(BASE, false, true).unwrap();
    register(&mut d, mm_synth::space(1, mm_synth::SYNTH_DIM, &[])).unwrap();
    pump(&mut d);
    let id = find_id(&d, "Your Alpine passage is booked");
    d.review(&id, false).unwrap();
    let st = status(&mut d);
    assert_eq!(
        st["fusion"]["channels"],
        json!(["lexical", "dense", "structural"])
    );
    assert_eq!(st["fusion"]["weights"]["dense"], json!(0.9));
    assert_eq!(st["fusion"]["structural_budget"], json!(STRUCTURAL_BUDGET));
    assert!(
        st["revoked_occurrences"]
            .as_array()
            .unwrap()
            .contains(&json!(format!("desk/{id}")))
    );
    let item = st["items_sample"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["vector"] == true)
        .expect("an admitted vector");
    assert_eq!(item["vector_role"], json!("document"));
    assert_eq!(
        item["vector_space_digest"],
        json!(mm_synth::space_digest(&mm_synth::space(
            1,
            mm_synth::SYNTH_DIM,
            &[]
        )))
    );
    assert!(item["vector_epoch"].as_u64().unwrap() > 0);
}
