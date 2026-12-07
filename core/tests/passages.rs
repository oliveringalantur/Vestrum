//! Passage retrieval over reviewed correspondence that has no structured
//! fields or Reference. All mail is synthetic and non-travel: inline notes
//! plus the repository's own library, newsletter, atelier and invoice
//! fixtures.
use serde_json::Value;
use vestrum_core::Desk;

const NEWSLETTER: &[u8] = include_bytes!("../../fixtures/mail/newsletter.eml");
const LIBRARY: &[u8] = include_bytes!("../../fixtures/mail/library.eml");
const REFUND: &[u8] = include_bytes!("../../fixtures/mail/refund.eml");
const INVOICE: &[u8] = include_bytes!("../../fixtures/challenge/invoice.eml");
const UNKNOWN: &[u8] = include_bytes!("../../fixtures/challenge/unknown.eml");

fn mail(address: &str, mid: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: Desk <{address}>\nMessage-ID: <{mid}@{address}>\nSubject: {subject}\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    )
    .into_bytes()
}

fn hits(d: &Desk, q: &str) -> Vec<Value> {
    serde_json::from_str(&d.passages(q)).unwrap()
}

fn body_of(d: &Desk, id: &str) -> String {
    let v: Value = serde_json::from_str(&d.read(id).unwrap()).unwrap();
    v["body"].as_str().unwrap().to_string()
}

fn source_of(d: &Desk, subject: &str) -> String {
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

/// Every passage must be exactly {source,start,end,text,locator} and an exact
/// slice of the decoded body: no fabricated quotes, valid UTF-8 byte interval.
/// The locator schema changed deliberately: each passage now also carries its
/// versioned projection identity (source, version, MIME part, body digest) so
/// the span can be validated against the current reviewed source via
/// Desk::resolve. The approved eval fixtures are unaffected: the evaluation
/// binaries read only source/start/end/text. The locator must mirror the
/// passage span and resolve to the same text.
fn assert_exact(d: &Desk, hits: &[Value]) {
    for h in hits {
        let keys: Vec<&str> = h.as_object().unwrap().keys().map(String::as_str).collect();
        assert_eq!(keys, ["end", "locator", "source", "start", "text"]);
        let id = h["source"].as_str().unwrap();
        let start = h["start"].as_u64().unwrap() as usize;
        let end = h["end"].as_u64().unwrap() as usize;
        let text = h["text"].as_str().unwrap();
        let body = body_of(d, id);
        assert_eq!(&body[start..end], text);
        assert_eq!(&body.as_bytes()[start..end], text.as_bytes());
        let loc = h["locator"].as_object().unwrap();
        let loc_keys: Vec<&str> = loc.keys().map(String::as_str).collect();
        assert_eq!(loc_keys, ["end", "projection", "source", "start"]);
        assert_eq!(loc["source"], h["source"]);
        assert_eq!(loc["start"], h["start"]);
        assert_eq!(loc["end"], h["end"]);
        let proj = loc["projection"].as_object().unwrap();
        let proj_keys: Vec<&str> = proj.keys().map(String::as_str).collect();
        assert_eq!(proj_keys, ["digest", "part", "source", "version"]);
        assert_eq!(proj["source"], h["source"]);
        assert_ne!(proj["part"], "none");
        // The locator resolves against the current reviewed source and
        // yields the same validated highlight.
        let resolved: Value =
            serde_json::from_str(&d.resolve(&h["locator"].to_string()).unwrap()).unwrap();
        assert_eq!(resolved["meta"]["id"], id);
        assert_eq!(resolved["span"]["text"], text);
        assert_eq!(resolved["span"]["start"], h["start"]);
        assert_eq!(resolved["span"]["end"], h["end"]);
        assert_eq!(resolved["body"].as_str().unwrap(), body);
    }
}

fn has_token(text: &str, tok: &str) -> bool {
    text.split(|c: char| !c.is_alphanumeric())
        .any(|w| w.eq_ignore_ascii_case(tok))
}

#[test]
fn exact_identifier_returns_the_byte_exact_supporting_paragraph() {
    let mut d = Desk::new();
    d.import(REFUND, false, true).unwrap();
    d.import(LIBRARY, false, true).unwrap();
    let found = hits(&d, "RT-61");
    assert_exact(&d, &found);
    assert!(!found.is_empty());
    let refund = source_of(&d, "Return received at our atelier");
    assert_eq!(found[0]["source"], refund);
    let text = found[0]["text"].as_str().unwrap();
    assert!(text.contains("Reference: RT-61"));
    // Focused, not the whole body.
    let start = found[0]["start"].as_u64().unwrap() as usize;
    let end = found[0]["end"].as_u64().unwrap() as usize;
    assert!(end - start < body_of(&d, &refund).len());
    // The hard numeric token is present exactly in every returned window.
    for h in &found {
        assert!(has_token(h["text"].as_str().unwrap(), "rt"));
        assert!(has_token(h["text"].as_str().unwrap(), "61"));
    }
}

#[test]
fn phrase_queries_prefer_the_window_containing_the_exact_phrase() {
    let mut d = Desk::new();
    d.import(
        &mail(
            "orders@example.test",
            "p1",
            "Order notes",
            "The scarf arrived late on Tuesday.\n\nThe parcel arrived, the scarf did not.\n\nReference: SC-1\n",
        ),
        false,
        true,
    )
    .unwrap();
    let found = hits(&d, "scarf arrived");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 2);
    assert!(
        found[0]["text"]
            .as_str()
            .unwrap()
            .starts_with("The scarf arrived late")
    );
    assert!(found[1]["text"].as_str().unwrap().contains("arrived"));
    assert!(found[1]["text"].as_str().unwrap().contains("scarf"));
}

