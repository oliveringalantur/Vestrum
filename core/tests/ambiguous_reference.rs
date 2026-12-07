use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use vestrum_core::Desk;

fn mail(message_id: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: Mixed Desk <mixed@example.test>\nMessage-ID: <{message_id}>\nSubject: {subject}\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    )
    .into_bytes()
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

const AMBIGUOUS: &str = "Reference: AAA-111\nYour booking reference is BBB-222.\nDeparture: 12 December at 08:15\nPlatform: 7\n";

#[test]
fn distinct_references_stay_readable_and_searchable_but_unfiled() {
    let mut d = Desk::new();
    let raw = mail("amb@example.test", "Two references in one note", AMBIGUOUS);
    d.import(&raw, false, true).unwrap();
    // Preserved for reading, byte for byte.
    let id = find_id(&d, "Two references in one note");
    let v: Value = serde_json::from_str(&d.read(&id).unwrap()).unwrap();
    assert!(v["body"].as_str().unwrap().contains("Reference: AAA-111"));
    assert!(
        v["body"]
            .as_str()
            .unwrap()
            .contains("Your booking reference is BBB-222.")
    );
    assert_eq!(STANDARD.decode(v["eml"].as_str().unwrap()).unwrap(), raw);
    // Preserved for search.
    let hits: Vec<Value> = serde_json::from_str(&d.search("booking reference")).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["subject"], "Two references in one note");
    // Assigned to no file, so none of its claims answer through any scope.
    assert_eq!(d.snapshot()["files"], json!([]));
    for scope in [
        "mixed@example.test · AAA-111",
        "mixed@example.test · BBB-222",
    ] {
        let a = d.answer(scope, "show all details", "Local");
        assert_eq!(a.status, "insufficient");
        assert!(a.rows.is_empty());
    }
    // The ambiguity survives an archive round trip.
    let mut copy = Desk::new();
    copy.restore(&d.archive()).unwrap();
    assert_eq!(copy.snapshot(), d.snapshot());
}

#[test]
fn ambiguous_mails_claims_are_not_assigned_to_a_shared_file() {
    let mut d = Desk::new();
    d.import(
        &mail("amb@example.test", "Two references in one note", AMBIGUOUS),
        false,
        true,
    )
    .unwrap();
    d.import(
        &mail(
            "single@example.test",
            "Confirmed departure",
            "Reference: AAA-111\nDeparture: 09:00 CET\n",
        ),
        false,
        true,
    )
    .unwrap();
    let files = d.snapshot()["files"].as_array().unwrap().clone();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["key"], "mixed@example.test · AAA-111");
    assert_eq!(files[0]["count"], 1);
    let a = d.answer("mixed@example.test · AAA-111", "departure", "Local");
    assert_eq!(a.status, "answered");
    assert_eq!(a.rows.len(), 1);
    assert_eq!(a.rows[0].active.len(), 1);
    assert_eq!(a.rows[0].active[0].value, "09:00 CET");
}

#[test]
fn identical_repeated_references_still_file_the_claims() {
    let mut d = Desk::new();
    d.import(
        &mail(
            "repeat@example.test",
            "Repeated reference",
            "Reference: CCC-333\nYour booking reference is CCC-333.\nReference: CCC-333\nDeparture: 09:00 CET\n",
        ),
        false,
        true,
    )
    .unwrap();
    let snap = d.snapshot();
    let files = snap["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["key"], "mixed@example.test · CCC-333");
    let a = d.answer("mixed@example.test · CCC-333", "departure", "Local");
    assert_eq!(a.status, "answered");
    assert_eq!(a.rows[0].active[0].value, "09:00 CET");
}

#[test]
fn quoted_references_and_claims_are_ignored() {
    let mut d = Desk::new();
    d.import(
        &mail(
            "quoted@example.test",
            "Quoted material",
            "Reference: DDD-444\nDeparture: 09:00 CET\n> Reference: EEE-555\n> Your booking reference is EEE-555.\nOn Monday someone wrote:\nReference: FFF-666\nAmount: EUR 9\n",
        ),
        false,
        true,
    )
    .unwrap();
    let snap = d.snapshot();
    let files = snap["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["key"], "mixed@example.test · DDD-444");
    let a = d.answer("mixed@example.test · DDD-444", "show all details", "Local");
    assert_eq!(a.rows.len(), 1);
    assert_eq!(a.rows[0].field, "Departure");
    assert_eq!(a.rows[0].active[0].value, "09:00 CET");
    let amount = d.answer("mixed@example.test · DDD-444", "amount", "Local");
    assert_eq!(amount.status, "insufficient");
    assert!(amount.rows.is_empty());
}

#[test]
fn distinct_natural_language_references_are_also_ambiguous() {
    let mut d = Desk::new();
    d.import(
        &mail(
            "nl@example.test",
            "Two booking references",
            "Your booking reference is GGG-1.\nYour booking reference is HHH-2.\nAmount: EUR 9\n",
        ),
        false,
        true,
    )
    .unwrap();
    assert_eq!(d.snapshot()["files"], json!([]));
    let hits: Vec<Value> = serde_json::from_str(&d.search("booking")).unwrap();
    assert_eq!(hits.len(), 1);
    let id = find_id(&d, "Two booking references");
    let v: Value = serde_json::from_str(&d.read(&id).unwrap()).unwrap();
    assert!(v["body"].as_str().unwrap().contains("HHH-2"));
}

#[test]
fn single_natural_language_reference_files_the_claims() {
    let mut d = Desk::new();
    d.import(
        &mail(
            "nl1@example.test",
            "One booking reference",
            "Your booking reference is III-9.\nAmount: EUR 9\n",
        ),
        false,
        true,
    )
    .unwrap();
    let snap = d.snapshot();
    let files = snap["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["key"], "mixed@example.test · III-9");
    let a = d.answer("mixed@example.test · III-9", "amount", "Local");
    assert_eq!(a.status, "answered");
    assert_eq!(a.rows[0].active[0].value, "EUR 9");
}
