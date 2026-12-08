//! Native persistent encrypted store (`core/src/store/`): encryption at
//! rest, wrong-key fail-closed, two-account shared-blob occurrence
//! isolation, deletion & orphan-blob/FTS5 cleanup, restart durability,
//! durable corrections across reindex, and FTS5 `Locator` resolution.
//! All mail is synthetic.
#![cfg(not(target_arch = "wasm32"))]

use std::path::PathBuf;
use vestrum_core::store::{NativeStore, StoreError, occurrence_id_for};
use vestrum_core::{Locator, PROJECTION_VERSION, ProjectionId};

struct TempStore {
    dir: PathBuf,
}

impl TempStore {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "vestrum-native-store-test-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempStore { dir }
    }
    fn db(&self) -> PathBuf {
        self.dir.join("store.db")
    }
}

impl Drop for TempStore {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const KEY: &str = "test-passphrase-synthetic";
const WRONG_KEY: &str = "test-passphrase-wrong";

fn mail(mid: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: Desk <desk@example.test>\nMessage-ID: <{mid}@example.test>\nSubject: {subject}\nDate: Mon, 05 Jan 2026 10:00:00 +0000\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    )
    .into_bytes()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

/// `unwrap_err` without needing `T: Debug`.
fn expect_err<T>(r: std::result::Result<T, StoreError>) -> StoreError {
    match r {
        Ok(_) => panic!("expected an error"),
        Err(e) => e,
    }
}

fn raw_db_bytes(t: &TempStore) -> Vec<u8> {
    std::fs::read(t.db()).unwrap()
}

/// Ingest one reviewed message and return (occurrence_id, blob_hash).
fn ingest(store: &mut NativeStore, account: &str, ext: &str, raw: &[u8]) -> (String, String) {
    let out = store.ingest_eml(account, ext, raw, true).unwrap();
    (out.occurrence_id, out.blob_hash)
}

#[test]
fn open_creates_encrypted_db_and_wrong_key_fails_closed() {
    let t = TempStore::new("encryption");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw = mail(
        "enc1",
        "Secret subject zq9w",
        "The confidential body mentions needle-zq9w-7741 inside.\n",
    );
    ingest(&mut store, "personal", "enc1", &raw);
    assert_eq!(store.counts().unwrap().fts_rows, 1);
    // SQLCipher is really in charge: cipher_version/cipher_provider report it.
    let cv = store.pragma_value("cipher_version").unwrap();
    let cp = store.pragma_value("cipher_provider").unwrap();
    assert!(
        cv.starts_with('4') && !cv.is_empty(),
        "cipher_version: {cv}"
    );
    assert!(!cp.is_empty(), "cipher_provider: {cp}");
    assert_eq!(store.pragma_value("journal_mode").unwrap(), "wal");
    assert_eq!(store.pragma_value("foreign_keys").unwrap(), "1");
    assert_eq!(store.pragma_value("secure_delete").unwrap(), "1");
    store.checkpoint().unwrap();
    drop(store);
    // Raw file on disk contains neither the secret needle, the subject, the
    // sender, nor even the plain SQLite header magic.
    let bytes = raw_db_bytes(&t);
    assert!(!contains(&bytes, b"needle-zq9w-7741"));
    assert!(!contains(&bytes, b"Secret subject zq9w"));
    assert!(!contains(&bytes, b"desk@example.test"));
    assert!(!contains(&bytes, b"SQLite format 3"));
    // Wrong key fails closed with an Auth error...
    let err = expect_err(NativeStore::open(&t.db(), WRONG_KEY));
    assert!(matches!(err, StoreError::Auth(_)), "got: {err:?}");
    // ...and the correct key reopens fine with all data intact.
    let store = NativeStore::open(&t.db(), KEY).unwrap();
    let occ = occurrence_id_for("personal", "enc1");
    assert!(store.get_occurrence(&occ).unwrap().is_some());
    let hits = store
        .search_passages("personal", "needle-zq9w-7741", 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
}

#[test]
fn empty_passphrase_is_rejected() {
    let t = TempStore::new("empty-key");
    let err = expect_err(NativeStore::open(&t.db(), ""));
    assert!(matches!(err, StoreError::InvalidInput(_)));
}

#[test]
fn same_raw_in_two_accounts_shares_one_blob_with_isolated_occurrences() {
    let t = TempStore::new("two-accounts");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw = mail(
        "shared1",
        "Shared booking",
        "Reference: SH-4242. Tracking token needle-shared-99 here.\n",
    );
    let (p_occ, p_blob) = ingest(&mut store, "personal", "msg-shared1", &raw);
    let (w_occ, w_blob) = ingest(&mut store, "work", "msg-shared1", &raw);
    assert_eq!(p_blob, w_blob, "identical bytes deduplicate to one blob");
    assert_ne!(p_occ, w_occ);
    let c = store.counts().unwrap();
    assert_eq!(c.blobs, 1);
    assert_eq!(c.occurrences, 2);
    assert_eq!(c.fts_rows, 2);

    // Unreview the work occurrence: it leaves the FTS index and cannot be
    // searched or resolved, while personal keeps its own row.
    assert!(store.set_reviewed(&w_occ, false).unwrap());
    assert_eq!(store.fts_row_count().unwrap(), 1);
    assert!(
        store
            .search_passages("work", "needle-shared-99", 8)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .search_passages("personal", "needle-shared-99", 8)
            .unwrap()
            .len(),
        1
    );
    let hit = store
        .search_passages("personal", "needle-shared-99", 8)
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(hit.occurrence_id, p_occ);
    assert!(
        store
            .resolve_locator(&hit.occurrence_id, &hit.passage.locator)
            .is_ok()
    );
    let bad = store.search_passages("work", "SH-4242", 8).unwrap();
    assert!(bad.is_empty(), "work scope must not leak into results");

    // Re-review work, then delete the work occurrence: personal's occurrence
    // and the canonical blob survive completely.
    assert!(store.set_reviewed(&w_occ, true).unwrap());
    let out = store.delete_occurrence(&w_occ).unwrap();
    assert!(out.existed && !out.already_deleted && !out.blob_removed);
    assert_eq!(out.fts_rows_removed, 1);
    let c = store.counts().unwrap();
    assert_eq!(c.blobs, 1, "blob must survive while personal is live");
    assert_eq!(c.fts_rows, 1);
    let p = store.get_occurrence(&p_occ).unwrap().unwrap();
    assert!(!p.deleted && p.reviewed);
    assert_eq!(
        store
            .search_passages("work", "needle-shared-99", 8)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        store
            .search_passages("personal", "needle-shared-99", 8)
            .unwrap()
            .len(),
        1
    );
    assert!(store.fts_match_count("\"needle-shared-99\"").unwrap() == 1);
    // Deleted work occurrence (tombstone kept while personal is live) cannot
    // be resolved or re-reviewed anymore.
    let hit = store
        .search_passages("personal", "needle-shared-99", 8)
        .unwrap()
        .pop()
        .unwrap();
    let stale = hit.passage.locator.clone();
    let err = expect_err(store.resolve_locator(&w_occ, &stale));
    assert!(matches!(err, StoreError::InvalidInput(_)));
    assert!(store.set_reviewed(&w_occ, true).is_err());

    // Deleting personal too purges the orphaned blob and all FTS text.
    let out = store.delete_occurrence(&p_occ).unwrap();
    assert!(out.blob_removed, "last live occurrence must purge the blob");
    let c = store.counts().unwrap();
    assert_eq!(c.blobs, 0);
    assert_eq!(c.occurrences, 0);
    assert_eq!(c.fts_rows, 0);
    assert_eq!(
        store.fts_match_count("\"needle-shared-99\"").unwrap(),
        0,
        "zero stale FTS text"
    );
    assert_eq!(store.fts_match_count("\"SH-4242\"").unwrap(), 0);
    assert!(
        store
            .search_passages("personal", "needle-shared-99", 8)
            .unwrap()
            .is_empty()
    );
    store.checkpoint().unwrap();
    let bytes = raw_db_bytes(&t);
    assert!(
        !contains(&bytes, b"needle-shared-99"),
        "deleted plaintext must not remain in the raw db file"
    );
    assert!(!contains(&bytes, b"SH-4242"));
}

#[test]
fn review_toggles_search_and_resolution_fail_closed() {
    let t = TempStore::new("review-toggle");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw = mail("rev1", "Review me", "Unique token needle-rev-31 in body.\n");
    let out = store.ingest_eml("personal", "rev1", &raw, false).unwrap();
    let occ = out.occurrence_id;
    assert!(!out.indexed);
    assert_eq!(store.fts_row_count().unwrap(), 0);
    assert!(
        store
            .search_passages("personal", "needle-rev-31", 8)
            .unwrap()
            .is_empty()
    );

    assert!(store.set_reviewed(&occ, true).unwrap());
    assert_eq!(store.fts_row_count().unwrap(), 1);
    let hits = store
        .search_passages("personal", "needle-rev-31", 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
    let loc = hits[0].passage.locator.clone();
    assert!(store.resolve_locator(&occ, &loc).is_ok());

    assert!(store.set_reviewed(&occ, false).unwrap());
    assert_eq!(store.fts_row_count().unwrap(), 0);
    assert!(
        store
            .search_passages("personal", "needle-rev-31", 8)
            .unwrap()
            .is_empty()
    );
    let err = expect_err(store.resolve_locator(&occ, &loc));
    assert!(
        err.to_string().contains("excluded"),
        "unreviewed must fail closed: {err}"
    );
}

#[test]
fn search_passages_returns_exact_spans_and_versioned_locators() {
    let t = TempStore::new("spans");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let body =
        "Intro paragraph.\n\nReference: SP-9001 and amount EUR 49.95 on record.\nClosing line.\n";
    let raw = mail("sp1", "Span check", body);
    let (occ, blob) = ingest(&mut store, "personal", "sp1", &raw);
    let hits = store.search_passages("personal", "SP-9001", 8).unwrap();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.passage.source, blob);
    let p = &hit.passage;
    assert_eq!(
        &body[p.start..p.end],
        p.text,
        "passage text is the exact body slice"
    );
    // Locator carries the stored projection identity.
    assert_eq!(p.locator.projection.version, PROJECTION_VERSION);
    assert_eq!(p.locator.projection.source, blob);
    let occ_info = store.get_occurrence(&occ).unwrap().unwrap();
    assert_eq!(occ_info.blob_hash, blob);
    // Resolve against the occurrence: validated highlight + original.
    let resolved = store.resolve_locator(&occ, &p.locator).unwrap();
    assert_eq!(resolved.span.text, p.text);
    assert_eq!(resolved.span.start, p.start);
    assert_eq!(resolved.span.end, p.end);
    assert_eq!(resolved.meta.id, blob);
    assert_eq!(resolved.body, body);
    assert!(!resolved.eml.is_empty());
    // Hard-token fail closed: a wrong identifier yields no passage.
    assert!(
        store
            .search_passages("personal", "SP-9002", 8)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn resolve_locator_fails_closed_on_stale_and_invalid() {
    let t = TempStore::new("resolve-fail-closed");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let body = "Reference: FC-11. Body with needle-fc-11 token.\n";
    let raw = mail("fc1", "Fail closed", body);
    let (occ, blob) = ingest(&mut store, "personal", "fc1", &raw);
    let hits = store
        .search_passages("personal", "needle-fc-11", 8)
        .unwrap();
    let good = hits[0].passage.locator.clone();
    assert!(store.resolve_locator(&occ, &good).is_ok());

    // Mismatched source between locator and projection.
    let mut m = good.clone();
    m.projection.source = "other".into();
    assert!(store.resolve_locator(&occ, &m).is_err());

    // Stale projection digest.
    let mut stale = good.clone();
    stale.projection.digest = format!("{:064x}", 0xdead_beefu64);
    let err = expect_err(store.resolve_locator(&occ, &stale));
    assert!(err.to_string().contains("digest"), "stale digest: {err}");

    // Stale projection version.
    let mut v = good.clone();
    v.projection.version = PROJECTION_VERSION + 1;
    assert!(store.resolve_locator(&occ, &v).is_err());

    // Stale MIME part.
    let mut part = good.clone();
    part.projection.part = "99".into();
    assert!(store.resolve_locator(&occ, &part).is_err());

    // Occurrence blob mismatch: resolve personal's locator against another
    // occurrence of different content.
    let raw2 = mail("fc2", "Other", "Different body entirely needle-fc-22.\n");
    let (occ2, blob2) = ingest(&mut store, "personal", "fc2", &raw2);
    assert_ne!(blob, blob2);
    let err = expect_err(store.resolve_locator(&occ2, &good));
    assert!(err.to_string().contains("Mismatched source"), "{err}");

    // Out-of-range and empty spans fail closed.
    let mut oor = good.clone();
    oor.end = body.len() + 100;
    assert!(store.resolve_locator(&occ, &oor).is_err());
    let mut empty = good.clone();
    empty.end = empty.start;
    assert!(store.resolve_locator(&occ, &empty).is_err());

    // Unknown occurrence.
    let err = expect_err(store.resolve_locator("occ:does-not-exist", &good));
    assert!(matches!(err, StoreError::InvalidInput(_)));

    // Deleted occurrence fails closed even with a previously valid locator.
    store.delete_occurrence(&occ).unwrap();
    let err = expect_err(store.resolve_locator(&occ, &good));
    assert!(
        matches!(err, StoreError::InvalidInput(_)),
        "deleted: {err:?}"
    );
}

#[test]
fn reimport_is_idempotent_and_preserves_review_state() {
    let t = TempStore::new("reimport");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw = mail("ri1", "Reimport", "Body needle-ri-5.\n");
    let first = store.ingest_eml("personal", "ri1", &raw, true).unwrap();
    assert!(first.occurrence_created && first.blob_created && first.indexed);
    // Flip review off, then reimport identical bytes: review state preserved.
    store.set_reviewed(&first.occurrence_id, false).unwrap();
    let second = store.ingest_eml("personal", "ri1", &raw, true).unwrap();
    assert!(!second.occurrence_created && !second.blob_created);
    assert!(second.review_preserved, "unchanged bytes keep review state");
    assert!(!second.indexed, "still unreviewed after reimport");
    let c = store.counts().unwrap();
    assert_eq!(c.occurrences, 1);
    assert_eq!(c.blobs, 1);
    // New bytes under the same external id become a new blob and take the
    // caller's review flag; the old blob is orphaned only if no live
    // occurrence references it (this one moved on, so it is purged on delete).
    let raw2 = mail("ri1", "Reimport v2", "Body needle-ri-6.\n");
    let third = store.ingest_eml("personal", "ri1", &raw2, true).unwrap();
    assert!(third.blob_created);
    assert_ne!(third.blob_hash, first.blob_hash);
    assert!(third.indexed);
    assert_eq!(
        store.counts().unwrap().blobs,
        1,
        "replaced orphaned blob is purged in the same transaction"
    );
}

#[test]
fn restart_preserves_occurrences_review_fts_and_corrections() {
    let t = TempStore::new("restart");
    let occ;
    let blob;
    {
        let mut store = NativeStore::open(&t.db(), KEY).unwrap();
        let raw = mail("rs1", "Restart me", "Needle needle-rs-77 in the body.\n");
        let (o, b) = ingest(&mut store, "personal", "rs1", &raw);
        occ = o;
        blob = b;
        store.set_reviewed(&occ, true).unwrap();
        let c = store
            .add_correction(&occ, "Amount", "EUR 51.00", Some("user fix"))
            .unwrap();
        assert!(!c.orphaned);
    }
    // Cold reopen with the right key: everything durable.
    let store = NativeStore::open(&t.db(), KEY).unwrap();
    let info = store.get_occurrence(&occ).unwrap().unwrap();
    assert!(info.reviewed && !info.deleted && info.blob_hash == blob);
    let hits = store
        .search_passages("personal", "needle-rs-77", 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
    let loc = hits[0].passage.locator.clone();
    assert!(store.resolve_locator(&occ, &loc).is_ok());
    let corrections = store.corrections_for(&occ).unwrap();
    assert_eq!(corrections.len(), 1);
    assert_eq!(corrections[0].corrected_value, "EUR 51.00");
    assert!(!corrections[0].orphaned);
    // Wrong key still fails after restart.
    let err = expect_err(NativeStore::open(&t.db(), WRONG_KEY));
    assert!(matches!(err, StoreError::Auth(_)));
}

#[test]
fn corrections_survive_reindex_and_are_orphaned_on_delete_not_dropped() {
    let t = TempStore::new("corrections");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw = mail(
        "cor1",
        "Correct me",
        "Amount: EUR 49.95 on record. needle-cor-3.\n",
    );
    let (occ, _) = ingest(&mut store, "personal", "cor1", &raw);
    let c1 = store
        .add_correction(&occ, "Amount", "EUR 51.00", Some("receipt differs"))
        .unwrap();
    let c2 = store
        .add_correction(&occ, "Status", "Refunded", None)
        .unwrap();
    assert_eq!(store.counts().unwrap().corrections, 2);

    // Rebuilding the derived FTS5 index preserves user corrections exactly.
    let stats = store.rebuild_derived().unwrap();
    assert_eq!(stats.fts_rows_rebuilt, 1);
    assert_eq!(stats.corrections_preserved, 2);
    let list = store.corrections_for(&occ).unwrap();
    assert_eq!(list.len(), 2);
    assert!(list.iter().all(|c| !c.orphaned));
    let ids: Vec<&str> = list.iter().map(|c| c.correction_id.as_str()).collect();
    assert!(ids.contains(&c1.correction_id.as_str()));
    assert!(ids.contains(&c2.correction_id.as_str()));
    // FTS still works after rebuild.
    assert_eq!(
        store
            .search_passages("personal", "needle-cor-3", 8)
            .unwrap()
            .len(),
        1
    );

    // Deleting the occurrence marks corrections orphaned; they survive.
    let out = store.delete_occurrence(&occ).unwrap();
    assert_eq!(out.corrections_orphaned, 2);
    let c = store.counts().unwrap();
    assert_eq!(c.corrections, 2);
    assert_eq!(c.orphaned_corrections, 2);
    let list = store.all_corrections().unwrap();
    assert!(
        list.iter().all(|c| c.orphaned),
        "orphaned scope surfaced explicitly"
    );
    assert_eq!(list[0].occurrence_id, occ);
    // Correcting a deleted occurrence fails closed.
    let err = expect_err(store.add_correction(&occ, "Amount", "EUR 52.00", None));
    assert!(matches!(err, StoreError::InvalidInput(_)));
    // Unknown occurrence fails closed.
    let err = expect_err(store.add_correction("occ:nope", "Amount", "x", None));
    assert!(matches!(err, StoreError::InvalidInput(_)));
    // Empty field/value rejected.
    assert!(store.add_correction(&occ, "", "v", None).is_err());
}

#[test]
fn delete_propagation_is_immediate_and_purges_fts_text() {
    let t = TempStore::new("delete-fts");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw = mail("del1", "Delete me", "Needle needle-del-88 unique here.\n");
    let (occ, _) = ingest(&mut store, "personal", "del1", &raw);
    assert_eq!(store.fts_match_count("\"needle-del-88\"").unwrap(), 1);
    assert_eq!(
        store
            .search_passages("personal", "needle-del-88", 8)
            .unwrap()
            .len(),
        1
    );
    let loc = store
        .search_passages("personal", "needle-del-88", 8)
        .unwrap()[0]
        .passage
        .locator
        .clone();

    let out = store.delete_occurrence(&occ).unwrap();
    assert!(
        out.existed && out.blob_removed,
        "single occurrence: blob purged too"
    );
    assert_eq!(out.fts_rows_removed, 1);
    // Immediate: no FTS match, no search hit, no resolution.
    assert_eq!(store.fts_match_count("\"needle-del-88\"").unwrap(), 0);
    assert!(
        store
            .search_passages("personal", "needle-del-88", 8)
            .unwrap()
            .is_empty()
    );
    assert!(store.resolve_locator(&occ, &loc).is_err());
    assert_eq!(store.counts().unwrap().blobs, 0);
    // Double delete: the occurrence row was purged with its blob, so the
    // second delete reports existed=false (no crash, no resurrection).
    let again = store.delete_occurrence(&occ).unwrap();
    assert!(!again.existed);
    // Deleting an unknown occurrence reports existed=false.
    assert!(!store.delete_occurrence("occ:unknown").unwrap().existed);
    // Physical purge: after checkpoint the raw file has no needle bytes.
    store.checkpoint().unwrap();
    let bytes = raw_db_bytes(&t);
    assert!(!contains(&bytes, b"needle-del-88"));
    assert!(!contains(&bytes, b"Delete me"));
}

#[test]
fn account_scope_never_leaks_other_accounts() {
    let t = TempStore::new("scope");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw_p = mail("sc1", "Personal only", "Needle needle-p-1 personal.\n");
    let raw_w = mail("sc2", "Work only", "Needle needle-w-2 work.\n");
    ingest(&mut store, "personal", "sc1", &raw_p);
    ingest(&mut store, "work", "sc2", &raw_w);
    assert!(
        store
            .search_passages("personal", "needle-w-2", 8)
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .search_passages("work", "needle-p-1", 8)
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .search_passages("personal", "needle-p-1", 8)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        store
            .search_passages("work", "needle-w-2", 8)
            .unwrap()
            .len(),
        1
    );
    // Even with a shared subject, body passages never cross accounts.
    let raw_w2 = mail("sc3", "Personal only", "Needle needle-w-3 work copy.\n");
    ingest(&mut store, "work", "sc3", &raw_w2);
    let hits = store.search_passages("work", "needle", 8).unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|h| h.account_id == "work"));
    assert!(hits.iter().any(|h| h.passage.text.contains("needle-w-3")));
    assert!(!hits.iter().any(|h| h.passage.text.contains("needle-p-1")));
    let hits_p = store.search_passages("personal", "needle", 8).unwrap();
    assert!(hits_p.iter().all(|h| h.account_id == "personal"));
    assert!(hits_p.iter().any(|h| h.passage.text.contains("needle-p-1")));
    assert!(!hits_p.iter().any(|h| h.passage.text.contains("needle-w-3")));
}

#[test]
fn ingest_rejects_invalid_input_fail_closed() {
    let t = TempStore::new("invalid");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    assert!(
        store
            .ingest_eml("", "x", b"From: a@b.c\n\nhi", true)
            .is_err()
    );
    assert!(
        store
            .ingest_eml("personal", "", b"From: a@b.c\n\nhi", true)
            .is_err()
    );
    // Unparseable mail.
    let err = expect_err(store.ingest_eml("personal", "bad", b"not an email at all", true));
    assert!(matches!(err, StoreError::Parse(_)));
    // set_reviewed on unknown occurrence returns false, not an error.
    assert!(!store.set_reviewed("occ:nope", true).unwrap());
    // After a delete that purged the blob, the occurrence row is gone too:
    // review on it returns false rather than resurrecting anything.
    let raw = mail("inv1", "Inv", "needle-inv-1\n");
    let (occ, _) = ingest(&mut store, "personal", "inv1", &raw);
    store.delete_occurrence(&occ).unwrap();
    assert!(!store.set_reviewed(&occ, true).unwrap());
}

#[test]
fn locator_roundtrip_matches_desk_json_shape() {
    let t = TempStore::new("json");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw = mail("js1", "Json", "Needle needle-js-9 here.\n");
    let (occ, blob) = ingest(&mut store, "personal", "js1", &raw);
    let hit = store
        .search_passages("personal", "needle-js-9", 8)
        .unwrap()
        .pop()
        .unwrap();
    // The locator serializes/deserializes exactly like the desk's locators.
    let json = serde_json::to_string(&hit.passage.locator).unwrap();
    let back: Locator = serde_json::from_str(&json).unwrap();
    assert_eq!(back, hit.passage.locator);
    assert_eq!(back.source, blob);
    assert!(store.resolve_locator(&occ, &back).is_ok());
    // A locator with an extra field is rejected (deny_unknown_fields).
    let tampered = json.replace("\"start\"", "\"extra\":1,\"start\"");
    assert!(serde_json::from_str::<Locator>(&tampered).is_err());
    // ProjectionId shape check.
    let pid: ProjectionId =
        serde_json::from_str(&serde_json::to_string(&back.projection).unwrap()).unwrap();
    assert_eq!(pid.version, PROJECTION_VERSION);
}

#[test]
fn passphrase_kdf_quoting_raw_key_and_pragma_validation() {
    let t = TempStore::new("kdf-quoted");
    let quoted_pass = "it's-a-'quoted'-passphrase; DROP TABLE blobs;--";
    {
        let mut store = NativeStore::open(&t.db(), quoted_pass).unwrap();
        // PBKDF2-HMAC-SHA512 default iteration count (256,000) is active.
        assert_eq!(store.pragma_value("kdf_iter").unwrap(), "256000");
        // pragma_value rejects injection attempts fail-closed.
        assert!(matches!(
            expect_err(store.pragma_value("cipher_version; DROP TABLE blobs")),
            StoreError::InvalidInput(_)
        ));
        assert!(matches!(
            expect_err(store.pragma_value("")),
            StoreError::InvalidInput(_)
        ));
        let raw = mail("q1", "Quoted", "needle-quoted-kdf\n");
        ingest(&mut store, "personal", "q1", &raw);
    }
    // Reopen with exact quoted passphrase succeeds; wrong passphrase fails closed.
    let store = NativeStore::open(&t.db(), quoted_pass).unwrap();
    assert_eq!(
        store
            .search_passages("personal", "needle-quoted-kdf", 4)
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        expect_err(NativeStore::open(&t.db(), "wrong-passphrase")),
        StoreError::Auth(_)
    ));

    // Hardware-backed 32-byte raw key open + wrong raw key fail-closed.
    let t2 = TempStore::new("raw-key");
    let key_a = [0x42u8; 32];
    let key_b = [0x43u8; 32];
    {
        let mut s = NativeStore::open_raw_key(&t2.db(), &key_a).unwrap();
        let raw = mail("rk1", "RawKey", "needle-raw-key\n");
        ingest(&mut s, "personal", "rk1", &raw);
    }
    let s = NativeStore::open_raw_key(&t2.db(), &key_a).unwrap();
    assert_eq!(
        s.search_passages("personal", "needle-raw-key", 4)
            .unwrap()
            .len(),
        1
    );
    assert!(matches!(
        expect_err(NativeStore::open_raw_key(&t2.db(), &key_b)),
        StoreError::Auth(_)
    ));
}

#[test]
fn reviving_deleted_occurrence_respects_unreviewed_default() {
    let t = TempStore::new("revive-unreviewed");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw = mail("rev1", "Shared", "needle-revive-77\n");
    // Ingest reviewed in two accounts so deleting work leaves the blob alive
    // and keeps work's tombstone row.
    let (occ_p, _) = ingest(&mut store, "personal", "rev1", &raw);
    let (occ_w, _) = ingest(&mut store, "work", "rev1", &raw);
    store.delete_occurrence(&occ_w).unwrap();
    assert_eq!(
        store
            .search_passages("work", "needle-revive-77", 4)
            .unwrap()
            .len(),
        0
    );
    // Re-ingesting the same message into work with reviewed=false must NOT
    // silently inherit its pre-deletion reviewed=1 state.
    let out = store.ingest_eml("work", "rev1", &raw, false).unwrap();
    assert!(!out.review_preserved);
    assert!(!out.indexed);
    assert_eq!(
        store
            .search_passages("work", "needle-revive-77", 4)
            .unwrap()
            .len(),
        0
    );
    // Personal remains untouched and searchable.
    assert!(store.get_occurrence(&occ_p).unwrap().unwrap().reviewed);
    assert_eq!(
        store
            .search_passages("personal", "needle-revive-77", 4)
            .unwrap()
            .len(),
        1
    );
}

// ---------------------------------------------------------------------------
// Schema v2: encrypted persistent embeddings + hybrid retrieval (ING-598)
// ---------------------------------------------------------------------------

use sha2::{Digest, Sha256};

fn hex_sha(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// Deterministic xorshift64* vector, L2-normalized (EmbeddingGemma-2 style
/// unit vector; the store never computes embeddings — tests synthesize them).
fn unit_vec(dim: usize, seed: u64) -> Vec<f32> {
    let mut x = seed | 1;
    let mut v: Vec<f32> = (0..dim)
        .map(|_| {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            let u = ((x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u32 << 24) as f32;
            2.0 * u - 1.0
        })
        .collect();
    normalize(&mut v);
    v
}

/// A near-duplicate of `v` (cosine ~1) — a "semantic neighbor".
fn perturbed(v: &[f32], seed: u64, amount: f32) -> Vec<f32> {
    let mut w = v.to_vec();
    let mut x = seed | 1;
    for (i, c) in w.iter_mut().enumerate() {
        if i % 7 == 0 {
            x ^= x >> 12;
            x ^= x << 25;
            x ^= x >> 27;
            let u = ((x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u32 << 24) as f32;
            *c += amount * (2.0 * u - 1.0);
        }
    }
    normalize(&mut w);
    w
}

fn normalize(v: &mut [f32]) {
    let norm = v
        .iter()
        .map(|x| (*x as f64) * (*x as f64))
        .sum::<f64>()
        .sqrt();
    for x in v.iter_mut() {
        *x = (*x as f64 / norm) as f32;
    }
}

/// The exact little-endian f32 bytes the store persists for `v` (it
/// re-normalizes on write with the same f64 math).
fn stored_le_bytes(v: &[f32]) -> Vec<u8> {
    let norm = v
        .iter()
        .map(|x| (*x as f64) * (*x as f64))
        .sum::<f64>()
        .sqrt();
    let mut out = Vec::with_capacity(v.len() * 4);
    for x in v {
        let f = (*x as f64 / norm) as f32;
        out.extend_from_slice(&f.to_le_bytes());
    }
    out
}

fn cosine(a: &[f32], b: &[f32]) -> f64 {
    a.iter().zip(b).map(|(x, y)| *x as f64 * *y as f64).sum()
}

/// The frozen v1 schema (as of commit f61ad6d/7ffe505) used to build a real
/// v1 database that the v2 migration must upgrade losslessly.
const V1_DDL: &str = r#"
CREATE TABLE IF NOT EXISTS store_meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS blobs (
    blob_hash          TEXT PRIMARY KEY,
    raw_eml            BLOB NOT NULL,
    body               TEXT NOT NULL,
    projection_version INTEGER NOT NULL,
    body_part          TEXT NOT NULL,
    body_sha256        TEXT NOT NULL,
    created_at         INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS occurrences (
    occurrence_id TEXT PRIMARY KEY,
    account_id    TEXT NOT NULL,
    external_id   TEXT NOT NULL,
    blob_hash     TEXT NOT NULL REFERENCES blobs(blob_hash),
    subject       TEXT NOT NULL,
    sender        TEXT NOT NULL,
    address       TEXT NOT NULL,
    msg_time      INTEGER,
    reviewed      INTEGER NOT NULL DEFAULT 0,
    deleted       INTEGER NOT NULL DEFAULT 0,
    created_at    INTEGER NOT NULL,
    UNIQUE (account_id, external_id)
);
CREATE INDEX IF NOT EXISTS idx_occurrences_blob ON occurrences(blob_hash);
CREATE TABLE IF NOT EXISTS corrections (
    correction_id   TEXT PRIMARY KEY,
    occurrence_id   TEXT NOT NULL,
    field           TEXT NOT NULL,
    corrected_value TEXT NOT NULL,
    note            TEXT,
    created_at      INTEGER NOT NULL,
    orphaned        INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_corrections_occurrence ON corrections(occurrence_id);
CREATE VIRTUAL TABLE IF NOT EXISTS mail_fts USING fts5(
    occurrence_id UNINDEXED,
    subject,
    sender,
    body,
    tokenize = 'unicode61'
);
INSERT OR IGNORE INTO store_meta (key, value) VALUES ('schema_version', '1');
"#;

#[test]
fn v1_database_upgrades_to_v2_losslessly() {
    let t = TempStore::new("migrate-v1");
    let raw = mail(
        "mg1",
        "Migration subject",
        "Body with needle-mig-42 inside.\n",
    );
    let body = "Body with needle-mig-42 inside.\n";
    let blob_hash = hex_sha(&raw);
    let occ = occurrence_id_for("personal", "mg1");
    {
        // Build a genuine v1 database directly with rusqlite + SQLCipher.
        let conn = rusqlite::Connection::open(t.db()).unwrap();
        conn.execute_batch(&format!("PRAGMA key = '{KEY}';"))
            .unwrap();
        conn.execute_batch(V1_DDL).unwrap();
        conn.execute(
            "INSERT INTO blobs (blob_hash, raw_eml, body, projection_version, body_part, body_sha256, created_at)
             VALUES (?1, ?2, ?3, 1, '0', ?4, 1700000000)",
            rusqlite::params![&blob_hash, &raw, body, hex_sha(body.as_bytes())],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO occurrences (occurrence_id, account_id, external_id, blob_hash, subject, sender, address, msg_time, reviewed, deleted, created_at)
             VALUES (?1, 'personal', 'mg1', ?2, 'Migration subject', 'Desk', 'desk@example.test', 1767264000, 1, 0, 1700000000)",
            rusqlite::params![&occ, &blob_hash],
        )
        .unwrap();
        let rowid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO mail_fts (rowid, occurrence_id, subject, sender, body) VALUES (?1, ?2, 'Migration subject', 'Desk', ?3)",
            rusqlite::params![rowid, &occ, body],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO corrections (correction_id, occurrence_id, field, corrected_value, note, created_at, orphaned)
             VALUES ('cor:mig1', ?1, 'Amount', 'EUR 51.00', 'user fix', 1700000001, 0)",
            rusqlite::params![&occ],
        )
        .unwrap();
    }
    // Opening the v1 database triggers the automatic transactional upgrade.
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    assert_eq!(store.schema_version().unwrap(), "2");
    // Everything v1 is preserved: blob, occurrence, FTS row, correction.
    let c = store.counts().unwrap();
    assert_eq!(c.blobs, 1);
    assert_eq!(c.occurrences, 1);
    assert_eq!(c.live_occurrences, 1);
    assert_eq!(c.fts_rows, 1);
    assert_eq!(c.corrections, 1);
    assert_eq!(c.orphaned_corrections, 0);
    let info = store.get_occurrence(&occ).unwrap().unwrap();
    assert!(info.reviewed && !info.deleted && info.blob_hash == blob_hash);
    let corrections = store.corrections_for(&occ).unwrap();
    assert_eq!(corrections.len(), 1);
    assert_eq!(corrections[0].corrected_value, "EUR 51.00");
    assert!(!corrections[0].orphaned);
    let hits = store
        .search_passages("personal", "needle-mig-42", 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(
        store
            .resolve_locator(&occ, &hits[0].passage.locator)
            .is_ok()
    );
    // The new v2 tables exist and are usable on the migrated database.
    let v = unit_vec(256, 7);
    store
        .put_embedding(&occ, 0, "enc-256", 0, body.len(), &v)
        .unwrap();
    assert_eq!(store.embedding_count().unwrap(), 1);
    let hits = store
        .search_hybrid("personal", "needle-mig-42", "enc-256", Some(&v), 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].occurrence_id, occ);
    assert!(hits[0].lexical_rank.is_some() && hits[0].vector_rank.is_some());
    assert!(
        store
            .resolve_locator(&occ, &hits[0].passage.locator)
            .is_ok()
    );
    // Reopening the migrated database is now a plain v2 open.
    drop(store);
    let store = NativeStore::open(&t.db(), KEY).unwrap();
    assert_eq!(store.schema_version().unwrap(), "2");
    assert_eq!(store.embedding_count().unwrap(), 1);
    assert_eq!(store.counts().unwrap().fts_rows, 1);
    assert!(matches!(
        expect_err(NativeStore::open(&t.db(), WRONG_KEY)),
        StoreError::Auth(_)
    ));
}

#[test]
fn hybrid_zero_overlap_semantic_paraphrase_resolves_via_locator() {
    let t = TempStore::new("hybrid-paraphrase");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let body_a = "Ferry departs Tallinn at nine with the cabin reserved.\n";
    let body_b = "Completely unrelated words about mountains and rivers.\n";
    let raw_a = mail("hp-a", "Harbor crossing", body_a);
    let raw_b = mail("hp-b", "Mountains", body_b);
    let (occ_a, _) = ingest(&mut store, "personal", "hp-a", &raw_a);
    let (occ_b, _) = ingest(&mut store, "personal", "hp-b", &raw_b);
    let va = unit_vec(256, 11);
    let vb = unit_vec(256, 99);
    store
        .put_embedding(&occ_a, 0, "enc-256", 0, body_a.len(), &va)
        .unwrap();
    store
        .put_embedding(&occ_b, 0, "enc-256", 0, body_b.len(), &vb)
        .unwrap();
    // Zero lexical overlap: the query shares no token with either body.
    let query = "zzqq xxww vvyy";
    assert!(
        store
            .search_passages("personal", query, 8)
            .unwrap()
            .is_empty()
    );
    // ... but the semantic channel still finds A via the persisted vector.
    let hits = store
        .search_hybrid("personal", query, "enc-256", Some(&va), 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].occurrence_id, occ_a);
    assert!(hits[0].lexical_rank.is_none());
    assert_eq!(hits[0].vector_rank, Some(1));
    assert!(hits[0].vector_score.unwrap() > 0.99);
    assert!((hits[0].rrf_score - (1.2 / 61.0 + 0.05)).abs() < 1e-12);
    // The hit's passage locator resolves cleanly against the occurrence.
    let resolved = store
        .resolve_locator(&occ_a, &hits[0].passage.locator)
        .unwrap();
    assert_eq!(resolved.span.text, body_a);
    assert_eq!(hits[0].passage.text, body_a);
    // Graceful degradation: query_vec None -> pure FTS5 (empty here), and a
    // lexical query with no vector returns hits with vector_rank None.
    assert!(
        store
            .search_hybrid("personal", query, "enc-256", None, 8)
            .unwrap()
            .is_empty()
    );
    let lex = store
        .search_hybrid("personal", "ferry tallinn", "enc-256", None, 8)
        .unwrap();
    assert_eq!(lex.len(), 1);
    assert_eq!(lex[0].occurrence_id, occ_a);
    assert!(lex[0].lexical_rank.is_some() && lex[0].vector_rank.is_none());
    assert!(lex[0].vector_score.is_none());
    // An encoder with no embeddings at all degrades to pure FTS5 too.
    let none = store
        .search_hybrid("personal", "ferry tallinn", "enc-other", Some(&va), 8)
        .unwrap();
    assert_eq!(none.len(), 1);
    assert!(none[0].vector_rank.is_none());
}

#[test]
fn hybrid_rrf_promotes_dual_channel_match_over_distractors() {
    let t = TempStore::new("hybrid-rrf");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let body_both = "Refund status for the account please.\n";
    let body_lex = "Refund requested again today.\n";
    let body_vec = "Nothing lexical here at all.\n";
    let (occ_both, _) = ingest(
        &mut store,
        "personal",
        "rrf-both",
        &mail("rrf1", "Both", body_both),
    );
    let (occ_lex, _) = ingest(
        &mut store,
        "personal",
        "rrf-lex",
        &mail("rrf2", "Lex", body_lex),
    );
    let (occ_vec, _) = ingest(
        &mut store,
        "personal",
        "rrf-vec",
        &mail("rrf3", "Vec", body_vec),
    );
    let q = unit_vec(256, 5);
    let v_both = perturbed(&q, 1, 0.01); // cosine ~1 with the query
    let v_vec = perturbed(&q, 2, 0.03); // also close
    let v_lex = unit_vec(256, 777); // orthogonal distractor
    store
        .put_embedding(&occ_both, 0, "enc-256", 0, body_both.len(), &v_both)
        .unwrap();
    store
        .put_embedding(&occ_lex, 0, "enc-256", 0, body_lex.len(), &v_lex)
        .unwrap();
    store
        .put_embedding(&occ_vec, 0, "enc-256", 0, body_vec.len(), &v_vec)
        .unwrap();
    assert!(cosine(&q, &v_both) > cosine(&q, &v_vec));
    let hits = store
        .search_hybrid("personal", "refund", "enc-256", Some(&q), 8)
        .unwrap();
    assert_eq!(hits.len(), 3);
    // The doc matched by BOTH channels wins via weighted RRF + top-rank bonus.
    assert_eq!(hits[0].occurrence_id, occ_both);
    assert!(hits[0].lexical_rank.is_some());
    assert_eq!(hits[0].vector_rank, Some(1));
    assert!(hits[0].vector_score.unwrap() > cosine(&q, &v_vec));
    // qmd-style fusion: lexical weight 1.0, vector weight 1.2, +0.05 top-rank
    // bonus (best channel rank is 1 here).
    let both_rrf = 1.0 / (60.0 + hits[0].lexical_rank.unwrap() as f64)
        + 1.2 / (60.0 + hits[0].vector_rank.unwrap() as f64)
        + 0.05;
    assert!((hits[0].rrf_score - both_rrf).abs() < 1e-12);
    // RRF ordering is strictly by fused score.
    for w in hits.windows(2) {
        assert!(w[0].rrf_score >= w[1].rrf_score);
    }
    // The vector-only doc has no lexical rank; the lexical-only doc is not
    // the vector rank-1 candidate.
    let vec_only = hits.iter().find(|h| h.occurrence_id == occ_vec).unwrap();
    assert!(vec_only.lexical_rank.is_none());
    assert_eq!(vec_only.vector_rank, Some(2));
    let lex_only = hits.iter().find(|h| h.occurrence_id == occ_lex).unwrap();
    assert!(lex_only.lexical_rank.is_some());
    assert_ne!(lex_only.vector_rank, Some(1));
    // Every hit resolves via resolve_locator.
    for h in &hits {
        assert!(
            store
                .resolve_locator(&h.occurrence_id, &h.passage.locator)
                .is_ok()
        );
    }
}

#[test]
fn hard_token_safety_never_returns_wrong_identifier_via_semantics() {
    let t = TempStore::new("hard-token");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let body_right = "Booking HX-7028 confirmed for the harbor suite.\n";
    let body_wrong = "Booking HX-9999 confirmed for the harbor suite.\n";
    let (occ_right, _) = ingest(
        &mut store,
        "personal",
        "ht-r",
        &mail("ht1", "Right", body_right),
    );
    let (occ_wrong, _) = ingest(
        &mut store,
        "personal",
        "ht-w",
        &mail("ht2", "Wrong", body_wrong),
    );
    let v = unit_vec(256, 3);
    let v_wrong = perturbed(&v, 9, 0.005); // cosine ~0.999 — a semantic neighbor
    assert!(cosine(&v, &v_wrong) > 0.99);
    store
        .put_embedding(&occ_right, 0, "enc-256", 0, body_right.len(), &v)
        .unwrap();
    store
        .put_embedding(&occ_wrong, 0, "enc-256", 0, body_wrong.len(), &v_wrong)
        .unwrap();
    // Identifier query whose query vector is closest to the WRONG doc.
    for qv in [&v, &v_wrong] {
        let hits = store
            .search_hybrid("personal", "HX-7028", "enc-256", Some(qv), 8)
            .unwrap();
        assert!(
            !hits.iter().any(|h| h.occurrence_id == occ_wrong),
            "semantic neighbor with the wrong identifier must never be returned"
        );
        assert!(hits.iter().any(|h| h.occurrence_id == occ_right));
        assert!(
            hits.iter()
                .all(|h| h.passage.text.to_lowercase().contains("hx-7028")),
            "every returned passage must contain the exact hard token"
        );
        for h in &hits {
            assert!(
                store
                    .resolve_locator(&h.occurrence_id, &h.passage.locator)
                    .is_ok()
            );
        }
    }
    // Same for an invoice-style identifier.
    let hits = store
        .search_hybrid("personal", "booking HX-9999", "enc-256", Some(&v), 8)
        .unwrap();
    assert!(hits.iter().any(|h| h.occurrence_id == occ_wrong));
    assert!(!hits.iter().any(|h| h.occurrence_id == occ_right));
}

#[test]
fn put_embedding_fails_closed_on_invalid_vectors_spans_and_occurrences() {
    let t = TempStore::new("put-fail-closed");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    // Multibyte body: "Café" = C(0) a(1) f(2) é(3..5) — index 4 cuts inside é.
    let body = "Café naïve résumé with needle-fc-77 inside.\n";
    let raw = mail("fc77", "Fail closed", body);
    let (occ, _) = ingest(&mut store, "personal", "fc77", &raw);
    let blen = body.len();
    let v8 = unit_vec(8, 1);
    // Non-finite / degenerate / over-cap vectors.
    assert!(
        store
            .put_embedding(&occ, 0, "enc-8", 0, 3, &[f32::NAN])
            .is_err()
    );
    assert!(
        store
            .put_embedding(&occ, 0, "enc-8", 0, 3, &[f32::INFINITY, 1.0])
            .is_err()
    );
    assert!(
        store
            .put_embedding(&occ, 0, "enc-8", 0, 3, &[f32::NEG_INFINITY; 2])
            .is_err()
    );
    assert!(
        store
            .put_embedding(&occ, 0, "enc-8", 0, 3, &[0.0; 8])
            .is_err()
    );
    assert!(store.put_embedding(&occ, 0, "enc-8", 0, 3, &[]).is_err());
    assert!(
        store
            .put_embedding(
                &occ,
                0,
                "enc-8",
                0,
                3,
                &vec![1.0; vestrum_core::store::MAX_EMBEDDING_DIM + 1]
            )
            .is_err()
    );
    // Invalid spans (fail closed).
    assert!(store.put_embedding(&occ, 0, "enc-8", 5, 2, &v8).is_err()); // start > end
    assert!(store.put_embedding(&occ, 0, "enc-8", 2, 2, &v8).is_err()); // empty
    assert!(
        store
            .put_embedding(&occ, 0, "enc-8", 0, blen + 10, &v8)
            .is_err()
    ); // past end
    assert!(store.put_embedding(&occ, 0, "enc-8", 0, 4, &v8).is_err()); // cuts é
    assert!(store.put_embedding(&occ, 0, "enc-8", 4, blen, &v8).is_err()); // cuts é
    // Missing / deleted occurrence.
    assert!(
        store
            .put_embedding("occ:nope", 0, "enc-8", 0, 3, &v8)
            .is_err()
    );
    let (occ_d, _) = ingest(
        &mut store,
        "personal",
        "fc-del",
        &mail("fcd", "Del", "needle-fc-del\n"),
    );
    store.delete_occurrence(&occ_d).unwrap();
    assert!(store.put_embedding(&occ_d, 0, "enc-8", 0, 3, &v8).is_err());
    // Empty encoder id.
    assert!(store.put_embedding(&occ, 0, "", 0, 3, &v8).is_err());
    // A valid write succeeds (char-boundary span 0..3).
    store.put_embedding(&occ, 0, "enc-8", 0, 3, &v8).unwrap();
    assert_eq!(store.embedding_count_for(&occ).unwrap(), 1);
    // Dim mismatch for the same (occurrence, encoder) fails closed.
    assert!(
        store
            .put_embedding(&occ, 1, "enc-8", 0, 3, &unit_vec(16, 2))
            .is_err()
    );
    // A different encoder may use a different dim.
    store
        .put_embedding(&occ, 0, "enc-16", 0, 3, &unit_vec(16, 2))
        .unwrap();
    assert_eq!(store.embedding_count_for(&occ).unwrap(), 2);
    // Over-cap span on a long body.
    let long_body = "word ".repeat(400); // 2000 bytes > WINDOW_CAP
    let (occ_l, _) = ingest(
        &mut store,
        "personal",
        "fc-long",
        &mail("fcl", "Long", &long_body),
    );
    assert!(
        store
            .put_embedding(&occ_l, 0, "enc-8", 0, vestrum_core::WINDOW_CAP + 1, &v8)
            .is_err()
    );
    // search_hybrid fails closed on an invalid query vector.
    assert!(
        store
            .search_hybrid("personal", "needle", "enc-8", Some(&[f32::NAN; 8]), 8)
            .is_err()
    );
    assert!(
        store
            .search_hybrid("personal", "needle", "enc-8", Some(&[0.0; 8]), 8)
            .is_err()
    );
    assert!(
        store
            .search_vectors("personal", "enc-8", &[f32::INFINITY; 8], 8)
            .is_err()
    );
}

#[test]
fn embeddings_are_isolated_per_account_and_unreview_hides_immediately() {
    let t = TempStore::new("embed-isolation");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let body = "Shared message with needle-iso-5 inside.\n";
    let raw = mail("iso1", "Shared", body);
    let (p_occ, p_blob) = ingest(&mut store, "personal", "msg-iso1", &raw);
    let (w_occ, w_blob) = ingest(&mut store, "work", "msg-iso1", &raw);
    assert_eq!(p_blob, w_blob);
    let v = unit_vec(256, 21);
    store
        .put_embedding(&p_occ, 0, "enc-256", 0, body.len(), &v)
        .unwrap();
    store
        .put_embedding(&w_occ, 0, "enc-256", 0, body.len(), &v)
        .unwrap();
    assert!(store.enqueue_embedding_job(&p_occ, "enc-256").unwrap());
    assert!(store.enqueue_embedding_job(&w_occ, "enc-256").unwrap());
    // Each account sees only its own occurrence.
    let hits_p = store
        .search_hybrid("personal", "needle-iso-5", "enc-256", Some(&v), 8)
        .unwrap();
    assert!(hits_p.iter().any(|h| h.occurrence_id == p_occ));
    assert!(!hits_p.iter().any(|h| h.occurrence_id == w_occ));
    let hits_w = store
        .search_hybrid("work", "needle-iso-5", "enc-256", Some(&v), 8)
        .unwrap();
    assert!(hits_w.iter().any(|h| h.occurrence_id == w_occ));
    assert!(!hits_w.iter().any(|h| h.occurrence_id == p_occ));
    // Unreview work: zero leak immediately across BOTH channels.
    assert!(store.set_reviewed(&w_occ, false).unwrap());
    assert!(
        store
            .search_hybrid("work", "needle-iso-5", "enc-256", Some(&v), 8)
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .search_vectors("work", "enc-256", &v, 8)
            .unwrap()
            .is_empty()
    );
    assert_eq!(store.fts_match_count("\"needle-iso-5\"").unwrap(), 1);
    // Personal is untouched and still fully searchable + resolvable.
    let hits_p = store
        .search_hybrid("personal", "needle-iso-5", "enc-256", Some(&v), 8)
        .unwrap();
    assert_eq!(hits_p.len(), 1);
    assert!(
        store
            .resolve_locator(&p_occ, &hits_p[0].passage.locator)
            .is_ok()
    );
    // Re-review restores work (embeddings were retained, excluded only).
    assert!(store.set_reviewed(&w_occ, true).unwrap());
    assert!(
        !store
            .search_hybrid("work", "needle-iso-5", "enc-256", Some(&v), 8)
            .unwrap()
            .is_empty()
    );
    // Deleting work removes its embeddings and jobs in the same transaction;
    // personal's remain searchable.
    let out = store.delete_occurrence(&w_occ).unwrap();
    assert!(out.existed && !out.blob_removed);
    assert_eq!(out.embeddings_removed, 1);
    assert_eq!(store.embedding_count_for(&w_occ).unwrap(), 0);
    assert_eq!(store.embedding_count().unwrap(), 1);
    assert_eq!(store.embedding_job_count().unwrap(), 1);
    assert!(
        store
            .search_hybrid("work", "needle-iso-5", "enc-256", Some(&v), 8)
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .search_vectors("work", "enc-256", &v, 8)
            .unwrap()
            .is_empty()
    );
    let hits_p = store
        .search_hybrid("personal", "needle-iso-5", "enc-256", Some(&v), 8)
        .unwrap();
    assert_eq!(hits_p.len(), 1);
    assert_eq!(hits_p[0].occurrence_id, p_occ);
    // Deleting personal too purges the orphaned blob AND its embeddings.
    let out = store.delete_occurrence(&p_occ).unwrap();
    assert!(out.blob_removed);
    assert_eq!(out.embeddings_removed, 1);
    assert_eq!(store.embedding_count().unwrap(), 0);
    assert_eq!(store.embedding_job_count().unwrap(), 0);
    assert_eq!(store.counts().unwrap().blobs, 0);
}

#[test]
fn pending_embedding_jobs_lists_only_live_reviewed_without_current_embeddings() {
    let t = TempStore::new("pending-jobs");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let (occ1, _) = ingest(
        &mut store,
        "personal",
        "pj1",
        &mail("pj1", "One", "needle-pj-1 alpha\n"),
    );
    let (occ2, _) = ingest(
        &mut store,
        "personal",
        "pj2",
        &mail("pj2", "Two", "needle-pj-2 beta\n"),
    );
    let body3 = "needle-pj-3 gamma\n";
    let (occ3, _) = ingest(&mut store, "personal", "pj3", &mail("pj3", "Three", body3));
    // occ2 is ingested unreviewed.
    let out = store
        .ingest_eml(
            "personal",
            "pj2b",
            &mail("pj2b", "TwoB", "needle-pj-2b\n"),
            false,
        )
        .unwrap();
    let occ2u = out.occurrence_id;
    assert!(!out.indexed);
    // Enqueue jobs for all four; the deleted one fails closed.
    for occ in [&occ1, &occ2, &occ3, &occ2u] {
        assert!(store.enqueue_embedding_job(occ, "enc-256").unwrap());
    }
    // Enqueue is idempotent while pending.
    assert!(!store.enqueue_embedding_job(&occ1, "enc-256").unwrap());
    let (occ_del, _) = ingest(
        &mut store,
        "personal",
        "pj-del",
        &mail("pjd", "Del", "needle-pj-del\n"),
    );
    store.delete_occurrence(&occ_del).unwrap();
    assert!(store.enqueue_embedding_job(&occ_del, "enc-256").is_err());
    // Only live, REVIEWED occurrences without current embeddings are listed.
    let pending = store.pending_embedding_jobs("enc-256", 100).unwrap();
    let ids: Vec<&str> = pending.iter().map(|j| j.occurrence_id.as_str()).collect();
    assert!(ids.contains(&occ1.as_str()));
    assert!(ids.contains(&occ3.as_str()));
    assert!(
        !ids.contains(&occ2u.as_str()),
        "unreviewed must not be listed"
    );
    assert!(pending.iter().all(|j| j.state == "pending"));
    // Another encoder's queue is separate.
    assert!(
        store
            .pending_embedding_jobs("enc-other", 100)
            .unwrap()
            .is_empty()
    );
    // Once a current-projection embedding exists, the job leaves the queue.
    store
        .put_embedding(&occ3, 0, "enc-256", 0, body3.len(), &unit_vec(256, 31))
        .unwrap();
    let pending = store.pending_embedding_jobs("enc-256", 100).unwrap();
    let ids: Vec<&str> = pending.iter().map(|j| j.occurrence_id.as_str()).collect();
    assert!(!ids.contains(&occ3.as_str()));
    // put_embedding also marked the matching job row done.
    assert_eq!(store.embedding_job_count().unwrap(), 4);
    // fail_embedding_job transitions a pending job to failed (attempt counted)
    // and it leaves the pending queue until re-enqueued.
    assert!(store.fail_embedding_job(&occ1, "enc-256").unwrap());
    let pending = store.pending_embedding_jobs("enc-256", 100).unwrap();
    assert!(!pending.iter().any(|j| j.occurrence_id == occ1));
    assert!(store.enqueue_embedding_job(&occ1, "enc-256").unwrap());
    assert!(
        store
            .pending_embedding_jobs("enc-256", 100)
            .unwrap()
            .iter()
            .any(|j| j.occurrence_id == occ1)
    );
}

#[test]
fn reingest_changed_bytes_purges_stale_embeddings_and_requeues_job() {
    let t = TempStore::new("reingest-purge");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let raw1 = mail("rp1", "Version one", "First body needle-rp-1.\n");
    let out = store.ingest_eml("personal", "rp1", &raw1, true).unwrap();
    let occ = out.occurrence_id;
    let v = unit_vec(256, 41);
    assert!(store.enqueue_embedding_job(&occ, "enc-256").unwrap());
    store
        .put_embedding(&occ, 0, "enc-256", 0, "First body needle-rp-1.\n".len(), &v)
        .unwrap();
    assert_eq!(store.embedding_count_for(&occ).unwrap(), 1);
    // Same external id, NEW bytes -> new blob: stale vectors must be purged
    // and a fresh pending job enqueued for the previously used encoder.
    let raw2 = mail("rp1", "Version two", "Second body needle-rp-2.\n");
    let out2 = store.ingest_eml("personal", "rp1", &raw2, true).unwrap();
    assert_ne!(out2.blob_hash, out.blob_hash);
    assert_eq!(out2.embeddings_purged, 1);
    assert_eq!(out2.embedding_jobs_enqueued, 1);
    assert_eq!(store.embedding_count_for(&occ).unwrap(), 0);
    let pending = store.pending_embedding_jobs("enc-256", 10).unwrap();
    assert!(
        pending
            .iter()
            .any(|j| j.occurrence_id == occ && j.state == "pending")
    );
    // The stale vector can never answer anymore.
    assert!(
        store
            .search_hybrid("personal", "needle-rp-1", "enc-256", Some(&v), 8)
            .unwrap()
            .is_empty()
    );
    assert!(
        store
            .search_passages("personal", "needle-rp-1", 8)
            .unwrap()
            .is_empty()
    );
    // Re-embedding the new projection works and is searchable again.
    let body2 = "Second body needle-rp-2.\n";
    store
        .put_embedding(&occ, 0, "enc-256", 0, body2.len(), &v)
        .unwrap();
    let hits = store
        .search_hybrid("personal", "needle-rp-2", "enc-256", Some(&v), 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].occurrence_id, occ);
    assert!(
        store
            .resolve_locator(&occ, &hits[0].passage.locator)
            .is_ok()
    );
    // Re-ingesting UNCHANGED bytes keeps the embedding (no purge, no requeue).
    let out3 = store.ingest_eml("personal", "rp1", &raw2, true).unwrap();
    assert_eq!(out3.embeddings_purged, 0);
    assert_eq!(out3.embedding_jobs_enqueued, 0);
    assert_eq!(store.embedding_count_for(&occ).unwrap(), 1);
}

#[test]
fn rebuild_derived_purges_stale_embeddings_but_never_corrections() {
    let t = TempStore::new("rebuild-purge");
    let mut store = NativeStore::open(&t.db(), KEY).unwrap();
    let body = "Body needle-rb-9 with amount EUR 49.95.\n";
    let (occ, _) = ingest(&mut store, "personal", "rb1", &mail("rb1", "Rebuild", body));
    store
        .add_correction(&occ, "Amount", "EUR 51.00", Some("user fix"))
        .unwrap();
    let v = unit_vec(256, 51);
    store
        .put_embedding(&occ, 0, "enc-256", 0, body.len(), &v)
        .unwrap();
    assert!(store.enqueue_embedding_job(&occ, "enc-256").unwrap());
    // Simulate a stale projection digest on the embedding row (a second
    // connection with the same key; the store connection is idle).
    {
        let conn = rusqlite::Connection::open(t.db()).unwrap();
        conn.execute_batch(&format!("PRAGMA key = '{KEY}';"))
            .unwrap();
        conn.execute(
            "UPDATE occurrence_embeddings SET body_sha256 = 'stale-digest'",
            [],
        )
        .unwrap();
    }
    let stats = store.rebuild_derived().unwrap();
    assert_eq!(stats.embeddings_purged, 1);
    assert_eq!(
        stats.embedding_jobs_purged, 0,
        "live occurrence keeps its job"
    );
    assert_eq!(stats.fts_rows_rebuilt, 1);
    assert_eq!(stats.corrections_preserved, 1);
    assert_eq!(store.embedding_count().unwrap(), 0);
    // Corrections survive exactly, never orphaned by a rebuild.
    let cs = store.corrections_for(&occ).unwrap();
    assert_eq!(cs.len(), 1);
    assert_eq!(cs[0].corrected_value, "EUR 51.00");
    assert!(!cs[0].orphaned);
    // FTS5 was rebuilt from the canonical tables and still resolves.
    let hits = store.search_passages("personal", "needle-rb-9", 8).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(
        store
            .resolve_locator(&occ, &hits[0].passage.locator)
            .is_ok()
    );
}

#[test]
fn embeddings_and_jobs_survive_restart_durably() {
    let t = TempStore::new("embed-restart");
    let body = "Persistent needle-rs-emb-3 here.\n";
    let (occ_a, occ_b);
    let v = unit_vec(256, 61);
    {
        let mut store = NativeStore::open(&t.db(), KEY).unwrap();
        let a = ingest(&mut store, "personal", "rs-a", &mail("rsa", "A", body));
        let b = ingest(
            &mut store,
            "personal",
            "rs-b",
            &mail("rsb", "B", "Other needle-rs-b-4.\n"),
        );
        occ_a = a.0;
        occ_b = b.0;
        store
            .put_embedding(&occ_a, 0, "enc-256", 0, body.len(), &v)
            .unwrap();
        assert!(store.enqueue_embedding_job(&occ_b, "enc-256").unwrap());
        assert_eq!(store.embedding_count().unwrap(), 1);
        assert_eq!(store.embedding_job_count().unwrap(), 1);
    }
    // Cold reopen: the encrypted embedding and the job are durable.
    let store = NativeStore::open(&t.db(), KEY).unwrap();
    assert_eq!(store.schema_version().unwrap(), "2");
    assert_eq!(store.embedding_count().unwrap(), 1);
    assert_eq!(store.embedding_job_count().unwrap(), 1);
    let hits = store
        .search_hybrid("personal", "persistent", "enc-256", Some(&v), 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].occurrence_id, occ_a);
    assert!(
        store
            .resolve_locator(&occ_a, &hits[0].passage.locator)
            .is_ok()
    );
    let pending = store.pending_embedding_jobs("enc-256", 10).unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].occurrence_id, occ_b);
    assert_eq!(pending[0].state, "pending");
    // Wrong key still fails closed after restart.
    assert!(matches!(
        expect_err(NativeStore::open(&t.db(), WRONG_KEY)),
        StoreError::Auth(_)
    ));
}

#[test]
fn raw_db_bytes_hide_plaintext_and_raw_vector_floats() {
    let t = TempStore::new("raw-vector-bytes");
    let body = "Secret body with needle-vec-raw-8 inside.\n";
    let v = unit_vec(256, 71);
    {
        let mut store = NativeStore::open(&t.db(), KEY).unwrap();
        let (occ, _) = ingest(
            &mut store,
            "personal",
            "rv1",
            &mail("rv1", "Secret subject vecraw", body),
        );
        store
            .put_embedding(&occ, 0, "enc-256", 0, body.len(), &v)
            .unwrap();
        store.checkpoint().unwrap();
    }
    let db = raw_db_bytes(&t);
    let wal = std::fs::read(t.db().with_file_name("store.db-wal")).unwrap_or_default();
    // No plaintext mail content...
    assert!(!contains(&db, b"needle-vec-raw-8"));
    assert!(!contains(&db, b"Secret subject vecraw"));
    assert!(!contains(&db, b"Secret body with"));
    assert!(!contains(&wal, b"needle-vec-raw-8"));
    // ...and no raw unencrypted little-endian f32 vector bytes either: the
    // 1024-byte float pattern of the stored embedding appears nowhere in the
    // raw database or WAL (SQLCipher encrypts the pages).
    let le = stored_le_bytes(&v);
    assert_eq!(le.len(), 256 * 4);
    assert!(!contains(&db, &le), "raw vector bytes leaked into .db");
    assert!(!contains(&wal, &le), "raw vector bytes leaked into -wal");
    // Sanity: the same pattern IS what the API returns (decrypted), proving
    // the check above targets exactly the persisted encoding.
    let store = NativeStore::open(&t.db(), KEY).unwrap();
    let hits = store
        .search_hybrid("personal", "needle-vec-raw-8", "enc-256", Some(&v), 8)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].vector_score.unwrap() > 0.99);
}
