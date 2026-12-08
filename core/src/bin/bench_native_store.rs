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
//! - encrypted 256-dim embedding write throughput (EmbeddingGemma-2
//!   Matryoshka-256 profile) and the resulting DB size overhead,
//! - `search_hybrid` (FTS5 + 256-dim exact cosine RRF + `resolve_locator`)
//!   p50/p95 latency,
//! - delete/unreview zero-leak verification across FTS5, the
//!   `occurrence_embeddings` table AND the raw `.db`/`-wal` bytes (needles
//!   and raw little-endian f32 vector patterns must be absent),
//! - restart persistence of embeddings and encode jobs,
//! - two-account shared-blob isolation at bench scale (FTS + embeddings).
//!
//! Prints a human-readable summary to stderr and the exact report as JSON on
//! stdout.
use std::path::{Path, PathBuf};
use std::time::Instant;
use vestrum_core::store::{NativeStore, StoreError, occurrence_id_for};

const SEED: u64 = 0x5EED_5EED_5EED_5EED;
const BENCH_KEY: &str = "vestrum-bench-synthetic-passphrase";
const WRONG_KEY: &str = "vestrum-bench-wrong-key";
/// Encoder id used for all bench embeddings (EmbeddingGemma-2 Matryoshka-256
/// profile stand-in; the bench never runs a model — vectors are synthetic).
const ENC: &str = "embeddinggemma2-matryoshka-256";
const VEC_DIM: usize = 256;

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

/// Deterministic synthetic `VEC_DIM`-dim L2-normalized vector for message
/// `idx` — a stand-in for an on-device EmbeddingGemma-2 Matryoshka-256
/// embedding (the bench never runs a model).
fn gen_vector(idx: usize) -> Vec<f32> {
    let mut rng = Rng::new(SEED ^ (idx as u64).wrapping_mul(0x1000_01B3));
    let mut v: Vec<f32> = (0..VEC_DIM)
        .map(|_| {
            let u = (rng.next_u64() >> 40) as f32 / (1u32 << 24) as f32;
            2.0 * u - 1.0
        })
        .collect();
    let norm = v
        .iter()
        .map(|x| (*x as f64) * (*x as f64))
        .sum::<f64>()
        .sqrt();
    for x in &mut v {
        *x = (*x as f64 / norm) as f32;
    }
    v
}

/// Span of the first body line of a generated raw message. The generator
/// emits pure-ASCII bodies, so byte offsets are UTF-8 char boundaries and the
/// span is always inside the stored projection and under WINDOW_CAP.
fn first_line_span(raw: &[u8]) -> (usize, usize) {
    let sep = raw
        .windows(2)
        .position(|w| w == b"\n\n")
        .expect("header/body separator");
    let body = &raw[sep + 2..];
    let end = body.iter().position(|&b| b == b'\n').unwrap_or(body.len());
    (0, end.min(vestrum_core::WINDOW_CAP))
}

