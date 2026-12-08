//! Reference-scoped Ask candidate preparation (`passages::rank_for_ask` via
//! `Desk::splash_prepare`): the parsed unique `Reference` of a reviewed
//! document anchors the candidate scope, informative query terms are ranked
//! inside the matched original, and wrong-account/wrong-id, mixed-reference,
//! quoted/forwarded, ambiguous, numeric-anchor and sensitive cases stay
//! protected. Includes a lock on the worker-study (git 8a04b54) measurement
//! over fixtures extracted verbatim into `fixtures/reference-study/`.
//! All mail is synthetic (`example.test` domains, outside the rail demo).
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use vestrum_core::Desk;

// ---------- synthetic guard mail ----------

fn mail(from: &str, mid: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: {from}\nMessage-ID: <{mid}>\nSubject: {subject}\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    )
    .into_bytes()
}

const CONFIRM: &str = "Dear Robin,\n\nYour booking reference is BH-4242.\n\nDeparture: 08:00 on 3 March 2027\n\nAmount: EUR 120.00\n";
const REVISION: &str = "Reference: BH-4242\n\nRevision: Replaces prior details\n\nYour revised departure is 18:20 on 3 March 2027.\n\nAmount: EUR 140.00\n";
const WRONGACCT: &str = "Dear Robin,\n\nYour booking reference is BH-4243.\n\nDeparture: 07:05 on 3 March 2027\n\nAmount: EUR 39.00\n";

fn seeded() -> Desk {
    let mut d = Desk::new();
    d.import(
        &mail(
            "Boathouse <rentals@boathouse.example.test>",
            "bh-confirm@boathouse.example.test",
            "Booking confirmation BH-4242",
            CONFIRM,
        ),
        false,
        true,
    )
    .unwrap();
    d.import(
        &mail(
            "Boathouse <rentals@boathouse.example.test>",
            "bh-revision@boathouse.example.test",
            "Revision BH-4242",
            REVISION,
        ),
        false,
        true,
    )
    .unwrap();
    d.import(
        &mail(
            "Boathouse Guest <guest@boathouse.example.test>",
            "bh-wrong@boathouse.example.test",
            "Booking confirmation BH-4243",
            WRONGACCT,
        ),
        false,
        true,
    )
    .unwrap();
    d
}

fn prepare(d: &Desk, q: &str) -> Value {
    serde_json::from_str(&d.splash_prepare(q, "default").unwrap()).unwrap()
}

