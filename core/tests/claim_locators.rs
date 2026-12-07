//! Structured claim citations carry the same validated versioned locators as
//! retrieved passages: every answer/file/revision span now embeds a
//! `locator` (projection identity + span bounded by the passage window cap)
//! that `Desk::resolve` validates against the *current* reviewed source
//! before the reader may open. The span's own start/end keep the full raw
//! claim-line range (padding and multibyte content included) so existing
//! body-grounding consumers stay compatible. All mail is synthetic.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use vestrum_core::{Desk, Locator, PROJECTION_VERSION, Source, WINDOW_CAP};

const BASE: &[u8] = include_bytes!("../../fixtures/mail/rail-booking.eml");
const UPDATE: &[u8] = include_bytes!("../../fixtures/mail/rail-update.eml");
const FILE: &str = "reservations@example.test · ALP-204";

fn mail(mid: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: Desk <desk@example.test>\nMessage-ID: <{mid}@example.test>\nSubject: {subject}\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    )
    .into_bytes()
}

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

fn body_of(d: &Desk, id: &str) -> String {
    let v: Value = serde_json::from_str(&d.read(id).unwrap()).unwrap();
    v["body"].as_str().unwrap().to_string()
}

fn resolve(d: &Desk, loc: &Value) -> Result<Value, String> {
    d.resolve(&loc.to_string())
        .map(|s| serde_json::from_str(&s).unwrap())
}

/// Every claim span in an answer (and in the overview file rows) carries a
/// locator that mirrors its span for current short lines and resolves to
/// the original source plus the exact validated highlight.
#[test]
fn claim_spans_carry_locators_that_resolve_to_the_original() {
    let d = seeded();
    let answer = d.answer(FILE, "what changed?", "Local");
    assert_eq!(answer.rows.len(), 2);
    let mut checked = 0;
    for row in &answer.rows {
        for s in row.active.iter().chain(&row.prior) {
            checked += 1;
            let v = serde_json::to_value(s).unwrap();
            let loc = &v["locator"];
            assert_eq!(loc["source"], s.source);
            assert_eq!(loc["start"], json!(s.start));
            assert_eq!(loc["end"], json!(s.end));
            assert_eq!(loc["projection"]["version"], PROJECTION_VERSION);
            assert_eq!(loc["projection"]["source"], s.source);
            // Short current lines are not clamped: the locator mirrors the
            // span exactly, so the highlight still covers the whole line.
            assert_eq!(
                loc["end"].as_u64().unwrap() - loc["start"].as_u64().unwrap(),
                (s.end - s.start) as u64
            );
            let r = resolve(&d, loc).unwrap();
            assert_eq!(r["meta"]["id"], s.source);
            assert_eq!(r["meta"]["reviewed"], true);
            let body = body_of(&d, &s.source);
            assert_eq!(&body[s.start..s.end], r["span"]["text"].as_str().unwrap());
            assert!(r["span"]["text"].as_str().unwrap().contains(&s.value));
            let raw = STANDARD.decode(r["eml"].as_str().unwrap()).unwrap();
            assert!(raw == BASE || raw == UPDATE);
        }
    }
    assert!(checked >= 4);
    // The overview file rows carry the same resolvable locators.
    let files = d.snapshot()["files"].as_array().unwrap().clone();
    let file = files.iter().find(|f| f["key"] == FILE).unwrap();
    for row in file["rows"].as_array().unwrap() {
        for s in row["active"]
            .as_array()
            .unwrap()
            .iter()
            .chain(row["prior"].as_array().unwrap())
        {
            let r = resolve(&d, &s["locator"]).unwrap();
            assert_eq!(r["meta"]["id"], s["source"]);
            let body = body_of(&d, s["source"].as_str().unwrap());
            let start = s["start"].as_u64().unwrap() as usize;
            let end = s["end"].as_u64().unwrap() as usize;
            assert_eq!(&body[start..end], r["span"]["text"].as_str().unwrap());
        }
    }
}

/// A padded, multibyte claim line resolves exactly: the span and its locator
/// cover the whole raw line (trailing padding included), the value is
/// contained, and offsets stay UTF-8 byte intervals.
#[test]
fn padded_and_multibyte_claim_lines_resolve_exactly() {
    let mut d = Desk::new();
    let body = "Reference: SC-77\nFile: Café Genève 🎉\nAmount: EUR 37,50  \nRoute: Zürich HB → Genève 🎉\nDeadline: 23 décembre\n";
    d.import(&mail("pad1", "Scarf order", body), false, true)
        .unwrap();
    let id = find_id(&d, "Scarf order");
    let answer = d.answer("desk@example.test · SC-77", "show all details", "Local");
    let amount = answer
        .rows
        .iter()
        .find(|r| r.field == "Amount")
        .unwrap()
        .active[0]
        .clone();
    assert_eq!(amount.value, "EUR 37,50");
    // The claim span keeps the full padded line: padding is inside the range.
    let raw_line = "Amount: EUR 37,50  ";
    assert_eq!(amount.end - amount.start, raw_line.len());
    let decoded = body_of(&d, &id);
    assert!(decoded[amount.start..amount.end].contains(raw_line));
    // Multibyte text precedes the line, so byte offsets exceed char counts.
    assert!(decoded[..amount.start].chars().count() < amount.start);
    // The locator resolves and highlights the same padded line.
    let loc = serde_json::to_value(&amount).unwrap()["locator"].clone();
    let r = resolve(&d, &loc).unwrap();
    assert_eq!(r["span"]["text"].as_str().unwrap(), raw_line);
    assert_eq!(r["span"]["start"], json!(amount.start));
    assert_eq!(r["span"]["end"], json!(amount.end));

    // Multibyte line: the span itself is multibyte, and the resolved
    // highlight is the exact line at UTF-8 byte bounds.
    let route = answer
        .rows
        .iter()
        .find(|r| r.field == "Route")
        .unwrap()
        .active[0]
        .clone();
    assert_eq!(route.value, "Zürich HB → Genève 🎉");
    assert!(decoded[route.start..route.end].chars().count() < route.end - route.start);
    let r = resolve(&d, &serde_json::to_value(&route).unwrap()["locator"]).unwrap();
    assert_eq!(
        r["span"]["text"].as_str().unwrap(),
        "Route: Zürich HB → Genève 🎉"
    );
    assert_eq!(
        &decoded[route.start..route.end],
        r["span"]["text"].as_str().unwrap()
    );
}

