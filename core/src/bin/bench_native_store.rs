//! Scale & restart benchmark for the native persistent encrypted store
//! (`core/src/store/`). Synthetic deterministic generator only — no external
//! fixtures, no network, no device access.
//!
//! Measures, at 1,000 and 10,000 synthetic messages:
//! - encrypted DB ingestion time and on-disk size,
//! - raw-file plaintext absence (secret needle strings must not appear in
//!   the raw `.db` bytes),
//! - cold reopen + auth verify time and wrong-key rejection,
//! - FTS5 query p50/p95 latency with exact `Locator` resolution,
//! - delete propagation latency, zero-leak verification and restart
//!   persistence,
//! - two-account shared-blob isolation at bench scale.
//!
//! Prints a human-readable summary to stderr and the exact report as JSON on
//! stdout.
use std::path::{Path, PathBuf};
use std::time::Instant;
use vestrum_core::store::{NativeStore, StoreError, occurrence_id_for};

const SEED: u64 = 0x5EED_5EED_5EED_5EED;
const BENCH_KEY: &str = "vestrum-bench-synthetic-passphrase";
const WRONG_KEY: &str = "vestrum-bench-wrong-key";

/// Deterministic xorshift64* PRNG — no external crates, fully reproducible.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len() as u64) as usize]
    }
}