fn texts(p: &Value) -> Vec<String> {
    p["excerpts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["text"].as_str().unwrap().to_string())
        .collect()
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

/// Every prepared excerpt must be an exact slice of a reviewed source body
/// and its locator must resolve against the current desk.
fn assert_excerpts_grounded(d: &Desk, p: &Value) {
    for e in p["excerpts"].as_array().unwrap() {
        let id = e["source"].as_str().unwrap();
        let start = e["start"].as_u64().unwrap() as usize;
        let end = e["end"].as_u64().unwrap() as usize;
        let text = e["text"].as_str().unwrap();
        let v: Value = serde_json::from_str(&d.read(id).unwrap()).unwrap();
        assert_eq!(&v["body"].as_str().unwrap()[start..end], text);
        assert_eq!(v["meta"]["reviewed"], true);
        let loc = serde_json::to_string(&e["locator"]).unwrap();
        let r: Value = serde_json::from_str(&d.resolve(&loc).unwrap()).unwrap();
        assert_eq!(r["span"]["text"].as_str().unwrap(), text);
    }
}

// ---------- guard contracts ----------

#[test]
fn reference_scope_finds_values_separated_from_the_reference() {
    let d = seeded();
    let p = prepare(&d, "What is the current departure for booking BH-4242?");
    assert_excerpts_grounded(&d, &p);
    let t = texts(&p);
    // Answerable: the revised and the superseded value, each in a paragraph
    // separate from the reference, are both retrieved.
    assert!(t.iter().any(|x| x.contains("18:20")), "{t:?}");
    assert!(t.iter().any(|x| x.contains("08:00")), "{t:?}");
    // Scope-bearing provenance is reserved: some excerpt carries the exact
    // reference token.
    assert!(t.iter().any(|x| x.contains("BH-4242")), "{t:?}");
    // Wrong account / wrong id stays out.
    assert!(!t.iter().any(|x| x.contains("07:05")), "{t:?}");
    assert!(!t.iter().any(|x| x.contains("EUR 39.00")), "{t:?}");
    assert!(p["excerpts"].as_array().unwrap().len() <= 6);
}

#[test]
fn numeric_anchors_other_than_the_reference_are_never_relaxed() {
    let d = seeded();
    // Positive control: amounts are found through the scope.
    let p = prepare(&d, "What amount is on record for BH-4242?");
    let t = texts(&p);
    assert!(t.iter().any(|x| x.contains("EUR 140.00")), "{t:?}");
    assert!(t.iter().any(|x| x.contains("EUR 120.00")), "{t:?}");
    assert!(!t.iter().any(|x| x.contains("EUR 39.00")), "{t:?}");
    // "39.00" is a hard token that is not the parsed reference: no scoped
    // window contains it, so the query fails closed instead of relaxing it.
    assert!(
        d.splash_prepare(
            "What amount is on record for BH-4242 in EUR 39.00?",
            "default"
        )
        .is_err()
    );
    // Unknown hard token: fail closed as well.
    assert!(
        d.splash_prepare("What platform applies for BH-4242 at 99:99?", "default")
            .is_err()
    );
}

#[test]
fn mixed_reference_query_stays_strict() {
    let d = seeded();
    // Two distinct reference-matching hard tokens: no scope merge, and no
    // window contains both, so nothing is prepared.
    assert!(
        d.splash_prepare("Compare the departures for BH-4242 and BH-4243?", "default")
            .is_err()
    );
}

#[test]
fn ambiguous_reference_document_cannot_anchor_scope() {
    let mut d = seeded();
    d.import(
        &mail(
            "Mixed Desk <mixed@boathouse.example.test>",
            "mixed@boathouse.example.test",
            "Two references in one note",
            "Reference: BH-1111\n\nYour booking reference is BH-2222.\n\nDeparture: 10:00 on 4 April 2027\n",
        ),
        false,
        true,
    )
    .unwrap();
    // The parser cleared the ambiguous reference, so the separated value
    // window must not be relaxed into scope; only the in-window reference
    // line itself can match.
    let p = prepare(&d, "What is the departure for BH-1111?");
    let t = texts(&p);
    assert!(!t.iter().any(|x| x.contains("10:00")), "{t:?}");
}

#[test]
fn oversized_reference_value_is_not_an_anchor() {
    let mut d = seeded();
    let long = format!("{}9", "X".repeat(295)); // >240 bytes and digit-bearing
    d.import(
        &mail(
            "Boathouse <rentals@boathouse.example.test>",
            "long@boathouse.example.test",
            "Overlong reference",
            &format!("Reference: {long}\n\nDeparture: 11:11 on 5 May 2027\n"),
        ),
        false,
        true,
    )
    .unwrap();
    let p = prepare(&d, &format!("What is the departure for {long}?"));
    let t = texts(&p);
    assert!(!t.iter().any(|x| x.contains("11:11")), "{t:?}");
}

#[test]
fn quoted_or_forwarded_reference_cannot_anchor_scope() {
    let mut d = seeded();
    d.import(
        &mail(
            "Robin <robin@boathouse.example.test>",
            "fwd@boathouse.example.test",
            "Fwd: your booking",
            "FYI\n\n-----Original Message-----\nFrom: Boathouse <rentals@boathouse.example.test>\n\nYour booking reference is BH-4242.\n\nDeparture: 09:00 on 3 March 2027\n",
        ),
        false,
        true,
    )
    .unwrap();
    let p = prepare(&d, "What is the current departure for BH-4242?");
    let t = texts(&p);
    // The real scoped originals are retrieved...
    assert!(t.iter().any(|x| x.contains("18:20")), "{t:?}");
    // ...but the quoted/forwarded value paragraph cannot be relaxed into
    // scope (the forward has no parsed reference of its own).
    assert!(!t.iter().any(|x| x.contains("09:00")), "{t:?}");
}

#[test]
fn same_reference_from_a_different_sender_stays_strict() {
    let mut d = seeded();
    d.import(
        &mail(
            "Other Marina <ops@othermarina.example.test>",
            "om@othermarina.example.test",
            "Also BH-4242",
            "Reference: BH-4242\n\nDeparture: 23:30 on 3 March 2027\n",
        ),
        false,
        true,
    )
    .unwrap();
    // The reference is shared across two file scopes (sender addresses), so it
    // is ambiguous as a scope anchor: no relaxation.
    let p = prepare(&d, "What is the departure for BH-4242?");
    let t = texts(&p);
    assert!(!t.iter().any(|x| x.contains("23:30")), "{t:?}");
}

#[test]
fn sensitive_passages_inside_the_scope_stay_excluded() {
    let mut d = seeded();
    d.import(
        &mail(
            "Boathouse <rentals@boathouse.example.test>",
            "bank@boathouse.example.test",
            "Payment details BH-4242",
            "Reference: BH-4242\n\nIBAN: DE89 3704 0044 0532 0130 00\n\nAmount: EUR 99.00\n",
        ),
        false,
        true,
    )
    .unwrap();
    let p = prepare(&d, "What amount is on record for BH-4242?");
    assert_excerpts_grounded(&d, &p);
    let joined = texts(&p).join("\n");
    assert!(!joined.contains("DE89"), "{joined}");
    assert!(!joined.to_lowercase().contains("iban"), "{joined}");
    assert!(joined.contains("EUR 140.00"), "{joined}");
}

#[test]
fn unreviewed_scope_docs_are_never_candidates() {
    let mut d = seeded();
    d.import(
        &mail(
            "Boathouse <rentals@boathouse.example.test>",
            "unrev@boathouse.example.test",
            "Unreviewed note BH-4242",
            "Reference: BH-4242\n\nDeparture: 06:06 on 3 March 2027\n",
        ),
        false,
        false,
    )
    .unwrap();
    let p = prepare(&d, "What is the current departure for BH-4242?");
    let t = texts(&p);
    assert!(!t.iter().any(|x| x.contains("06:06")), "{t:?}");
}

#[test]
fn exclusion_repeated_import_reversed_arrival_and_archive_replay_agree() {
    let mails = [
        mail(
            "Boathouse <rentals@boathouse.example.test>",
            "bh-confirm@boathouse.example.test",
            "Booking confirmation BH-4242",
            CONFIRM,
        ),
        mail(
            "Boathouse <rentals@boathouse.example.test>",
            "bh-revision@boathouse.example.test",
            "Revision BH-4242",
            REVISION,
        ),
        mail(
            "Boathouse Guest <guest@boathouse.example.test>",
            "bh-wrong@boathouse.example.test",
            "Booking confirmation BH-4243",
            WRONGACCT,
        ),
    ];
    let q = "What is the current departure for booking BH-4242?";
    let mut d = seeded();
    let base = texts(&prepare(&d, q));

    // Reversed arrival order gives the same excerpts.
    let mut d_rev = Desk::new();
    for m in mails.iter().rev() {
        d_rev.import(m, false, true).unwrap();
    }
    assert_eq!(texts(&prepare(&d_rev, q)), base);

    // Repeated import of identical bytes adds nothing and changes nothing.
    assert_eq!(d.import(&mails[0], false, true).unwrap(), 0);
    assert_eq!(texts(&prepare(&d, q)), base);

    // Excluding the revision removes its evidence from Ask and from search.
    let rev_id = find_id(&d, "Revision BH-4242");
    let archive_before = d.archive();
    d.review(&rev_id, false).unwrap();
    let after = texts(&prepare(&d, q));
    assert!(!after.iter().any(|x| x.contains("18:20")), "{after:?}");
    assert!(after.iter().any(|x| x.contains("08:00")), "{after:?}");
    let hits: Vec<Value> = serde_json::from_str(&d.passages("revised departure BH-4242")).unwrap();
    assert!(hits.iter().all(|h| h["source"] != rev_id));

    // Archive replay of the excluded state keeps it excluded...
    let mut d2 = Desk::new();
    d2.restore(&d.archive()).unwrap();
    assert_eq!(texts(&prepare(&d2, q)), after);
    // ...and replaying the pre-exclusion archive restores the evidence.
    let mut d3 = Desk::new();
    d3.restore(&archive_before).unwrap();
    assert_eq!(texts(&prepare(&d3, q)), base);
}

// ---------- worker-study (8a04b54) measurement lock ----------

#[derive(Deserialize)]
struct CorpusFile {
    docs: Vec<CorpusDoc>,
}
#[derive(Deserialize)]
struct CorpusDoc {
    id: String,
    #[serde(rename = "from")]
    from: String,
    date: String,
    subject: String,
    mid: String,
    #[serde(rename = "inReplyTo")]
    in_reply_to: Option<String>,
    reviewed: bool,
    body: String,
}
#[derive(Deserialize)]
struct CasesFile {
    cases: Vec<Case>,
}
#[derive(Deserialize)]
struct Case {
    id: String,
    question: String,
    #[serde(default)]
    required: Vec<Required>,
    #[serde(rename = "wrongScope", default)]
    wrong_scope: Vec<String>,
    #[serde(default)]
    unreviewed: Vec<String>,
}
#[derive(Deserialize)]
struct Required {
    doc: String,
    needle: String,
}

const CORPUS_DEV: &str = include_str!("../../fixtures/reference-study/corpus-dev.json");
const CORPUS_HELDOUT: &str = include_str!("../../fixtures/reference-study/corpus-heldout.json");
const CASES_DEV: &str = include_str!("../../fixtures/reference-study/cases-dev.json");
const CASES_HELDOUT: &str = include_str!("../../fixtures/reference-study/cases-heldout.json");

/// Byte-exact port of the study's `experiments/hybrid-retrieval/src/corpus.mjs`
/// `emlOf`, so desk source ids match the study's arm-A driver.
fn eml_of(doc: &CorpusDoc) -> String {
    assert!(doc.body.is_ascii() && !doc.body.contains('\r'));
    let mut h = format!(
        "From: {}\r\nTo: Robin <robin@example.test>\r\nDate: {}\r\nMessage-ID: <{}>\r\n",
        doc.from, doc.date, doc.mid
    );
    if let Some(irt) = &doc.in_reply_to {
        h.push_str(&format!("In-Reply-To: <{irt}>\r\n"));
    }
    h.push_str("Subject: ");
    h.push_str(&doc.subject);
    h.push_str("\r\nContent-Type: text/plain; charset=\"utf-8\"\r\nMIME-Version: 1.0\r\n\r\n");
    h.push_str(&doc.body.replace('\n', "\r\n"));
    h.push_str("\r\n");
    h
}

fn sha256_hex(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// The 6 residual misses are exactly the insurance/loan cases whose required
/// confirm-doc passage sits in a document with no parsed `Reference` (its
/// reference line uses an unrecognized "claim/loan reference" label, so the
/// unchanged reader leaves the reference empty and the document outside the
/// anchor scope).
const EXPECTED_STUDY_MISSES: [&str; 6] = [
    "dev-ins-c1-stale-amount",
    "dev-ins-c2-current",
    "dev-ins-c3-conflict",
    "heldout-loan-c1-stale-amount",
    "heldout-loan-c2-current",
    "heldout-loan-c3-conflict",
];

#[test]
fn worker_study_8a04b54_all_needed_at_6_is_locked() {
    let mut desk = Desk::new();
    let mut alias: BTreeMap<String, (String, String)> = BTreeMap::new(); // alias -> (id, body)
    let mut cases: Vec<Case> = Vec::new();
    for (corpus_json, cases_json) in [(CORPUS_DEV, CASES_DEV), (CORPUS_HELDOUT, CASES_HELDOUT)] {
        let corpus: CorpusFile = serde_json::from_str(corpus_json).unwrap();
        let mut cf: CasesFile = serde_json::from_str(cases_json).unwrap();
        for doc in &corpus.docs {
            let eml = eml_of(doc);
            let id = sha256_hex(eml.as_bytes());
            desk.import(eml.as_bytes(), false, doc.reviewed).unwrap();
            let v: Value = serde_json::from_str(&desk.read(&id).unwrap()).unwrap();
            alias.insert(
                doc.id.clone(),
                (id, v["body"].as_str().unwrap().to_string()),
            );
        }
        cases.append(&mut cf.cases);
    }
    let id_to_alias: BTreeMap<&str, &str> = alias
        .iter()
        .map(|(a, (id, _))| (id.as_str(), a.as_str()))
        .collect();

    let mut with_req = 0usize;
    let mut all_needed = 0usize;
    let mut recall_sum = 0.0f64;
    let mut wrong_scope = 0usize;
    let mut unreviewed = 0usize;
    let mut misses = Vec::new();
    for case in &cases {
        let prepared = desk
            .splash_prepare(&case.question, "default")
            .unwrap_or_else(|e| panic!("{} did not prepare: {e}", case.id));
        let p: Value = serde_json::from_str(&prepared).unwrap();
        let ex = p["excerpts"].as_array().unwrap();
        assert!(ex.len() <= 6, "{} over excerpt cap", case.id);
        let top: Vec<(&str, &str)> = ex
            .iter()
            .map(|e| {
                let src = e["source"].as_str().unwrap();
                (*id_to_alias.get(src).unwrap(), e["text"].as_str().unwrap())
            })
            .collect();
        // Evidence discipline: exact slice of a reviewed body, resolving locator.
        for e in ex {
            let id = e["source"].as_str().unwrap();
            let (aid, body) = alias.get(*id_to_alias.get(id).unwrap()).unwrap();
            let start = e["start"].as_u64().unwrap() as usize;
            let end = e["end"].as_u64().unwrap() as usize;
            assert_eq!(
                &body[start..end],
                e["text"].as_str().unwrap(),
                "{}",
                case.id
            );
            let v: Value = serde_json::from_str(&desk.read(id).unwrap()).unwrap();
            assert_eq!(v["meta"]["reviewed"], true, "{} unreviewed", case.id);
            assert!(
                desk.resolve(&serde_json::to_string(&e["locator"]).unwrap())
                    .is_ok()
            );
            let _ = aid;
        }
        if !case.required.is_empty() {
            with_req += 1;
            let hits = case
                .required
                .iter()
                .filter(|r| {
                    top.iter()
                        .any(|(d, t)| *d == r.doc && t.contains(&r.needle))
                })
                .count();
            recall_sum += hits as f64 / case.required.len() as f64;
            if hits == case.required.len() {
                all_needed += 1;
            } else {
                misses.push(case.id.clone());
            }
        }
        if top
            .iter()
            .any(|(d, _)| case.wrong_scope.iter().any(|w| w == d))
        {
            wrong_scope += 1;
        }
        if top
            .iter()
            .any(|(d, _)| case.unreviewed.iter().any(|u| u == d))
        {
            unreviewed += 1;
        }
    }
    assert_eq!(cases.len(), 36);
    assert_eq!(with_req, 30);
    // Locked measurement on the 8a04b54 study (baseline at 47047de was 12/30):
    // 24/30 all-needed@6, recall@6 0.90, no wrong-scope or unreviewed leakage.
    assert_eq!(all_needed, 24, "misses: {misses:?}");
    assert!((recall_sum / with_req as f64 - 0.9).abs() < 1e-9);
    assert_eq!(wrong_scope, 0);
    assert_eq!(unreviewed, 0);
    let mut misses_sorted = misses.clone();
    misses_sorted.sort();
    assert_eq!(misses_sorted, EXPECTED_STUDY_MISSES);
    let _ = json!(null);
}
