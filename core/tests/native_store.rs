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
