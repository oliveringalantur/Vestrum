use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use vestrum_core::Desk;
const BASE: &[u8] = include_bytes!("../../fixtures/mail/rail-booking.eml");
const UPDATE: &[u8] = include_bytes!("../../fixtures/mail/rail-update.eml");
const FILE: &str = "reservations@example.test · ALP-204";
fn seeded() -> Desk {
    let mut d = Desk::new();
    d.import(BASE, false, true).unwrap();
    d.import(UPDATE, false, true).unwrap();
    d
}
fn find_id(d: &Desk, sub: &str) -> String {
    d.snapshot()["sources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["subject"] == sub)
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .into()
}

#[test]
fn reverse_arrival_and_duplicate_are_rebuild_invariant() {
    let d = seeded();
    let mut other = Desk::new();
    other.import(UPDATE, false, true).unwrap();
    other.import(BASE, false, true).unwrap();
    assert_eq!(other.import(BASE, false, false), Ok(0));
    assert_eq!(d.snapshot(), other.snapshot());
    let mut copy = Desk::new();
    copy.restore(&d.archive()).unwrap();
    assert_eq!(copy.snapshot(), d.snapshot());
}
#[test]
fn exact_original_survives_mime_decoding() {
    let d = seeded();
    let answer = d.answer(FILE, "what changed?", "Local");
    assert_eq!(answer.rows.len(), 2);
    for row in answer.rows {
        for s in row.active.iter().chain(&row.prior) {
            let original: Value = serde_json::from_str(&d.read(&s.source).unwrap()).unwrap();
            let body = original["body"].as_str().unwrap();
            assert!(body[s.start..s.end].contains(&s.value));
            let raw = STANDARD.decode(original["eml"].as_str().unwrap()).unwrap();
            assert!(raw == BASE || raw == UPDATE);
        }
    }
}
#[test]
fn removing_or_excluding_source_retracts_its_claims() {
    let mut d = seeded();
    let id = find_id(&d, "A new departure for Chur");
    d.review(&id, false).unwrap();
    assert_eq!(
        d.answer(FILE, "departure", "Local").rows[0].active[0].value,
        "12 December at 08:15"
    );
    assert_eq!(d.import(UPDATE, false, true), Ok(0));
    let mut copy = Desk::new();
    copy.restore(&d.archive()).unwrap();
    assert_eq!(copy.snapshot(), d.snapshot());
    d.review(&id, true).unwrap();
    assert_eq!(
        d.answer(FILE, "departure", "Local").rows[0].status,
        "changed"
    );
    d.remove(&id);
    assert!(d.read(&id).is_err());
    assert!(d.answer(FILE, "what changed", "Local").rows.is_empty());
    assert!(!d.archive().contains(&STANDARD.encode(UPDATE)));
}
#[test]
fn imported_mail_cannot_select_tier_or_approve_itself() {
    let mut d = Desk::new();
    d.import(BASE, false, false).unwrap();
    assert!(d.snapshot()["files"].as_array().unwrap().is_empty());
    assert_eq!(d.search("Alpine"), "[]");
    for tier in ["Home", "European cloud", "Frontier", "local", "unknown"] {
        assert_eq!(
            seeded().answer(FILE, "departure", tier).status,
            "unavailable"
        )
    }
}
#[test]
fn invalid_batch_and_bad_restore_leave_session_intact() {
    let mut d = seeded();
    let before = d.archive();
    let mut mbox = b"From person Sat Dec 05 09:00:00 2026\n".to_vec();
    mbox.extend(include_bytes!("../../fixtures/mail/library.eml"));
    mbox.extend(b"From person Sat Dec 05 09:00:00 2026\nno mail\n");
    assert!(d.import(&mbox, true, false).is_err());
    assert_eq!(d.archive(), before);
    let invalid = json!({"version":1,"sources":[{"eml":STANDARD.encode(BASE),"reviewed":true},{"eml":"!","reviewed":false}]});
    assert!(d.restore(&invalid.to_string()).is_err());
    assert_eq!(d.archive(), before);
}
#[test]
fn mboxrd_unescapes_one_transport_quote() {
    let mut d = Desk::new();
    let box_bytes=b"From p Sun Dec 06 00:00:00 2026\nFrom: p <p@example.test>\nSubject: note\n\n>From here\n>>From there\n";
    assert_eq!(d.import(box_bytes, true, false), Ok(1));
    let id = find_id(&d, "note");
    let v: Value = serde_json::from_str(&d.read(&id).unwrap()).unwrap();
    assert_eq!(v["body"], "From here\n>From there\n");
    assert_eq!(
        STANDARD.decode(v["eml"].as_str().unwrap()).unwrap(),
        b"From: p <p@example.test>\nSubject: note\n\nFrom here\n>From there\n"
    );
}
#[test]
fn duplicate_message_id_does_not_authorize_supersession() {
    let mut d = seeded();
    let bytes = String::from_utf8_lossy(BASE).replace("Platform: 7", "Platform: 6");
    d.import(bytes.as_bytes(), false, true).unwrap();
    assert_eq!(d.answer(FILE, "platform", "Local").status, "conflict");
}
#[test]
fn html_only_and_quoted_material_cannot_create_claims() {
    for body in [
        "Content-Type: text/html\n\n<p>Reference: X</p>\nAmount: EUR 9",
        "Content-Type: text/plain\n\nOn Monday someone wrote:\nReference: X\nAmount: EUR 9",
    ] {
        let mut d = Desk::new();
        d.import(
            format!("From: p@example.test\nSubject: test\n{body}").as_bytes(),
            false,
            true,
        )
        .unwrap();
        assert_eq!(d.snapshot()["files"], json!([]));
    }
}
