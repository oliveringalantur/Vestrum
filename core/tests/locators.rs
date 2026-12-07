//! Validated versioned passage locators (the consequence of the MIME
//! projection probe): every passage carries a projection identity (source,
//! version, MIME part, decoded-body digest) and `Desk::resolve` resolves it
//! against the current reviewed source, failing closed on substitution,
//! staleness, exclusion, removal and invalid ranges. All mail is synthetic.
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use vestrum_core::{Desk, NO_BODY_PART, PROJECTION_VERSION, ProjectionId, Source};

fn mail(mid: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: Desk <desk@example.test>\nMessage-ID: <{mid}@example.test>\nSubject: {subject}\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    )
    .into_bytes()
}

fn html_only_mail(mid: &str, subject: &str) -> Vec<u8> {
    format!(
        "From: Desk <desk@example.test>\nMessage-ID: <{mid}@example.test>\nSubject: {subject}\nContent-Type: text/html; charset=\"utf-8\"\n\n<html><body><p>Reference: HT-1. Hidden claims.</p></body></html>"
    )
    .into_bytes()
}

fn hits(d: &Desk, q: &str) -> Vec<Value> {
    serde_json::from_str(&d.passages(q)).unwrap()
}

fn resolve(d: &Desk, loc: &Value) -> Result<Value, String> {
    d.resolve(&loc.to_string())
        .map(|s| serde_json::from_str(&s).unwrap())
}