#[test]
fn numeric_and_identifier_mismatches_fail_closed() {
    let mut d = Desk::new();
    d.import(INVOICE, false, true).unwrap();
    d.import(UNKNOWN, false, false).unwrap();
    d.import(REFUND, false, true).unwrap();
    d.import(
        &mail(
            "orders@example.test",
            "near",
            "Near miss",
            "Reference: SC-12\nAmount: EUR 10\n",
        ),
        false,
        true,
    )
    .unwrap();
    // 999 exists only in the unreviewed source.
    assert_eq!(d.passages("EUR 999"), "[]");
    // A near-miss amount is not a match.
    assert_eq!(d.passages("EUR 49"), "[]");
    // A digit inside a longer token ("12") is not the token "1".
    assert_eq!(d.passages("SC-1"), "[]");
    // An identifier literal must match adjacently: PO-77 is not AB-77.
    d.import(
        &mail(
            "orders@example.test",
            "po",
            "Purchase order",
            "File order PO-77 near the window.\n",
        ),
        false,
        true,
    )
    .unwrap();
    assert_eq!(d.passages("AB-77"), "[]");
    let found = hits(&d, "PO-77");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 1);
    assert!(found[0]["text"].as_str().unwrap().contains("PO-77"));
    let found = hits(&d, "SC-12");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 1);
    assert!(found[0]["text"].as_str().unwrap().contains("SC-12"));
    let found = hits(&d, "EUR 37,50");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 1);
    assert!(found[0]["text"].as_str().unwrap().contains("EUR 37,50"));
    let found = hits(&d, "EUR 48");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 1);
    assert!(
        found[0]["text"]
            .as_str()
            .unwrap()
            .contains("Amount: EUR 48")
    );
}

#[test]
fn unreviewed_sources_are_excluded_from_results() {
    let mut d = Desk::new();
    d.import(
        &mail(
            "loans@example.test",
            "a",
            "Open ledger",
            "The ledger is open for winter.\n",
        ),
        false,
        true,
    )
    .unwrap();
    d.import(
        &mail(
            "loans@example.test",
            "b",
            "Hidden ledger",
            "The ledger is closed for winter.\n",
        ),
        false,
        false,
    )
    .unwrap();
    let found = hits(&d, "ledger");
    assert_exact(&d, &found);
    assert!(!found.is_empty());
    let reviewed = source_of(&d, "Open ledger");
    for h in &found {
        assert_eq!(h["source"], reviewed);
    }
}

#[test]
fn correspondence_without_reference_or_fields_is_retrievable() {
    let mut d = Desk::new();
    d.import(NEWSLETTER, false, true).unwrap();
    // No Reference line, so the newsletter files no claims and no file.
    assert!(d.snapshot()["files"].as_array().unwrap().is_empty());
    let found = hits(&d, "book fair");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 1);
    assert!(found[0]["text"].as_str().unwrap().contains("book fair"));
}

