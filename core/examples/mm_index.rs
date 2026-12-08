//! Runnable slice of the multimodal evidence index: synthetic mail
//! ingestion -> incremental index -> adapter contract -> hybrid search.
//!
//! The product path is lexical + bounded graph only: the index never
//! computes embeddings, and `mm_search` has no dense channel until an
//! external host registers a model space (`register_space`), drains the
//! pending external job queue (`pending_jobs`) with a real on-device model
//! such as EmbeddingGemma2, and submits completions (`submit_vector`) that
//! pass full provenance admission. The deterministic synthetic encoder
//! used by the test suite lives in `core/tests/` only. Run from the repo
//! root:
//!   cargo run -p vestrum-core --example mm_index
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use vestrum_core::Desk;
use vestrum_core::mm_index::INDEX_SCHEMA_VERSION;

fn hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn main() {
    let mut d = Desk::new();
    d.import(
        include_bytes!("../../fixtures/mail/rail-booking.eml"),
        false,
        true,
    )
    .unwrap();
    d.import(
        include_bytes!("../../fixtures/mail/rail-update.eml"),
        false,
        true,
    )
    .unwrap();

    // A synthetic multimodal record through the adapter contract: a scanned
    // document page located by page/bbox.
    let scan = json!({
        "op": "upsert",
        "record": {
            "schema": INDEX_SCHEMA_VERSION,
            "occurrence": "lab/scan-1",
            "owner": "lab",
            "blob": hex(b"scanned-timetable-v1"),
            "modality": "document",
            "projection": {"version": 1, "source": hex(b"scanned-timetable-v1"), "part": "none",
                            "digest": hex(b"OCR transcript of the scanned timetable page")},
            "span": {"kind": "page_bbox", "page": 2, "x0": 120, "y0": 300, "x1": 950, "y1": 480},
            "text": "Scanned timetable: the revised departure is 12 December at 09:40 from platform 11.",
            "anchors": {"reference": "ALP-204", "message_id": "", "parent": ""},
        }
    });
    println!("upsert: {}", d.mm_operate(&scan.to_string()).unwrap());

    // Hybrid search, product path: lexical + bounded structural fusion over
    // eligible items only. No model space is registered, so there is no
    // dense channel — never a token-hash stand-in.
    let hits: Vec<Value> =
        serde_json::from_str(&d.mm_search("revised departure 09:40", 6)).unwrap();
    println!(
        "\nmm_search(\"revised departure 09:40\") -> {} hits",
        hits.len()
    );
    for h in &hits {
        println!(
            "  score={:.4} channels={:?} similarity={:?} owner={} span={:?}",
            h["score"].as_f64().unwrap(),
            h["channels"]
                .as_array()
                .unwrap()
                .iter()
                .map(|c| c.as_str().unwrap())
                .collect::<Vec<_>>(),
            h["similarity"]
                .as_f64()
                .map(|s| format!("{s:.4}"))
                .unwrap_or_else(|| "-".into()),
            h["owner"].as_str().unwrap(),
            h["span"],
        );
    }
    // A mail-derived hit resolves through the fail-closed reader path.
    if let Some(h) = hits.iter().find(|h| h.get("desk_locator").is_some()) {
        let r: Value =
            serde_json::from_str(&d.resolve(&h["desk_locator"].to_string()).unwrap()).unwrap();
        println!(
            "\nresolved highlight: {:?}",
            r["span"]["text"].as_str().unwrap()
        );
    }

    // An external host registers a model space and sees the pending external
    // encode jobs (the index itself never encodes).
    let reg = d
        .mm_operate(
            &json!({"op": "register_space", "space": {
                "name": "embeddinggemma2/local", "version": 1, "dim": 768,
                "normalization": "l2", "compatible_with": []
            }})
            .to_string(),
        )
        .unwrap();
    println!("\nregister_space: {reg}");
    let jobs: Value =
        serde_json::from_str(&d.mm_operate(r#"{"op":"pending_jobs","limit":4}"#).unwrap()).unwrap();
    println!(
        "pending_jobs -> {} shown (of the full queue), e.g. key={} text={:?}",
        jobs["jobs"].as_array().unwrap().len(),
        jobs["jobs"][0]["key"].as_str().unwrap_or(""),
        jobs["jobs"][0]["text"].as_str().unwrap_or("")
    );
    println!("(the host runs EmbeddingGemma2 on these and submits each result via submit_vector)");

    // Revocation fails closed; the contract status shows the index state.
    let update_id = d.snapshot()["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["subject"] == "A new departure for Chur")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    d.review(&update_id, false).unwrap();
    let hits: Vec<Value> =
        serde_json::from_str(&d.mm_search("revised departure 09:40", 6)).unwrap();
    assert!(
        hits.iter().all(|h| h["blob"] != update_id),
        "revoked source must not appear"
    );
    println!(
        "\nafter review-exclusion: {} hits (update mail revoked)",
        hits.len()
    );

    // The release blocker stays fixed: upserting a new span on the revoked
    // occurrence must not make it searchable.
    let extra = json!({
        "op": "upsert",
        "record": {
            "schema": INDEX_SCHEMA_VERSION,
            "occurrence": format!("desk/{update_id}"),
            "owner": "desk",
            "blob": update_id,
            "modality": "text",
            "projection": {"version": 1, "source": update_id, "part": "none", "digest": hex(b"x")},
            "span": {"kind": "utf8", "start": 900, "end": 906},
            "text": "orchid",
            "anchors": {"reference": "", "message_id": "", "parent": ""},
        }
    });
    assert!(
        d.mm_operate(&extra.to_string()).is_err(),
        "the desk owner is reserved for Desk-derived records"
    );
    let hits: Vec<Value> = serde_json::from_str(&d.mm_search("orchid", 6)).unwrap();
    assert!(hits.is_empty(), "no resurrection of a revoked occurrence");

    let st: Value = serde_json::from_str(&d.mm_operate(r#"{"op":"status"}"#).unwrap()).unwrap();
    println!(
        "status: epoch={} items={} active={} revoked={} vectors={} pending={} df_terms={} space={:?}",
        st["epoch"],
        st["items"],
        st["active"],
        st["revoked"],
        st["vectors"],
        st["pending"],
        st["df_terms"],
        st["space"]["name"].as_str().unwrap_or("none"),
    );
}