const FIRST: &[&str] = &[
    "Ada", "Bruno", "Celia", "Dario", "Elena", "Felix", "Greta", "Hugo", "Iris", "Jonas", "Kira",
    "Lukas", "Mara", "Nico", "Olga", "Pavel", "Quira", "Ruben", "Sara", "Tomas",
];
const LAST: &[&str] = &[
    "Amsler",
    "Brandt",
    "Coseru",
    "Dumitrescu",
    "Eberle",
    "Falk",
    "Gruber",
    "Haas",
    "Ionescu",
    "Jost",
    "Keller",
    "Linder",
    "Moser",
    "Neagu",
    "Oswald",
    "Peter",
];
const DOMAINS: &[&str] = &["example.test", "synthetic.example", "mail.invalid"];
const SUBJECTS: &[&str] = &[
    "Booking confirmation",
    "Revised itinerary",
    "Invoice",
    "Travel update",
    "Reservation details",
    "Payment receipt",
    "Schedule change",
    "Ferry timetable",
    "Hotel folio",
    "Refund notice",
];
const WORDS: &[&str] = &[
    "please",
    "confirm",
    "the",
    "details",
    "below",
    "regards",
    "booking",
    "travel",
    "account",
    "update",
    "attached",
    "reference",
    "amount",
    "departure",
    "arrival",
    "platform",
    "baggage",
    "check",
    "status",
    "route",
    "note",
    "kindly",
    "review",
    "summary",
    "itinerary",
    "vault",
];
const MONTHS: &[&str] = &[
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
const DOWS: &[&str] = &["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];

/// Sakamoto's algorithm: 0 = Sunday.
fn weekday(y: i64, m: i64, d: i64) -> i64 {
    const T: [i64; 12] = [0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4];
    let y = if m < 3 { y - 1 } else { y };
    (y + y / 4 - y / 100 + y / 400 + T[(m - 1) as usize] + d).rem_euclid(7)
}

fn sentence(rng: &mut Rng) -> String {
    let n = 6 + rng.below(8) as usize;
    let mut words: Vec<&str> = Vec::with_capacity(n);
    for _ in 0..n {
        words.push(rng.pick(WORDS));
    }
    let mut s = words.join(" ");
    s.push('.');
    let mut chars = s.chars();
    chars.next().unwrap().to_uppercase().collect::<String>() + chars.as_str()
}

/// Unique secret token embedded in message `idx`'s body — used for the
/// raw-file plaintext-absence and FTS zero-leak checks.
fn needle_of(idx: usize) -> String {
    format!(
        "zxneedle-{:08x}-{:06x}-qk",
        (SEED & 0xffff_ffff) as u32,
        idx
    )
}

fn gen_message(rng: &mut Rng, idx: usize) -> (Vec<u8>, String) {
    let name = format!("{} {}", rng.pick(FIRST), rng.pick(LAST));
    let addr = format!(
        "{}.{}@{}",
        rng.pick(FIRST).to_lowercase(),
        rng.pick(LAST).to_lowercase(),
        rng.pick(DOMAINS)
    );
    let subject = format!("{} #{}", rng.pick(SUBJECTS), 1000 + rng.below(9000));
    let needle = needle_of(idx);
    let mut body = String::new();
    let paras = 2 + rng.below(3) as usize;
    for p in 0..paras {
        if p == 1 {
            body.push_str(&format!("Reference: BK-{idx:05}\n"));
        }
        let sents = 2 + rng.below(3) as usize;
        for _ in 0..sents {
            body.push_str(&sentence(rng));
            body.push('\n');
        }
        if p == 0 {
            body.push_str(&format!("Tracking token {needle} for this message.\n"));
        }
        body.push('\n');
    }
    body.push_str(&format!(
        "Amount: EUR {:.2}\n",
        20.0 + (rng.below(400) as f64) / 2.0
    ));
    body.push_str(&format!(
        "Departure: {:02} Jan 2026 at {:02}:{:02}\n",
        1 + rng.below(28),
        rng.below(24),
        rng.below(12) * 5
    ));
    let day = 1 + rng.below(28) as i64;
    let mon = 1 + rng.below(12) as i64;
    let date = format!(
        "{}, {:02} {} 2026 {:02}:{:02}:{:02} +0000",
        DOWS[weekday(2026, mon, day) as usize],
        day,
        MONTHS[(mon - 1) as usize],
        rng.below(24),
        rng.below(60),
        rng.below(60)
    );
    let raw = format!(
        "From: {name} <{addr}>\nTo: Vault <vault@example.test>\nMessage-ID: <bench-{idx:06}@synthetic.test>\nSubject: {subject}\nDate: {date}\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    );
    (raw.into_bytes(), subject)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn remove_db_files(db: &Path) {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
    }
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.max(1) - 1]
}

fn latencies(values: &[f64]) -> serde_json::Value {
    let mut s: Vec<f64> = values.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap());
    serde_json::json!({
        "n": s.len(),
        "min_ms": s.first().map(|v| v * 1000.0).unwrap_or(0.0),
        "p50_ms": percentile(&s, 50.0) * 1000.0,
        "p95_ms": percentile(&s, 95.0) * 1000.0,
        "max_ms": s.last().map(|v| v * 1000.0).unwrap_or(0.0),
    })
}

struct ScaleReport {
    value: serde_json::Value,
    summary: Vec<String>,
}

fn bench_scale(root: &Path, n: usize) -> ScaleReport {
    let db = root.join(format!("bench-{n}.db"));
    remove_db_files(&db);
    let mut summary = vec![format!("=== scale {n} messages ===")];
    let mut rng = Rng::new(SEED ^ (n as u64).wrapping_mul(0x9E37_79B9));
    let msgs: Vec<(Vec<u8>, String)> = (0..n).map(|i| gen_message(&mut rng, i)).collect();

    // --- ingestion ---
    let t = Instant::now();
    let mut store = NativeStore::open(&db, BENCH_KEY).expect("open bench store");
    let open_secs = t.elapsed().as_secs_f64();
    let t = Instant::now();
    for (i, (raw, _)) in msgs.iter().enumerate() {
        store
            .ingest_eml("bench", &format!("bench-{i:06}"), raw, true)
            .expect("ingest synthetic message");
    }
    let ingest_secs = t.elapsed().as_secs_f64();
    let wal_before_checkpoint = file_size(&PathBuf::from(format!("{}-wal", db.display())));
    store.checkpoint().expect("checkpoint");
    let db_bytes = file_size(&db);
    let wal_after = file_size(&PathBuf::from(format!("{}-wal", db.display())));
    summary.push(format!(
        "ingest {n} msgs: {ingest_secs:.3}s ({:.0} msg/s), db {db_bytes} bytes, wal before checkpoint {wal_before_checkpoint}",
        n as f64 / ingest_secs
    ));

    // --- raw-file plaintext absence ---
    let raw_db = std::fs::read(&db).expect("read db file");
    let mut leaked: Vec<String> = Vec::new();
    let sample: Vec<usize> = (0..n).step_by((n / 16).max(1)).collect();
    for &i in &sample {
        if contains(&raw_db, needle_of(i).as_bytes()) {
            leaked.push(needle_of(i));
        }
        if contains(&raw_db, msgs[i].1.as_bytes()) {
            leaked.push(format!("subject:{}", msgs[i].1));
        }
    }
    let magic_leak = contains(&raw_db, b"SQLite format 3");
    let header_leak = contains(&raw_db, b"Subject:");
    summary.push(format!(
        "plaintext absence: {} sampled needles/subjects leaked, sqlite-magic leaked: {magic_leak}, 'Subject:' leaked: {header_leak}",
        leaked.len()
    ));

    // --- cold reopen + auth verify ---
    drop(store);
    let t = Instant::now();
    let mut store = NativeStore::open(&db, BENCH_KEY).expect("cold reopen with correct key");
    let reopen_secs = t.elapsed().as_secs_f64();
    let cipher_version = store.pragma_value("cipher_version").unwrap();
    let cipher_provider = store.pragma_value("cipher_provider").unwrap();
    summary.push(format!(
        "cold reopen+auth: {:.1} ms, cipher_version={cipher_version} provider={cipher_provider}",
        reopen_secs * 1000.0
    ));

    // --- wrong key fails closed ---
    let t = Instant::now();
    let wrong = NativeStore::open(&db, WRONG_KEY);
    let wrong_secs = t.elapsed().as_secs_f64();
    let wrong_rejected = matches!(wrong, Err(StoreError::Auth(_)));
    summary.push(format!(
        "wrong key rejected: {wrong_rejected} in {:.1} ms",
        wrong_secs * 1000.0
    ));

    // --- FTS5 query latency with exact locator resolution ---
    let mut q_lat: Vec<f64> = Vec::new();
    let mut total_hits = 0usize;
    let mut rng2 = Rng::new(SEED ^ 0xF75_00D);
    let queries = 200usize;
    for q in 0..queries {
        let i = rng2.below(n as u64) as usize;
        let query = if q % 2 == 0 {
            needle_of(i)
        } else {
            format!("BK-{i:05}")
        };
        let t = Instant::now();
        let hits = store
            .search_passages("bench", &query, 8)
            .expect("search_passages");
        for h in &hits {
            store
                .resolve_locator(&h.occurrence_id, &h.passage.locator)
                .expect("resolve returned locator");
        }
        q_lat.push(t.elapsed().as_secs_f64());
        total_hits += hits.len();
    }
    let ql = latencies(&q_lat);
    summary.push(format!(
        "fts query+resolve: {} queries, hits {total_hits}, p50 {:.3} ms, p95 {:.3} ms",
        q_lat.len(),
        ql["p50_ms"].as_f64().unwrap(),
        ql["p95_ms"].as_f64().unwrap()
    ));

    // --- delete propagation + zero leak + restart persistence ---
    let occs = store.list_occurrences("bench").expect("list occurrences");
    let mut del_lat: Vec<f64> = Vec::new();
    let mut deleted: Vec<(String, usize)> = Vec::new();
    for k in 0..100usize {
        let idx = k * n / 100;
        let occ = &occs[idx];
        let t = Instant::now();
        let out = store
            .delete_occurrence(&occ.occurrence_id)
            .expect("delete occurrence");
        del_lat.push(t.elapsed().as_secs_f64());
        assert!(out.existed && !out.already_deleted);
        let ext_idx: usize = occ
            .external_id
            .strip_prefix("bench-")
            .unwrap()
            .parse()
            .unwrap();
        deleted.push((occ.occurrence_id.clone(), ext_idx));
    }
    let dl = latencies(&del_lat);
    // zero-leak: FTS, search and resolve all fail closed for deleted needles
    let mut leak_after_delete = 0usize;
    for (occ_id, i) in &deleted {
        let needle = needle_of(*i);
        if store.fts_match_count(&format!("\"{needle}\"")).unwrap() != 0 {
            leak_after_delete += 1;
        }
        if !store
            .search_passages("bench", &needle, 8)
            .unwrap()
            .is_empty()
        {
            leak_after_delete += 1;
        }
        if store.resolve_locator(occ_id, &dummy_locator(*i)).is_ok() {
            leak_after_delete += 1;
        }
    }
    store.checkpoint().expect("checkpoint after deletes");
    let raw_db2 = std::fs::read(&db).expect("read db after deletes");
    let wal2 = std::fs::read(format!("{}-wal", db.display())).unwrap_or_default();
    for (_, i) in &deleted {
        let needle = needle_of(*i);
        if contains(&raw_db2, needle.as_bytes()) || contains(&wal2, needle.as_bytes()) {
            leak_after_delete += 1;
        }
    }
    summary.push(format!(
        "delete 100 occurrences: p50 {:.3} ms, p95 {:.3} ms; zero-leak violations after delete: {leak_after_delete}",
        dl["p50_ms"].as_f64().unwrap(),
        dl["p95_ms"].as_f64().unwrap()
    ));

    // --- restart persistence ---
    drop(store);
    let t = Instant::now();
    let store = NativeStore::open(&db, BENCH_KEY).expect("reopen after deletes");
    let restart_secs = t.elapsed().as_secs_f64();
    let c = store.counts().expect("counts after restart");
    let deleted_set: std::collections::BTreeSet<usize> = deleted.iter().map(|(_, i)| *i).collect();
    let surviving_idx = (0..n)
        .find(|i| !deleted_set.contains(i))
        .expect("a survivor exists");
    let surviving = needle_of(surviving_idx);
    let hits_after = store
        .search_passages("bench", &surviving, 8)
        .expect("search after restart");
    let deleted_needle = needle_of(deleted[0].1);
    let hits_deleted = store
        .search_passages("bench", &deleted_needle, 8)
        .expect("search deleted after restart");
    let ok_persistence = c.live_occurrences == (n - 100) as i64
        && c.blobs == (n - 100) as i64
        && c.fts_rows == (n - 100) as i64
        && !hits_after.is_empty()
        && hits_deleted.is_empty();
    summary.push(format!(
        "restart: reopen {:.1} ms, live={} blobs={} fts={}, surviving needle hits {}, deleted needle hits {}, persistence ok: {ok_persistence}",
        restart_secs * 1000.0,
        c.live_occurrences,
        c.blobs,
        c.fts_rows,
        hits_after.len(),
        hits_deleted.len()
    ));

    let value = serde_json::json!({
        "messages": n,
        "ingest": {
            "open_secs": open_secs,
            "ingest_secs": ingest_secs,
            "messages_per_sec": n as f64 / ingest_secs,
        },
        "disk": {
            "db_bytes_after_checkpoint": db_bytes,
            "wal_bytes_before_checkpoint": wal_before_checkpoint,
            "wal_bytes_after_checkpoint": wal_after,
            "bytes_per_message": db_bytes as f64 / n as f64,
        },
        "plaintext_absence": {
            "sampled_needles_and_subjects": sample.len(),
            "leaked": leaked,
            "sqlite_magic_leaked": magic_leak,
            "subject_header_leaked": header_leak,
            "raw_db_bytes_scanned": raw_db.len(),
        },
        "reopen": {
            "cold_reopen_auth_secs": reopen_secs,
            "cipher_version": cipher_version,
            "cipher_provider": cipher_provider,
        },
        "wrong_key": {
            "rejected": wrong_rejected,
            "secs": wrong_secs,
        },
        "fts_query_with_locator_resolution": {
            "queries": queries,
            "total_hits": total_hits,
            "latency": ql,
        },
        "delete_propagation": {
            "deleted": 100,
            "latency": dl,
            "zero_leak_violations": leak_after_delete,
        },
        "restart_persistence": {
            "reopen_secs": restart_secs,
            "live_occurrences": c.live_occurrences,
            "blobs": c.blobs,
            "fts_rows": c.fts_rows,
            "surviving_needle_hits": hits_after.len(),
            "deleted_needle_hits": hits_deleted.len(),
            "ok": ok_persistence,
        },
    });
    ScaleReport { value, summary }
}

/// A syntactically valid but non-matching locator for a deleted occurrence:
/// used only to prove resolve fails closed (any digest works; the occurrence
/// is gone/deleted, which is checked first).
fn dummy_locator(idx: usize) -> vestrum_core::Locator {
    let blob = format!("{:064x}", idx);
    vestrum_core::Locator {
        source: blob.clone(),
        projection: vestrum_core::ProjectionId {
            version: vestrum_core::PROJECTION_VERSION,
            source: blob,
            part: vestrum_core::NO_BODY_PART.into(),
            digest: format!("{:064x}", idx + 1),
        },
        start: 0,
        end: 1,
    }
}

fn bench_shared_blob(root: &Path) -> (serde_json::Value, Vec<String>) {
    let db = root.join("bench-shared.db");
    remove_db_files(&db);
    let mut summary =
        vec!["=== two-account shared blob (200 messages x 2 accounts) ===".to_string()];
    let n = 200usize;
    let mut rng = Rng::new(SEED ^ 0x5A4ED);
    let msgs: Vec<Vec<u8>> = (0..n).map(|i| gen_message(&mut rng, i).0).collect();
    let mut store = NativeStore::open(&db, BENCH_KEY).expect("open shared store");
    for (i, raw) in msgs.iter().enumerate() {
        store
            .ingest_eml("personal", &format!("p-{i:05}"), raw, true)
            .unwrap();
        store
            .ingest_eml("work", &format!("w-{i:05}"), raw, true)
            .unwrap();
    }
    let c0 = store.counts().unwrap();
    assert_eq!(c0.blobs, n as i64, "one canonical blob per message");
    assert_eq!(c0.occurrences, 2 * n as i64);
    assert_eq!(c0.fts_rows, 2 * n as i64);

    // Delete every work occurrence; personal must survive untouched.
    let t = Instant::now();
    for i in 0..n {
        let occ = occurrence_id_for("work", &format!("w-{i:05}"));
        let out = store.delete_occurrence(&occ).unwrap();
        assert!(
            out.existed && !out.blob_removed,
            "blob must survive while personal is live"
        );
    }
    let delete_work_secs = t.elapsed().as_secs_f64();
    let c1 = store.counts().unwrap();
    let needle0 = needle_of(0);
    let personal_hits = store.search_passages("personal", &needle0, 8).unwrap();
    let work_hits = store.search_passages("work", &needle0, 8).unwrap();
    // After deleting work, exactly one FTS row (personal's) may still match.
    let global_fts_after_work_delete = store.fts_match_count(&format!("\"{needle0}\"")).unwrap();
    let personal_resolves = personal_hits
        .first()
        .map(|h| {
            store
                .resolve_locator(&h.occurrence_id, &h.passage.locator)
                .is_ok()
        })
        .unwrap_or(false);
    summary.push(format!(
        "after deleting all work: blobs={} live={} fts={}, personal hits {} (resolves {personal_resolves}), work hits {}",
        c1.blobs, c1.live_occurrences, c1.fts_rows, personal_hits.len(), work_hits.len()
    ));

    // Delete every personal occurrence; blobs and FTS must be fully purged.
    let t = Instant::now();
    for i in 0..n {
        let occ = occurrence_id_for("personal", &format!("p-{i:05}"));
        let out = store.delete_occurrence(&occ).unwrap();
        assert!(
            out.blob_removed,
            "last live occurrence must purge the orphaned blob"
        );
    }
    let delete_personal_secs = t.elapsed().as_secs_f64();
    let c2 = store.counts().unwrap();
    let mut stale = 0i64;
    for i in (0..n).step_by(10) {
        stale += store
            .fts_match_count(&format!("\"{}\"", needle_of(i)))
            .unwrap();
    }
    store.checkpoint().unwrap();
    let raw = std::fs::read(&db).unwrap();
    let mut raw_leak = 0usize;
    for i in (0..n).step_by(10) {
        if contains(&raw, needle_of(i).as_bytes()) {
            raw_leak += 1;
        }
    }
    summary.push(format!(
        "after deleting all personal: blobs={} occurrences={} fts={} stale_fts_matches={stale} raw_needle_leaks={raw_leak}",
        c2.blobs, c2.occurrences, c2.fts_rows
    ));

    let value = serde_json::json!({
        "messages_per_account": n,
        "accounts": ["personal", "work"],
        "shared_blobs": c0.blobs,
        "occurrences_after_ingest": c0.occurrences,
        "delete_work": {
            "secs": delete_work_secs,
            "blobs_after": c1.blobs,
            "live_after": c1.live_occurrences,
            "fts_after": c1.fts_rows,
            "personal_hits_for_shared_needle": personal_hits.len(),
            "personal_locator_resolves": personal_resolves,
            "work_hits_for_shared_needle": work_hits.len(),
            "global_fts_matches_after_work_delete": global_fts_after_work_delete,
        },
        "delete_personal": {
            "secs": delete_personal_secs,
            "blobs_after": c2.blobs,
            "occurrences_after": c2.occurrences,
            "fts_rows_after": c2.fts_rows,
            "stale_fts_matches_after": stale,
            "raw_db_needle_leaks_after": raw_leak,
        },
    });
    (value, summary)
}

fn main() {
    let root =
        std::env::temp_dir().join(format!("vestrum-bench-native-store-{}", std::process::id()));
    std::fs::create_dir_all(&root).expect("create bench temp dir");
    eprintln!("bench workspace: {}", root.display());
    let mut all_summaries: Vec<String> = Vec::new();
    let s1 = bench_scale(&root, 1_000);
    all_summaries.extend(s1.summary);
    let s10 = bench_scale(&root, 10_000);
    all_summaries.extend(s10.summary);
    let (shared, shared_summary) = bench_shared_blob(&root);
    all_summaries.extend(shared_summary);

    let report = serde_json::json!({
        "tool": "bench_native_store",
        "branch": "review/native-store-foundation",
        "arch": std::env::consts::ARCH,
        "os": std::env::consts::OS,
        "seed": format!("{SEED:#x}"),
        "encryption": "SQLCipher AES-256, PBKDF2-HMAC-SHA512 (256,000 iters) for passphrases + open_raw_key([u8; 32]) for hardware keys, WAL, foreign_keys=ON, secure_delete=ON",
        "scales": {
            "1000": s1.value,
            "10000": s10.value,
        },
        "shared_blob_two_account": shared,
    });
    for line in &all_summaries {
        eprintln!("{line}");
    }
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    let _ = std::fs::remove_dir_all(&root);
}