#[test]
fn weak_partial_matches_are_suppressed() {
    let mut d = Desk::new();
    d.import(
        &mail(
            "orders@example.test",
            "full",
            "Full note",
            "The wool scarf arrived at the atelier.\n",
        ),
        false,
        true,
    )
    .unwrap();
    d.import(
        &mail(
            "orders@example.test",
            "pair",
            "Pair note",
            "Wool and scarf are separate words here.\n",
        ),
        false,
        true,
    )
    .unwrap();
    d.import(
        &mail(
            "orders@example.test",
            "partial",
            "Partial note",
            "A wool note for the file.\n",
        ),
        false,
        true,
    )
    .unwrap();
    let found = hits(&d, "wool scarf arrived");
    assert_exact(&d, &found);
    // Only the complete-coverage window survives; 2-of-3 is a weak partial.
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["source"], source_of(&d, "Full note"));
}

#[test]
fn results_are_deterministic_and_capped_at_eight() {
    let mut d = Desk::new();
    let mut raws = Vec::new();
    for i in 0..12 {
        let raw = mail(
            "archive@example.test",
            &format!("m{i}"),
            &format!("Ledger note {i}"),
            "The winter ledger entry is archived here.\n",
        );
        raws.push(raw.clone());
        d.import(&raw, false, true).unwrap();
    }
    let first = d.passages("winter ledger");
    assert_eq!(d.passages("winter ledger"), first);
    let found = hits(&d, "winter ledger");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 8);
    // Arrival order does not change the answer.
    let mut other = Desk::new();
    for raw in raws.iter().rev() {
        other.import(raw, false, true).unwrap();
    }
    assert_eq!(other.passages("winter ledger"), first);
}

#[test]
fn huge_lines_are_chunked_and_stay_exact() {
    let mut d = Desk::new();
    let mut line = "filler ".repeat(40_000);
    line.push_str(" needle ");
    line.push_str(&"filler ".repeat(40_000));
    d.import(
        &mail("archive@example.test", "big", "Huge line", &line),
        false,
        true,
    )
    .unwrap();
    let found = hits(&d, "needle");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 1);
    let start = found[0]["start"].as_u64().unwrap() as usize;
    let end = found[0]["end"].as_u64().unwrap() as usize;
    assert!(end - start <= 1024);
    assert!(found[0]["text"].as_str().unwrap().contains("needle"));
}

#[test]
fn oversized_paragraphs_split_into_bounded_line_windows() {
    let mut d = Desk::new();
    let body = format!(
        "{}\n{}\n{}",
        "alpha ".repeat(150),
        "beta needle ".repeat(80),
        "gamma ".repeat(150)
    );
    d.import(
        &mail("archive@example.test", "para", "Big paragraph", &body),
        false,
        true,
    )
    .unwrap();
    let found = hits(&d, "needle");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 1);
    let text = found[0]["text"].as_str().unwrap();
    let start = found[0]["start"].as_u64().unwrap() as usize;
    let end = found[0]["end"].as_u64().unwrap() as usize;
    assert!(end - start <= 1024);
    assert!(text.contains("needle"));
    assert!(!text.contains("alpha"));
}

#[test]
fn multibyte_text_keeps_exact_utf8_byte_intervals() {
    let mut d = Desk::new();
    let body = format!("{}\n\nDeadline: 23 décembre\n", "Zoë ".repeat(50));
    d.import(
        &mail("orders@example.test", "mb", "Multibyte note", &body),
        false,
        true,
    )
    .unwrap();
    let found = hits(&d, "décembre");
    assert_exact(&d, &found);
    assert_eq!(found.len(), 1);
    let h = &found[0];
    assert!(h["text"].as_str().unwrap().contains("23 décembre"));
    let start = h["start"].as_u64().unwrap() as usize;
    let end = h["end"].as_u64().unwrap() as usize;
    let body = body_of(&d, h["source"].as_str().unwrap());
    // Offsets are UTF-8 bytes, not chars: multibyte text precedes the match.
    assert!(body[..start].chars().count() < start);
    assert_eq!(
        &body.as_bytes()[start..end],
        h["text"].as_str().unwrap().as_bytes()
    );
}

#[test]
fn queries_without_matching_tokens_return_no_passages() {
    let mut d = Desk::new();
    d.import(REFUND, false, true).unwrap();
    assert_eq!(d.passages(""), "[]");
    assert_eq!(d.passages("!!! ..."), "[]");
    assert_eq!(d.passages("zzz qqq"), "[]");
}

#[test]
fn legacy_search_still_returns_source_metadata() {
    let mut d = Desk::new();
    d.import(REFUND, false, true).unwrap();
    let found: Vec<Value> = serde_json::from_str(&d.search("wool scarf")).unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["subject"], "Return received at our atelier");
    assert!(found[0].get("text").is_none());
}