fn id_of(d: &Desk, subject: &str) -> String {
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

fn body_of(d: &Desk, id: &str) -> String {
    let v: Value = serde_json::from_str(&d.read(id).unwrap()).unwrap();
    v["body"].as_str().unwrap().to_string()
}

/// A passage locator resolves to the original source plus the exact
/// validated highlight, including the canonical raw EML.
#[test]
fn passage_locator_resolves_to_original_plus_validated_highlight() {
    let mut d = Desk::new();
    let raw = mail(
        "loc1",
        "Ledger note",
        "The winter ledger entry is archived here.\n",
    );
    d.import(&raw, false, true).unwrap();
    let found = hits(&d, "winter ledger");
    assert_eq!(found.len(), 1);
    let h = &found[0];
    let loc = &h["locator"];
    assert_eq!(loc["source"], h["source"]);
    assert_eq!(loc["start"], h["start"]);
    assert_eq!(loc["end"], h["end"]);
    assert_eq!(loc["projection"]["version"], PROJECTION_VERSION);
    assert_eq!(loc["projection"]["source"], h["source"]);
    assert_eq!(loc["projection"]["part"], "0");
    // Digest is over the exact decoded body, not the raw bytes.
    let body = body_of(&d, h["source"].as_str().unwrap());
    assert_eq!(
        loc["projection"]["digest"],
        ProjectionId::of(h["source"].as_str().unwrap(), "0", &body).digest
    );
    let r = resolve(&d, loc).unwrap();
    assert_eq!(r["meta"]["id"], h["source"]);
    assert_eq!(r["meta"]["reviewed"], true);
    assert_eq!(r["body"].as_str().unwrap(), body);
    assert_eq!(STANDARD.decode(r["eml"].as_str().unwrap()).unwrap(), raw);
    assert_eq!(r["span"]["text"], h["text"]);
    let start = h["start"].as_u64().unwrap() as usize;
    let end = h["end"].as_u64().unwrap() as usize;
    assert_eq!(&body[start..end], r["span"]["text"].as_str().unwrap());
}

/// A locator must not resolve against a different source: swapping the named
/// source fails closed whether only the top-level field or the whole
/// projection identity is substituted.
#[test]
fn source_substitution_fails_closed() {
    let mut d = Desk::new();
    d.import(
        &mail("subA", "Alpha ledger", "Alpha ledger needle one.\n"),
        false,
        true,
    )
    .unwrap();
    d.import(
        &mail("subB", "Beta ledger", "Beta ledger needle two.\n"),
        false,
        true,
    )
    .unwrap();
    let a = id_of(&d, "Alpha ledger");
    let b = id_of(&d, "Beta ledger");
    let found = hits(&d, "ledger needle");
    assert_eq!(found.len(), 2);
    let h = found.iter().find(|h| h["source"] == a).unwrap();
    let mut loc = h["locator"].clone();

    // Only the top-level source renamed: internal mismatch.
    let mut tampered = loc.clone();
    tampered["source"] = json!(b);
    let err = d.resolve(&tampered.to_string()).unwrap_err();
    assert_eq!(err, "Mismatched source.");

    // Whole identity retargeted to B while A's digest is kept: B's body
    // differs, so the digest check fails closed.
    let mut swapped = loc.clone();
    swapped["source"] = json!(b);
    swapped["projection"]["source"] = json!(b);
    let err = d.resolve(&swapped.to_string()).unwrap_err();
    assert_eq!(err, "Stale projection digest.");

    // The genuine locator still resolves to A's own original bytes.
    let r = resolve(&d, &loc).unwrap();
    assert_eq!(r["meta"]["id"], a);
    assert!(
        STANDARD
            .decode(r["eml"].as_str().unwrap())
            .unwrap()
            .windows(5)
            .any(|w| w == b"Alpha")
    );
    loc["source"] = json!(b);
    loc["projection"]["source"] = json!(b);
    assert!(d.resolve(&loc.to_string()).is_err());
}

/// Two different raw messages (different headers, hence different source
/// ids) with byte-identical bodies keep separate projection identities: the
/// shared digest never merges them, and each locator resolves to its own raw.
#[test]
fn identical_body_from_different_raw_sources_stays_distinct() {
    let mut d = Desk::new();
    let body = "The shared ledger needle is here.\n";
    let raw_a = mail("sameA", "Ledger copy A", body);
    let raw_b = mail("sameB", "Ledger copy B", body);
    d.import(&raw_a, false, true).unwrap();
    d.import(&raw_b, false, true).unwrap();
    let a = id_of(&d, "Ledger copy A");
    let b = id_of(&d, "Ledger copy B");
    assert_ne!(a, b);
    let found = hits(&d, "shared ledger needle");
    assert_eq!(found.len(), 2);
    let ha = found.iter().find(|h| h["source"] == a).unwrap();
    let hb = found.iter().find(|h| h["source"] == b).unwrap();
    // Same decoded body, same digest and part, different source identity.
    assert_eq!(
        ha["locator"]["projection"]["digest"],
        hb["locator"]["projection"]["digest"]
    );
    assert_eq!(ha["locator"]["projection"]["part"], "0");
    assert_ne!(
        ha["locator"]["projection"]["source"],
        hb["locator"]["projection"]["source"]
    );
    let ra = resolve(&d, &ha["locator"]).unwrap();
    let rb = resolve(&d, &hb["locator"]).unwrap();
    assert_eq!(ra["meta"]["id"], a);
    assert_eq!(rb["meta"]["id"], b);
    assert_eq!(STANDARD.decode(ra["eml"].as_str().unwrap()).unwrap(), raw_a);
    assert_eq!(STANDARD.decode(rb["eml"].as_str().unwrap()).unwrap(), raw_b);
    assert_eq!(ra["span"]["text"], rb["span"]["text"]);
    // Cross-naming one field fails closed instead of borrowing the other's
    // identity.
    let mut cross = ha["locator"].clone();
    cross["source"] = json!(b);
    assert_eq!(
        d.resolve(&cross.to_string()).unwrap_err(),
        "Mismatched source."
    );
}

/// Multibyte text keeps exact UTF-8 byte intervals, and any range that cuts
/// inside a character, is empty, reversed, out of body or over the span bound
/// fails closed.
#[test]
fn multibyte_offsets_resolve_and_invalid_ranges_fail_closed() {
    let mut d = Desk::new();
    let body = format!("{}\n\nDeadline: 23 décembre 🎉\n", "Zoë ".repeat(50));
    d.import(&mail("mb1", "Multibyte note", &body), false, true)
        .unwrap();
    let found = hits(&d, "décembre");
    assert_eq!(found.len(), 1);
    let h = &found[0];
    let id = h["source"].as_str().unwrap();
    let decoded = body_of(&d, id);
    assert!(
        decoded[..h["start"].as_u64().unwrap() as usize]
            .chars()
            .count()
            < h["start"].as_u64().unwrap() as usize
    );
    let r = resolve(&d, &h["locator"]).unwrap();
    assert_eq!(r["span"]["text"], h["text"]);
    assert!(
        r["span"]["text"]
            .as_str()
            .unwrap()
            .contains("23 décembre 🎉")
    );

    // A start inside the 4-byte emoji is not a UTF-8 boundary.
    let emoji = decoded.find('🎉').unwrap();
    let mut bad = h["locator"].clone();
    bad["start"] = json!(emoji + 2);
    bad["end"] = json!(emoji + 4);
    assert_eq!(
        d.resolve(&bad.to_string()).unwrap_err(),
        "Invalid span range."
    );
    // Empty span.
    let mut empty = h["locator"].clone();
    empty["end"] = empty["start"].clone();
    assert_eq!(
        d.resolve(&empty.to_string()).unwrap_err(),
        "Invalid span range."
    );
    // Reversed span.
    let mut rev = h["locator"].clone();
    rev["start"] = h["end"].clone();
    rev["end"] = h["start"].clone();
    assert_eq!(
        d.resolve(&rev.to_string()).unwrap_err(),
        "Invalid span range."
    );
    // Beyond the decoded body.
    let mut out = h["locator"].clone();
    out["end"] = json!(decoded.len() + 1);
    assert_eq!(
        d.resolve(&out.to_string()).unwrap_err(),
        "Invalid span range."
    );
    // Over the bounded span cap (window cap), still inside the body.
    let mut d2 = Desk::new();
    let long = format!("{} needle {}", "filler ".repeat(200), "tail ".repeat(200));
    d2.import(&mail("mb2", "Long note", &long), false, true)
        .unwrap();
    let h2 = &hits(&d2, "needle")[0];
    let mut big = h2["locator"].clone();
    big["start"] = json!(0);
    big["end"] = json!(1025);
    assert_eq!(
        d2.resolve(&big.to_string()).unwrap_err(),
        "Invalid span range."
    );
}

/// Stale projection version, MIME part or digest each fail closed with a
/// specific reason; the untampered locator still resolves.
#[test]
fn stale_version_part_and_digest_fail_closed() {
    let mut d = Desk::new();
    d.import(
        &mail("stale", "Stale note", "A stale needle for the archive.\n"),
        false,
        true,
    )
    .unwrap();
    let h = &hits(&d, "stale needle")[0];
    let base = h["locator"].clone();

    let mut v = base.clone();
    v["projection"]["version"] = json!(PROJECTION_VERSION + 1);
    assert_eq!(
        d.resolve(&v.to_string()).unwrap_err(),
        "Stale projection version."
    );

    let mut p = base.clone();
    p["projection"]["part"] = json!(NO_BODY_PART);
    assert_eq!(d.resolve(&p.to_string()).unwrap_err(), "Stale MIME part.");

    let mut g = base.clone();
    let digest = g["projection"]["digest"].as_str().unwrap().to_string();
    let flipped = if digest.starts_with('0') { "1" } else { "0" };
    g["projection"]["digest"] = json!(flipped.to_string() + &digest[1..]);
    assert_eq!(
        d.resolve(&g.to_string()).unwrap_err(),
        "Stale projection digest."
    );

    // Unknown fields are rejected instead of ignored.
    let mut extra = base.clone();
    extra["projection"]["extra"] = json!(1);
    assert_eq!(
        d.resolve(&extra.to_string()).unwrap_err(),
        "Invalid locator."
    );
    // Malformed locator JSON is rejected the same way.
    assert_eq!(d.resolve("{not json").unwrap_err(), "Invalid locator.");
    assert_eq!(d.resolve("[]").unwrap_err(), "Invalid locator.");

    assert!(resolve(&d, &base).is_ok());
}

/// Exclusion, deletion and archive restore: resolve fails closed while the
/// source is excluded or removed, and recovers after a v1 archive restore
/// (raw bytes and review state survive, so the projection is identical).
#[test]
fn exclude_delete_restore_fail_closed_then_recover() {
    let mut d = Desk::new();
    let raw = mail("life", "Lifecycle note", "The lifecycle needle is here.\n");
    d.import(&raw, false, true).unwrap();
    let id = id_of(&d, "Lifecycle note");
    let loc = hits(&d, "lifecycle needle")[0]["locator"].clone();
    assert!(resolve(&d, &loc).is_ok());

    d.review(&id, false).unwrap();
    assert_eq!(
        d.resolve(&loc.to_string()).unwrap_err(),
        "Source is excluded from answers."
    );

    d.review(&id, true).unwrap();
    assert!(resolve(&d, &loc).is_ok());

    let archive = d.archive();
    assert_eq!(
        json!(1),
        serde_json::from_str::<Value>(&archive).unwrap()["version"]
    );
    d.remove(&id);
    assert_eq!(
        d.resolve(&loc.to_string()).unwrap_err(),
        "Source no longer exists."
    );

    let mut restored = Desk::new();
    restored.restore(&archive).unwrap();
    // Canonical raw EML and the v1 archive stay readable, and the locator
    // resolves again against the reparsed identical source.
    let r = resolve(&restored, &loc).unwrap();
    assert_eq!(r["meta"]["id"], id);
    assert_eq!(STANDARD.decode(r["eml"].as_str().unwrap()).unwrap(), raw);
    let s = loc["start"].as_u64().unwrap() as usize;
    let e = loc["end"].as_u64().unwrap() as usize;
    assert_eq!(
        r["span"]["text"].as_str().unwrap(),
        &body_of(&restored, &id)[s..e]
    );
    assert!(restored.read(&id).is_ok());
    assert_eq!(restored.archive(), archive);
}

/// An arbitrary mbox import: every passage from every message resolves, and
/// the HTML-only message (no text body) contributes no passages and its
/// "none" part identity is explicit.
#[test]
fn arbitrary_mbox_mailbox_resolves_every_passage() {
    let mut d = Desk::new();
    let m1 = mail(
        "box1",
        "Mbox one",
        "The harbor needle is in the first box.\n",
    );
    let m2 = mail("box2", "Mbox deux", "Deadline: 23 décembre à Paris 🎉\n");
    let m3 = html_only_mail("box3", "Mbox html only");
    let mut box_bytes = b"From desk Sat Dec 06 00:00:00 2026\n".to_vec();
    box_bytes.extend(&m1);
    box_bytes.extend(b"\nFrom desk Sat Dec 06 01:00:00 2026\n");
    box_bytes.extend(&m2);
    box_bytes.extend(b"\nFrom desk Sat Dec 06 02:00:00 2026\n");
    box_bytes.extend(&m3);
    box_bytes.extend(b"\n");
    assert_eq!(d.import(&box_bytes, true, true), Ok(3));

    let html_id = id_of(&d, "Mbox html only");
    // No text body selected: explicit "none" part identity, empty body.
    let src = Source::parse(m3.clone(), true).unwrap();
    assert_eq!(src.projection.part, NO_BODY_PART);
    assert_eq!(src.projection.version, PROJECTION_VERSION);
    assert_eq!(src.body, "");
    assert_eq!(
        src.projection.digest,
        ProjectionId::of(&src.meta.id, NO_BODY_PART, "").digest
    );

    for q in ["harbor needle", "décembre"] {
        let found = hits(&d, q);
        assert!(!found.is_empty(), "query {q}");
        for h in &found {
            assert_ne!(h["source"], html_id, "no-body source yields no passages");
            let r = resolve(&d, &h["locator"]).unwrap();
            assert_eq!(r["span"]["text"], h["text"]);
            let id = h["source"].as_str().unwrap();
            let body = body_of(&d, id);
            let s = h["start"].as_u64().unwrap() as usize;
            let e = h["end"].as_u64().unwrap() as usize;
            assert_eq!(&body[s..e], r["span"]["text"].as_str().unwrap());
        }
    }
    assert_eq!(hits(&d, "Hidden claims"), Vec::<Value>::new());

    // A forged locator for the no-body source fails closed on the empty span.
    let forged = json!({
        "source": html_id,
        "projection": {"version": PROJECTION_VERSION, "source": html_id, "part": NO_BODY_PART, "digest": src.projection.digest},
        "start": 0,
        "end": 0,
    });
    assert_eq!(
        d.resolve(&forged.to_string()).unwrap_err(),
        "Invalid span range."
    );
    // ...and a locator claiming a different part for it is stale.
    let mut wrong_part = forged.clone();
    wrong_part["projection"]["part"] = json!("0");
    wrong_part["end"] = json!(1);
    assert_eq!(
        d.resolve(&wrong_part.to_string()).unwrap_err(),
        "Stale MIME part."
    );
}
