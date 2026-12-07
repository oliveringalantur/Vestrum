//! Narrow regression guards for the fail-closed lexical passage semantics:
//! exact identifier/amount sequences, over-limit queries, phrase order and
//! multiplicity, and window-split boundaries. Complements passages.rs.
use serde_json::Value;
use vestrum_core::Desk;

fn mail(mid: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: Desk <desk@example.test>\nMessage-ID: <{mid}@example.test>\nSubject: {subject}\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    )
    .into_bytes()
}

fn desk_of(bodies: &[(&str, &str)]) -> Desk {
    let mut d = Desk::new();
    for (i, (subject, body)) in bodies.iter().enumerate() {
        d.import(&mail(&format!("g{i}"), subject, body), false, true)
            .unwrap();
    }
    d
}

fn hits(d: &Desk, q: &str) -> Vec<Value> {
    serde_json::from_str(&d.passages(q)).unwrap()
}

fn texts(d: &Desk, q: &str) -> Vec<String> {
    hits(d, q)
        .iter()
        .map(|h| h["text"].as_str().unwrap().to_string())
        .collect()
}

/// HX-7028 must not match "HX" plus "PR-7028"; the exact compounds do match.
#[test]
fn identifier_sequence_does_not_match_disconnected_terms() {
    let d = desk_of(&[(
        "Inventory",
        "The HX shelves are full. Store service order PR-7028 by the window.\n",
    )]);
    assert_eq!(d.passages("HX-7028"), "[]");
    assert_eq!(d.passages("HX-7012"), "[]");
    let found = texts(&d, "PR-7028");
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("PR-7028"));
    // A plain single term stays tolerant.
    let found = texts(&d, "HX");
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("HX shelves"));
}

/// EUR 49.95 must not match "EUR 49" plus a separate "95", and a
/// punctuation-changed amount (49,95) is a different token than 49.95.
#[test]
fn amount_must_match_as_one_token() {
    let d = desk_of(&[
        (
            "Fees",
            "The annual fee is EUR 49. We counted 95 members at the last meeting.\n",
        ),
        (
            "Workshop",
            "The workshop costs EUR 49.95, including materials.\n",
        ),
    ]);
    let found = texts(&d, "EUR 49.95");
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("EUR 49.95"));
    let found = texts(&d, "EUR 49");
    assert_eq!(found.len(), 1);
    assert!(found[0].contains("EUR 49."));
    assert_eq!(d.passages("EUR 49,95"), "[]");
    assert_eq!(d.passages("EUR 4995"), "[]");
    // The disconnected-amount mail alone must not satisfy the exact amount.
    let only_fees = desk_of(&[(
        "Fees",
        "The annual fee is EUR 49. We counted 95 members at the last meeting.\n",
    )]);
    assert_eq!(only_fees.passages("EUR 49.95"), "[]");
}

/// Over-limit queries return nothing instead of being truncated into the
/// prefix question, and allocation is bounded before tokenization.
#[test]
fn over_limit_queries_are_not_truncated_into_other_questions() {
    let body = format!(
        "{} end\n",
        (0..32)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" ")
    );
    let d = desk_of(&[("Words", &body)]);
    // 32 terms: within the cap, answered.
    let q32 = (0..32)
        .map(|i| format!("w{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(hits(&d, &q32).len(), 1);
    // 33 terms: over the cap, fail closed even though the first 32 match.
    let q33 = (0..33)
        .map(|i| format!("w{i}"))
        .collect::<Vec<_>>()
        .join(" ");
    assert_eq!(d.passages(&q33), "[]");
    // Over the byte cap: "needle" plus a huge tail must not reduce to "needle".
    let d2 = desk_of(&[("Needle", "Please needle the haystack.\n")]);
    let huge = format!("needle {}", "x".repeat(5000));
    assert!(huge.len() > 4096);
    assert_eq!(d2.passages(&huge), "[]");
    assert_eq!(hits(&d2, "needle").len(), 1);
}

/// Phrase ranking uses true consecutive order and multiplicity, not a
/// substring of a joined token string.
#[test]
fn phrase_ranking_keeps_order_and_multiplicity() {
    let d = desk_of(&[
        ("Scattered", "alpha gamma beta here\n"),
        ("Consecutive", "xx beta alpha yy\n"),
    ]);
    let found = hits(&d, "beta alpha");
    assert_eq!(found.len(), 2);
    assert!(found[0]["text"].as_str().unwrap().contains("beta alpha"));

    let d2 = desk_of(&[
        ("Single", "the induction loop is ready\n"),
        ("Repeated", "loop loop done\n"),
    ]);
    let found = hits(&d2, "loop loop");
    assert_eq!(found.len(), 2);
    assert_eq!(found[0]["text"].as_str().unwrap(), "loop loop done");
}

/// A window split inside one giant identifier must not yield an exact
/// identifier from its suffix or prefix; other paragraphs still match.
#[test]
fn window_splits_do_not_manufacture_identifiers() {
    let giant = format!("{}-7028{}", "Z".repeat(1200), "Z".repeat(1200));
    let body = format!("{giant}\n\nneedle here\n");
    let d = desk_of(&[("Giant", &body)]);
    assert_eq!(d.passages("7028"), "[]");
    // Documented limit: a single word longer than the window cap is
    // unmatchable, because every chunk of it loses its edge tokens.
    assert_eq!(d.passages("zzz"), "[]");
    let found = texts(&d, "needle");
    assert_eq!(found.len(), 1);
    assert_eq!(found[0], "needle here");
}

/// Plain single-term and ordinary text queries stay tolerant.
#[test]
fn plain_term_queries_stay_tolerant() {
    let d = desk_of(&[("Keys", "Bring both brass keys.\n")]);
    for q in ["keys", "KEYS", "brass keys", "both brass keys"] {
        let found = hits(&d, q);
        assert_eq!(found.len(), 1, "query {q:?}");
        let h = &found[0];
        let id = h["source"].as_str().unwrap();
        let start = h["start"].as_u64().unwrap() as usize;
        let end = h["end"].as_u64().unwrap() as usize;
        let body: Value = serde_json::from_str(&d.read(id).unwrap()).unwrap();
        assert_eq!(
            &body["body"].as_str().unwrap()[start..end],
            h["text"].as_str().unwrap()
        );
    }
}