/// The exact little-endian f32 bytes the store persists for `v` (it
/// L2-normalizes on write with the same f64 math), used for the raw-file
/// unencrypted-float-absence check.
fn stored_le_bytes(v: &[f32]) -> Vec<u8> {
    let norm = v
        .iter()
        .map(|x| (*x as f64) * (*x as f64))
        .sum::<f64>()
        .sqrt();
    let mut b = Vec::with_capacity(v.len() * 4);
    for x in v {
        let f = (*x as f64 / norm) as f32;
        b.extend_from_slice(&f.to_le_bytes());
    }
    b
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

    // --- encrypted embedding writes (256-dim L2-normalized synthetic vectors) ---
    let vectors: Vec<Vec<f32>> = (0..n).map(gen_vector).collect();
    let t = Instant::now();
    for (i, (raw, _)) in msgs.iter().enumerate() {
        let occ = occurrence_id_for("bench", &format!("bench-{i:06}"));
        let (s, e) = first_line_span(raw);
        store
            .put_embedding(&occ, 0, ENC, s, e, &vectors[i])
            .expect("put synthetic embedding");
    }
    let embed_secs = t.elapsed().as_secs_f64();
    store.checkpoint().expect("checkpoint after embeddings");
    let db_bytes_emb = file_size(&db);
    let emb_overhead = db_bytes_emb.saturating_sub(db_bytes);
    assert_eq!(store.embedding_count().expect("embedding count"), n as i64);
    summary.push(format!(
        "embed {n} x {VEC_DIM}-dim encrypted vectors: {embed_secs:.3}s ({:.0} vec/s), db {db_bytes_emb} bytes (overhead {emb_overhead} B = {:.0} B/vector)",
        n as f64 / embed_secs,
        emb_overhead as f64 / n as f64
    ));

    // --- hybrid search (FTS5 + 256-dim exact cosine RRF) + locator resolution ---
    let mut h_lat: Vec<f64> = Vec::new();
    let mut hybrid_hits_total = 0usize;
    let mut hybrid_target_reached = 0usize;
    let mut rng3 = Rng::new(SEED ^ 0x00C0_FFEE);
    for q in 0..queries {
        let i = rng3.below(n as u64) as usize;
        // q % 3 == 2 is a pure-semantic paraphrase: a digit-free query with
        // zero lexical overlap, answered only by the vector channel.
        let query = match q % 3 {
            0 => needle_of(i),
            1 => format!("BK-{i:05}"),
            _ => "qqzz xwvv yyhh".to_string(),
        };
        let t = Instant::now();
        let hits = store
            .search_hybrid("bench", &query, ENC, Some(&vectors[i]), 8)
            .expect("search_hybrid");
        for h in &hits {
            store
                .resolve_locator(&h.occurrence_id, &h.passage.locator)
                .expect("resolve hybrid locator");
        }
        h_lat.push(t.elapsed().as_secs_f64());
        hybrid_hits_total += hits.len();
        if hits
            .iter()
            .any(|h| h.occurrence_id == occurrence_id_for("bench", &format!("bench-{i:06}")))
        {
            hybrid_target_reached += 1;
        }
    }
    let hl = latencies(&h_lat);
    summary.push(format!(
        "hybrid fts+cosine-rrf query+resolve: {} queries, hits {hybrid_hits_total}, target reached {hybrid_target_reached}, p50 {:.3} ms, p95 {:.3} ms",
        h_lat.len(),
        hl["p50_ms"].as_f64().unwrap(),
        hl["p95_ms"].as_f64().unwrap()
    ));

    // --- delete propagation + zero leak + restart persistence ---
    let occs = store.list_occurrences("bench").expect("list occurrences");
    let mut del_lat: Vec<f64> = Vec::new();
    let mut deleted: Vec<(String, usize)> = Vec::new();
    let mut embeddings_removed_total = 0i64;
    for k in 0..100usize {
        let idx = k * n / 100;
        let occ = &occs[idx];
        let t = Instant::now();
        let out = store
            .delete_occurrence(&occ.occurrence_id)
            .expect("delete occurrence");
        del_lat.push(t.elapsed().as_secs_f64());
        assert!(out.existed && !out.already_deleted);
        assert_eq!(
            out.embeddings_removed, 1,
            "each delete must remove its embedding row in the same transaction"
        );
        embeddings_removed_total += out.embeddings_removed;
        let ext_idx: usize = occ
            .external_id
            .strip_prefix("bench-")
            .unwrap()
            .parse()
            .unwrap();
        deleted.push((occ.occurrence_id.clone(), ext_idx));
    }
    let dl = latencies(&del_lat);
    assert_eq!(embeddings_removed_total, 100);
    assert_eq!(
        store.embedding_count().unwrap(),
        (n - 100) as i64,
        "embedding rows must track the deletes exactly"
    );
    // zero-leak: FTS, lexical search, hybrid search, vector search and resolve
    // all fail closed for deleted needles/vectors — the deleted occurrence
    // must be ABSENT from every result list (other occurrences may still
    // legitimately appear via lexical or >=0.02-cosine vector hits)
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
        let hh = store
            .search_hybrid("bench", &needle, ENC, Some(&vectors[*i]), 8)
            .unwrap();
        if hh.iter().any(|h| &h.occurrence_id == occ_id) {
            leak_after_delete += 1;
        }
        let hv = store.search_vectors("bench", ENC, &vectors[*i], 8).unwrap();
        if hv.iter().any(|h| &h.occurrence_id == occ_id) {
            leak_after_delete += 1;
        }
        if store.embedding_count_for(occ_id).unwrap() != 0 {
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
        // The raw little-endian f32 pattern of the deleted occurrence's
        // vector must not survive in the raw bytes either (secure_delete
        // zeroes freed pages; SQLCipher encrypts the rest).
        let le = stored_le_bytes(&vectors[*i]);
        if contains(&raw_db2, &le) || contains(&wal2, &le) {
            leak_after_delete += 1;
        }
    }
    summary.push(format!(
        "delete 100 occurrences (embeddings_removed {embeddings_removed_total}): p50 {:.3} ms, p95 {:.3} ms; zero-leak violations after delete (FTS+lexical+hybrid+vector+rows+resolve+raw db/wal needles AND raw vector floats): {leak_after_delete}",
        dl["p50_ms"].as_f64().unwrap(),
        dl["p95_ms"].as_f64().unwrap()
    ));

    // --- unreview zero-leak: embeddings retained but never returned ---
    let deleted_set: std::collections::BTreeSet<usize> = deleted.iter().map(|(_, i)| *i).collect();
    let unreview_idx: Vec<usize> = (0..50usize)
        .map(|k| (k * n / 50 + n / 100 + 7) % n)
        .filter(|i| !deleted_set.contains(i))
        .collect();
    let mut unreview_violations = 0usize;
    for &i in &unreview_idx {
        let occ = occurrence_id_for("bench", &format!("bench-{i:06}"));
        assert!(store.set_reviewed(&occ, false).unwrap());
        let needle = needle_of(i);
        if store.fts_match_count(&format!("\"{needle}\"")).unwrap() != 0 {
            unreview_violations += 1;
        }
        let hh = store
            .search_hybrid("bench", &needle, ENC, Some(&vectors[i]), 8)
            .unwrap();
        if hh.iter().any(|h| h.occurrence_id == occ) {
            unreview_violations += 1;
        }
        let hv = store.search_vectors("bench", ENC, &vectors[i], 8).unwrap();
        if hv.iter().any(|h| h.occurrence_id == occ) {
            unreview_violations += 1;
        }
        // The embedding row is retained (excluded from search, not deleted).
        if store.embedding_count_for(&occ).unwrap() != 1 {
            unreview_violations += 1;
        }
    }
    let mut restored = 0usize;
    for &i in &unreview_idx {
        let occ = occurrence_id_for("bench", &format!("bench-{i:06}"));
        assert!(store.set_reviewed(&occ, true).unwrap());
        if store
            .search_hybrid("bench", &needle_of(i), ENC, Some(&vectors[i]), 8)
            .unwrap()
            .iter()
            .any(|h| h.occurrence_id == occ)
        {
            restored += 1;
        }
    }
    summary.push(format!(
        "unreview {} occurrences: zero-leak violations {} (fts+hybrid+vector, rows retained); re-review restored {restored}/{}",
        unreview_idx.len(),
        unreview_violations,
        unreview_idx.len()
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
    // Encrypted embeddings and the hybrid channel survive the restart too.
    let emb_after_restart = store
        .embedding_count()
        .expect("embedding count after restart");
    let hybrid_after = store
        .search_hybrid("bench", &surviving, ENC, Some(&vectors[surviving_idx]), 8)
        .expect("hybrid search after restart");
    let hybrid_deleted = store
        .search_hybrid(
            "bench",
            &deleted_needle,
            ENC,
            Some(&vectors[deleted[0].1]),
            8,
        )
        .expect("hybrid search deleted after restart");
    let hybrid_surviving_resolves = hybrid_after
        .first()
        .map(|h| {
            store
                .resolve_locator(&h.occurrence_id, &h.passage.locator)
                .is_ok()
        })
        .unwrap_or(false);
    let ok_persistence = c.live_occurrences == (n - 100) as i64
        && c.blobs == (n - 100) as i64
        && c.fts_rows == (n - 100) as i64
        && c.embeddings == (n - 100) as i64
        && emb_after_restart == (n - 100) as i64
        && !hits_after.is_empty()
        && hits_deleted.is_empty()
        && !hybrid_after.is_empty()
        && hybrid_deleted.is_empty()
        && hybrid_surviving_resolves;
    summary.push(format!(
        "restart: reopen {:.1} ms, live={} blobs={} fts={} embeddings={}, surviving needle hits {} (hybrid {} resolves {hybrid_surviving_resolves}), deleted needle hits {} (hybrid {}) — persistence ok: {ok_persistence}",
        restart_secs * 1000.0,
        c.live_occurrences,
        c.blobs,
        c.fts_rows,
        c.embeddings,
        hits_after.len(),
        hybrid_after.len(),
        hits_deleted.len(),
        hybrid_deleted.len()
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
        "embeddings": {
            "encoder_id": ENC,
            "dim": VEC_DIM,
            "vectors_written": n,
            "write": {
                "secs": embed_secs,
                "vectors_per_sec": n as f64 / embed_secs,
            },
            "disk": {
                "db_bytes_before_embeddings": db_bytes,
                "db_bytes_after_embeddings_checkpoint": db_bytes_emb,
                "overhead_bytes": emb_overhead,
                "overhead_bytes_per_vector": emb_overhead as f64 / n as f64,
            },
        },
        "hybrid_query_with_locator_resolution": {
            "encoder_id": ENC,
            "dim": VEC_DIM,
            "queries": queries,
            "total_hits": hybrid_hits_total,
            "target_occurrence_reached": hybrid_target_reached,
            "latency": hl,
        },
        "delete_propagation": {
            "deleted": 100,
            "embeddings_removed": embeddings_removed_total,
            "latency": dl,
            "zero_leak_violations": leak_after_delete,
            "zero_leak_scope": "FTS match, lexical search, search_hybrid, search_vectors, occurrence_embeddings rows, resolve_locator, raw .db/-wal needle bytes AND raw LE f32 vector bytes",
        },
        "unreview_zero_leak": {
            "unreviewed": unreview_idx.len(),
            "violations": unreview_violations,
            "re_review_restored": restored,
        },
        "restart_persistence": {
            "reopen_secs": restart_secs,
            "live_occurrences": c.live_occurrences,
            "blobs": c.blobs,
            "fts_rows": c.fts_rows,
            "embeddings": c.embeddings,
            "surviving_needle_hits": hits_after.len(),
            "deleted_needle_hits": hits_deleted.len(),
            "hybrid_surviving_hits": hybrid_after.len(),
            "hybrid_surviving_locator_resolves": hybrid_surviving_resolves,
            "hybrid_deleted_hits": hybrid_deleted.len(),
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

    // Embed the first 20 shared messages in BOTH accounts (same blob, two
    // independent occurrence-scoped embedding rows).
    let emb_n = 20usize;
    let vecs: Vec<Vec<f32>> = (0..emb_n).map(gen_vector).collect();
    for i in 0..emb_n {
        let (s, e) = first_line_span(&msgs[i]);
        store
            .put_embedding(
                &occurrence_id_for("personal", &format!("p-{i:05}")),
                0,
                ENC,
                s,
                e,
                &vecs[i],
            )
            .unwrap();
        store
            .put_embedding(
                &occurrence_id_for("work", &format!("w-{i:05}")),
                0,
                ENC,
                s,
                e,
                &vecs[i],
            )
            .unwrap();
    }
    assert_eq!(store.embedding_count().unwrap(), (2 * emb_n) as i64);

    // Delete every work occurrence; personal must survive untouched.
    let t = Instant::now();
    let mut work_emb_removed = 0i64;
    for i in 0..n {
        let occ = occurrence_id_for("work", &format!("w-{i:05}"));
        let out = store.delete_occurrence(&occ).unwrap();
        assert!(
            out.existed && !out.blob_removed,
            "blob must survive while personal is live"
        );
        work_emb_removed += out.embeddings_removed;
    }
    let delete_work_secs = t.elapsed().as_secs_f64();
    assert_eq!(
        work_emb_removed, emb_n as i64,
        "deleting work removes exactly its embedding rows"
    );
    assert_eq!(store.embedding_count().unwrap(), emb_n as i64);
    let c1 = store.counts().unwrap();
    let needle0 = needle_of(0);
    let personal_hits = store.search_passages("personal", &needle0, 8).unwrap();
    let work_hits = store.search_passages("work", &needle0, 8).unwrap();
    let personal_hybrid = store
        .search_hybrid("personal", &needle0, ENC, Some(&vecs[0]), 8)
        .unwrap();
    let work_hybrid = store
        .search_hybrid("work", &needle0, ENC, Some(&vecs[0]), 8)
        .unwrap();
    let work_vectors = store.search_vectors("work", ENC, &vecs[0], 8).unwrap();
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
    let personal_hybrid_resolves = personal_hybrid
        .first()
        .map(|h| {
            store
                .resolve_locator(&h.occurrence_id, &h.passage.locator)
                .is_ok()
        })
        .unwrap_or(false);
    summary.push(format!(
        "after deleting all work: blobs={} live={} fts={} embeddings={}, personal hits {} (resolves {personal_resolves}), work hits {}, personal hybrid {} (resolves {personal_hybrid_resolves}), work hybrid {}, work vectors {}",
        c1.blobs, c1.live_occurrences, c1.fts_rows, c1.embeddings,
        personal_hits.len(), work_hits.len(), personal_hybrid.len(), work_hybrid.len(), work_vectors.len()
    ));
    assert!(!personal_hybrid.is_empty() && personal_hybrid_resolves);
    assert!(work_hybrid.is_empty() && work_vectors.is_empty());

    // Delete every personal occurrence; blobs, FTS and embeddings must be
    // fully purged.
    let t = Instant::now();
    let mut personal_emb_removed = 0i64;
    for i in 0..n {
        let occ = occurrence_id_for("personal", &format!("p-{i:05}"));
        let out = store.delete_occurrence(&occ).unwrap();
        assert!(
            out.blob_removed,
            "last live occurrence must purge the orphaned blob"
        );
        personal_emb_removed += out.embeddings_removed;
    }
    let delete_personal_secs = t.elapsed().as_secs_f64();
    assert_eq!(personal_emb_removed, emb_n as i64);
    let c2 = store.counts().unwrap();
    assert_eq!(c2.embeddings, 0, "all embeddings purged with the blob");
    let mut stale = 0i64;
    for i in (0..n).step_by(10) {
        stale += store
            .fts_match_count(&format!("\"{}\"", needle_of(i)))
            .unwrap();
    }
    let hybrid_after = store
        .search_hybrid("personal", &needle0, ENC, Some(&vecs[0]), 8)
        .unwrap();
    assert!(hybrid_after.is_empty());
    store.checkpoint().unwrap();
    let raw = std::fs::read(&db).unwrap();
    let mut raw_leak = 0usize;
    for i in (0..n).step_by(10) {
        if contains(&raw, needle_of(i).as_bytes()) {
            raw_leak += 1;
        }
    }
    let mut raw_vec_leak = 0usize;
    for v in vecs.iter().take(emb_n) {
        if contains(&raw, &stored_le_bytes(v)) {
            raw_vec_leak += 1;
        }
    }
    summary.push(format!(
        "after deleting all personal: blobs={} occurrences={} fts={} embeddings={} stale_fts_matches={stale} raw_needle_leaks={raw_leak} raw_vector_float_leaks={raw_vec_leak}",
        c2.blobs, c2.occurrences, c2.fts_rows, c2.embeddings
    ));

    let value = serde_json::json!({
        "messages_per_account": n,
        "accounts": ["personal", "work"],
        "shared_blobs": c0.blobs,
        "occurrences_after_ingest": c0.occurrences,
        "delete_work": {
            "secs": delete_work_secs,
            "embeddings_removed": work_emb_removed,
            "blobs_after": c1.blobs,
            "live_after": c1.live_occurrences,
            "fts_after": c1.fts_rows,
            "embeddings_after": c1.embeddings,
            "personal_hits_for_shared_needle": personal_hits.len(),
            "personal_locator_resolves": personal_resolves,
            "work_hits_for_shared_needle": work_hits.len(),
            "personal_hybrid_hits": personal_hybrid.len(),
            "personal_hybrid_locator_resolves": personal_hybrid_resolves,
            "work_hybrid_hits": work_hybrid.len(),
            "work_vector_hits": work_vectors.len(),
            "global_fts_matches_after_work_delete": global_fts_after_work_delete,
        },
        "delete_personal": {
            "secs": delete_personal_secs,
            "embeddings_removed": personal_emb_removed,
            "blobs_after": c2.blobs,
            "occurrences_after": c2.occurrences,
            "fts_rows_after": c2.fts_rows,
            "embeddings_after": c2.embeddings,
            "stale_fts_matches_after": stale,
            "raw_db_needle_leaks_after": raw_leak,
            "raw_db_vector_float_leaks_after": raw_vec_leak,
            "hybrid_hits_after": hybrid_after.len(),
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
        "branch": "review/hybrid-store-mm",
        "arch": std::env::consts::ARCH,
        "os": std::env::consts::OS,
        "seed": format!("{SEED:#x}"),
        "encryption": "SQLCipher AES-256, PBKDF2-HMAC-SHA512 (256,000 iters) for passphrases + open_raw_key([u8; 32]) for hardware keys, WAL, foreign_keys=ON, secure_delete=ON; embeddings (LE f32, L2-normalized) stored as encrypted BLOBs in occurrence_embeddings",
        "embeddings": {"encoder_id": ENC, "dim": VEC_DIM, "profile": "EmbeddingGemma-2 Matryoshka-256 synthetic stand-in"},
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