/// Range/length mismatch with the passage bound, reasoned for backward
/// compatibility: `Span.start/end` keep the full raw line range for older
/// body-grounding consumers, while the embedded locator is bounded by
/// WINDOW_CAP at a UTF-8 boundary so the evidence stays resolvable instead
/// of failing closed on an over-long range. The resolver itself still
/// rejects any unbounded over-cap locator.
#[test]
fn over_cap_line_range_is_bounded_in_the_locator_but_not_in_the_span() {
    let mut d = Desk::new();
    // A body far longer than the passage bound, with one real claim line.
    let long = format!("{}\nAmount: EUR 5\n", "filler ".repeat(400));
    assert!(long.len() > WINDOW_CAP);
    let raw = mail("cap1", "Long note", &long);
    d.import(&raw, false, true).unwrap();
    let id = find_id(&d, "Long note");
    let src = Source::parse(raw.clone(), true).unwrap();
    let body = body_of(&d, &id);
    assert!(body.len() > WINDOW_CAP);

    // Backward-compatible view: the claim's raw range still slices the body.
    let claim = src.claims.iter().find(|c| c.field == "Amount").unwrap();
    assert!(body[claim.start..claim.end].contains("EUR 5"));

    // A hand-built locator over the whole over-cap body is bounded to the
    // passage cap at a char boundary and resolves.
    let loc = Locator::bounded(&src.projection, &body, 0, body.len());
    assert!(loc.end - loc.start <= WINDOW_CAP);
    assert!(body.is_char_boundary(loc.end));
    let r = resolve(&d, &serde_json::to_value(&loc).unwrap()).unwrap();
    assert_eq!(r["span"]["text"].as_str().unwrap(), &body[..loc.end]);
    assert_eq!(r["span"]["end"], json!(loc.end));

    // ...while the same unbounded range fails closed at resolve time: the
    // bound is enforced by the resolver, only the emission is clamped.
    let over = json!({
        "source": id,
        "projection": src.projection,
        "start": 0,
        "end": body.len(),
    });
    assert_eq!(
        d.resolve(&over.to_string()).unwrap_err(),
        "Invalid span range."
    );
    // A claim line inside the body still resolves through its own locator.
    let loc = serde_json::to_value(claim).unwrap()["locator"].clone();
    let r = resolve(&d, &loc).unwrap();
    assert_eq!(r["span"]["text"].as_str().unwrap(), "Amount: EUR 5");
}

/// Claim locators fail closed on exclusion, removal, source substitution
/// and stale projection identity — the same guarantees as passage locators —
/// and the v1 archive shape is unchanged (no spans or locators persisted).
#[test]
fn claim_locators_fail_closed_and_the_archive_shape_is_unchanged() {
    let mut d = seeded();
    let id = find_id(&d, "A new departure for Chur");
    let answer = d.answer(FILE, "what changed?", "Local");
    let span = answer.rows[0].active[0].clone();
    assert_eq!(span.value, "12 December at 09:40");
    let loc = serde_json::to_value(&span).unwrap()["locator"].clone();
    assert!(resolve(&d, &loc).is_ok());

    // Exclusion fails closed; re-inclusion resolves again.
    d.review(&id, false).unwrap();
    assert_eq!(
        d.resolve(&loc.to_string()).unwrap_err(),
        "Source is excluded from answers."
    );
    d.review(&id, true).unwrap();
    assert!(resolve(&d, &loc).is_ok());

    // Source substitution fails closed.
    let other = find_id(&d, "Your Alpine passage is booked");
    let mut swapped = loc.clone();
    swapped["source"] = json!(other);
    assert_eq!(
        d.resolve(&swapped.to_string()).unwrap_err(),
        "Mismatched source."
    );

    // A stale projection identity on the claim locator fails closed.
    let mut stale = loc.clone();
    stale["projection"]["version"] = json!(PROJECTION_VERSION + 1);
    assert_eq!(
        d.resolve(&stale.to_string()).unwrap_err(),
        "Stale projection version."
    );

    // Removal fails closed, and the archive keeps its v1 shape.
    let archive = d.archive();
    let parsed: Value = serde_json::from_str(&archive).unwrap();
    assert_eq!(parsed["version"], json!(1));
    for item in parsed["sources"].as_array().unwrap() {
        let keys: Vec<&str> = item
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(keys, ["eml", "reviewed"]);
    }
    d.remove(&id);
    assert_eq!(
        d.resolve(&loc.to_string()).unwrap_err(),
        "Source no longer exists."
    );

    // After a v1 archive restore the reparsed source has the identical
    // projection, so the claim locator resolves again.
    let mut restored = Desk::new();
    restored.restore(&archive).unwrap();
    let r = resolve(&restored, &loc).unwrap();
    assert_eq!(r["meta"]["id"], id);
    assert_eq!(STANDARD.decode(r["eml"].as_str().unwrap()).unwrap(), UPDATE);
    assert_eq!(
        r["span"]["text"].as_str().unwrap(),
        "Your revised departure is 12 December at 09:40."
    );
}
