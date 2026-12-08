//! FFI bridge tests (`core/src/store/bridge.rs`): every round trip goes through
//! the actual `extern "C"` entry points (`vestrum_store_open_raw_key`,
//! `vestrum_store_call`, `vestrum_store_close`, `vestrum_store_free_string`),
//! exactly as the Android JNI shim calls them. Also vector-tests the Rust
//! SQLCipher crypto provider (`core/src/store/ltc.rs`) against FIPS-197 /
//! NIST SP 800-38A / RFC 4231 / RFC 6070. All mail is synthetic.
#![cfg(not(target_arch = "wasm32"))]

use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::ffi::{CStr, CString};
use std::path::PathBuf;
use vestrum_core::store::bridge::{
    self, vestrum_store_abi_version, vestrum_store_call, vestrum_store_close,
    vestrum_store_free_string, vestrum_store_open_raw_key,
};
use vestrum_core::store::ltc::{
    HashAlg, aes256_cbc_decrypt_into, aes256_cbc_encrypt_into, hmac, pbkdf2_hmac, random_bytes,
};

// ---------------------------------------------------------------------------
// FFI helpers
// ---------------------------------------------------------------------------

struct TempDir {
    dir: PathBuf,
}

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("vestrum-bridge-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        TempDir { dir }
    }
    fn db(&self) -> String {
        self.dir.join("store.db").to_str().unwrap().to_string()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

const KEY_A: [u8; 32] = [0xA5u8; 32];
const KEY_B: [u8; 32] = [0x5Au8; 32];

fn mail(mid: &str, subject: &str, body: &str) -> Vec<u8> {
    format!(
        "From: Desk <desk@example.test>\nMessage-ID: <{mid}@example.test>\nSubject: {subject}\nDate: Mon, 05 Jan 2026 10:00:00 +0000\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
    )
    .into_bytes()
}

/// Call `vestrum_store_open_raw_key` and return the parsed envelope.
unsafe fn ffi_open(path: &str, key: &[u8; 32]) -> Value {
    let c_path = CString::new(path).unwrap();
    let mut k = *key;
    let ptr = unsafe { vestrum_store_open_raw_key(c_path.as_ptr(), k.as_ptr(), k.len()) };
    for b in k.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    assert!(!ptr.is_null(), "open must never return null");
    let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
    unsafe { vestrum_store_free_string(ptr) };
    serde_json::from_str(&s).unwrap()
}

unsafe fn ffi_open_len(path: &str, key_ptr: *const u8, key_len: usize) -> Value {
    let c_path = CString::new(path).unwrap();
    let ptr = unsafe { vestrum_store_open_raw_key(c_path.as_ptr(), key_ptr, key_len) };
    assert!(!ptr.is_null());
    let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
    unsafe { vestrum_store_free_string(ptr) };
    serde_json::from_str(&s).unwrap()
}

unsafe fn ffi_call(handle: u64, op_json: &str) -> Value {
    let c_op = CString::new(op_json).unwrap();
    let ptr = unsafe { vestrum_store_call(handle, c_op.as_ptr()) };
    assert!(!ptr.is_null(), "call must never return null");
    let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
    unsafe { vestrum_store_free_string(ptr) };
    serde_json::from_str(&s).unwrap()
}

unsafe fn ffi_call_raw(handle: u64, op_ptr: *const std::ffi::c_char) -> Value {
    let ptr = unsafe { vestrum_store_call(handle, op_ptr) };
    assert!(!ptr.is_null());
    let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
    unsafe { vestrum_store_free_string(ptr) };
    serde_json::from_str(&s).unwrap()
}

unsafe fn ffi_close(handle: u64) -> Value {
    let ptr = unsafe { vestrum_store_close(handle) };
    assert!(!ptr.is_null());
    let s = unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_string();
    unsafe { vestrum_store_free_string(ptr) };
    serde_json::from_str(&s).unwrap()
}

/// Open a store through the FFI and return (handle, envelope).
unsafe fn open_store(path: &str, key: &[u8; 32]) -> (u64, Value) {
    let env = unsafe { ffi_open(path, key) };
    assert_eq!(env["ok"], true, "open failed: {env}");
    let handle = env["data"]["handle"].as_u64().unwrap();
    assert_ne!(handle, 0);
    (handle, env)
}

/// Run an op and return the `data` payload (panics on error envelope).
unsafe fn op(handle: u64, op: Value) -> Value {
    let env = unsafe { ffi_call(handle, &op.to_string()) };
    assert_eq!(env["ok"], true, "op {} failed: {env}", op["op"]);
    env["data"].clone()
}

/// Run an op expected to fail; returns the error object.
unsafe fn op_err(handle: u64, op: Value) -> Value {
    let env = unsafe { ffi_call(handle, &op.to_string()) };
    assert_eq!(env["ok"], false, "op unexpectedly succeeded: {env}");
    env["error"].clone()
}

fn ingest_op(account: &str, ext: &str, raw: &[u8], reviewed: bool) -> Value {
    json!({
        "op": "ingest_eml",
        "account_id": account,
        "external_id": ext,
        "raw_eml_base64": STANDARD.encode(raw),
        "reviewed": reviewed,
    })
}

// ---------------------------------------------------------------------------
// Crypto provider vectors (FIPS-197, NIST SP 800-38A, RFC 4231, RFC 6070)
// ---------------------------------------------------------------------------

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn aes256_cbc_matches_nist_vectors() {
    // FIPS-197 C.3 (AES-256 single block; CBC with a zero IV on one block is
    // ECB).
    let key: [u8; 32] = hex("603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4")
        .try_into()
        .unwrap();
    let mut iv = [0u8; 16];
    let mut block: [u8; 16] = hex("6bc1bee22e409f96e93d7e117393172a").try_into().unwrap();
    aes256_cbc_encrypt_into(&key, &mut iv, &mut block);
    assert_eq!(
        &block[..],
        &hex("f3eed1bdb5d2a03c064b5a7e3db181f8")[..],
        "FIPS-197 C.3 AES-256 block vector"
    );
    // Decrypt back.
    let mut iv2 = [0u8; 16];
    aes256_cbc_decrypt_into(&key, &mut iv2, &mut block);
    assert_eq!(&block[..], &hex("6bc1bee22e409f96e93d7e117393172a")[..]);

    // NIST SP 800-38A F.2.5 (CBC-AES256, four blocks).
    let mut iv: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
    let mut data = hex(concat!(
        "6bc1bee22e409f96e93d7e117393172a",
        "ae2d8a571e03ac9c9eb76fac45af8e51",
        "30c81c46a35ce411e5fbc1191a0a52ef",
        "f69f2445df4f9b17ad2b417be66c3710"
    ));
    let expected = hex(concat!(
        "f58c4c04d6e5f1ba779eabfb5f7bfbd6",
        "9cfc4e967edb808d679f777bc6702c7d",
        "39f23369a9d9bacfa530e26304231461",
        "b2eb05e2c39be9fcda6c19078c6a9d1b"
    ));
    aes256_cbc_encrypt_into(&key, &mut iv, &mut data);
    assert_eq!(&data[..], &expected[..], "SP 800-38A F.2.5 CBC-AES256");
    let mut iv: [u8; 16] = hex("000102030405060708090a0b0c0d0e0f").try_into().unwrap();
    aes256_cbc_decrypt_into(&key, &mut iv, &mut data);
    assert_eq!(
        &data[..],
        &hex(concat!(
            "6bc1bee22e409f96e93d7e117393172a",
            "ae2d8a571e03ac9c9eb76fac45af8e51",
            "30c81c46a35ce411e5fbc1191a0a52ef",
            "f69f2445df4f9b17ad2b417be66c3710"
        ))[..]
    );
}

#[test]
fn sha1_sha256_sha512_and_hmac_match_rfc_vectors() {
    // SHA-1 (RFC 3174).
    assert_eq!(
        hmac(HashAlg::Sha1, b"", &[b""]).len(),
        20,
        "SHA-1 output size"
    );
    // Direct SHA-1 check via HMAC with empty key is not SHA-1; use pbkdf2
    // RFC 6070 vectors (they exercise SHA-1 end to end):
    // PBKDF2-HMAC-SHA1(P="password", S="salt", c=1, dkLen=20)
    assert_eq!(
        pbkdf2_hmac(HashAlg::Sha1, b"password", b"salt", 1, 20),
        hex("0c60c80f961f0e71f3a9b524af6012062fe037a6")
    );
    // c=2
    assert_eq!(
        pbkdf2_hmac(HashAlg::Sha1, b"password", b"salt", 2, 20),
        hex("ea6c014dc72d6f8ccd1ed92ace1d41f0d8de8957")
    );
    // c=4096, dkLen=25 (RFC 6070 last SHA-1 vector)
    assert_eq!(
        pbkdf2_hmac(
            HashAlg::Sha1,
            b"passwordPASSWORDpassword",
            b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
            4096,
            25
        ),
        hex("3d2eec4fe41c849b80c8d83662c0e44a8b291a964cf2f07038")
    );
    // HMAC-SHA256 RFC 4231 test case 1.
    assert_eq!(
        hmac(HashAlg::Sha256, &[0x0bu8; 20], &[b"Hi There"]),
        hex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7")
    );
    // HMAC-SHA512 RFC 4231 test case 1.
    assert_eq!(
        hmac(HashAlg::Sha512, &[0x0bu8; 20], &[b"Hi There"]),
        hex(concat!(
            "87aa7cdea5ef619d4ff0b4241a1d6cb0",
            "2379f4e2ce4ec2787ad0b30545e17cde",
            "daa833b7d6b8a702038b274eaea3f4e4",
            "be9d914eeb61f1702e696c203a126854"
        ))
    );
    // PBKDF2-HMAC-SHA512 (well-known vector: P="password", S="salt", c=1, 64).
    assert_eq!(
        pbkdf2_hmac(HashAlg::Sha512, b"password", b"salt", 1, 64),
        hex(concat!(
            "867f70cf1ade02cff3752599a3a53dc4",
            "af34c7a669815ae5d513554e1c8cf252",
            "c02d470a285a0501bad999bfe943c08f",
            "050235d7d68b1da55e63f73b60a57fce"
        ))
    );
    // PBKDF2-HMAC-SHA256 (P="password", S="salt", c=1, dkLen=32).
    assert_eq!(
        pbkdf2_hmac(HashAlg::Sha256, b"password", b"salt", 1, 32),
        hex("120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b")
    );
}

#[test]
fn random_bytes_fills_from_urandom() {
    let mut buf = [0u8; 64];
    assert!(random_bytes(&mut buf));
    assert!(
        buf.iter().any(|b| *b != 0),
        "CSPRNG output must not be all zero"
    );
}

// ---------------------------------------------------------------------------
// FFI: full round trip through the extern "C" bridge
// ---------------------------------------------------------------------------

#[test]
fn ffi_full_round_trip_through_extern_c_bridge() {
    let t = TempDir::new("roundtrip");
    let db = t.db();
    let body = "Confidential plan mentions needle-br-77 and ref BR-7741.\n";
    let raw = mail("br1", "Bridge round trip", body);

    unsafe {
        assert_eq!(vestrum_store_abi_version(), 1);
        let (handle, env) = open_store(&db, &KEY_A);
        assert_eq!(env["data"]["schema_version"], "2");

        // Ingest unreviewed: hidden from search.
        let out = op(handle, ingest_op("personal", "br1", &raw, false));
        let occ = out["occurrence_id"].as_str().unwrap().to_string();
        assert_eq!(out["indexed"], false);
        let hits = op(
            handle,
            json!({"op":"search_passages","account_id":"personal","query":"needle-br-77","limit":8}),
        );
        assert_eq!(
            hits.as_array().unwrap().len(),
            0,
            "unreviewed must be hidden"
        );

        // Review it: now searchable.
        let r = op(
            handle,
            json!({"op":"set_reviewed","occurrence_id":occ,"reviewed":true}),
        );
        assert_eq!(r["updated"], true);
        let hits = op(
            handle,
            json!({"op":"search_passages","account_id":"personal","query":"needle-br-77","limit":8}),
        );
        assert_eq!(hits.as_array().unwrap().len(), 1);
        let hit = &hits[0];
        assert_eq!(hit["occurrence_id"], occ);
        let locator = hit["passage"]["locator"].clone();

        // Resolve the locator through the bridge.
        let resolved = op(
            handle,
            json!({"op":"resolve_locator","occurrence_id":occ,"locator":locator}),
        );
        assert!(resolved["body"].as_str().unwrap().contains("needle-br-77"));
        assert!(resolved["eml"].as_str().unwrap().len() > 10);

        // Embedding job queue + put_embedding + hybrid search.
        let enq = op(
            handle,
            json!({"op":"enqueue_embedding_job","occurrence_id":occ,"encoder_id":"enc-8"}),
        );
        assert_eq!(enq["enqueued"], true);
        let pending = op(
            handle,
            json!({"op":"pending_embedding_jobs","encoder_id":"enc-8","limit":10}),
        );
        assert_eq!(pending.as_array().unwrap().len(), 1);
        let vec8 = vec![0.5f32, 0.5, 0.5, 0.5, 0.0, 0.0, 0.0, 0.0];
        let put = op(
            handle,
            json!({
                "op":"put_embedding","occurrence_id":occ,"chunk_index":0,"encoder_id":"enc-8",
                "span_start":0,"span_end":body.len(),"vector":vec8,
            }),
        );
        assert_eq!(put["stored"], true);
        let pending = op(
            handle,
            json!({"op":"pending_embedding_jobs","encoder_id":"enc-8","limit":10}),
        );
        assert_eq!(
            pending.as_array().unwrap().len(),
            0,
            "job marked done by put_embedding"
        );
        let hybrid = op(
            handle,
            json!({
                "op":"search_hybrid","account_id":"personal","query":"needle-br-77",
                "encoder_id":"enc-8","query_vec":vec8,"limit":8,
            }),
        );
        let arr = hybrid.as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["occurrence_id"], occ);
        assert!(
            arr[0]["vector_rank"].is_u64(),
            "dual-channel hit: {:?}",
            arr[0]
        );
        assert!(arr[0]["lexical_rank"].is_u64());

        // Corrections.
        let c = op(
            handle,
            json!({"op":"add_correction","occurrence_id":occ,"field":"Amount","corrected_value":"EUR 51.00","note":"user fix"}),
        );
        assert_eq!(c["field"], "Amount");
        assert_eq!(c["orphaned"], false);
        let cs = op(handle, json!({"op":"corrections_for","occurrence_id":occ}));
        assert_eq!(cs.as_array().unwrap().len(), 1);

        // Counts + rebuild.
        let counts = op(handle, json!({"op":"counts"}));
        assert_eq!(counts["blobs"], 1);
        assert_eq!(counts["occurrences"], 1);
        assert_eq!(counts["fts_rows"], 1);
        assert_eq!(counts["embeddings"], 1);
        assert_eq!(counts["corrections"], 1);
        let stats = op(handle, json!({"op":"rebuild_derived"}));
        assert_eq!(stats["corrections_preserved"], 1);
        assert_eq!(stats["fts_rows_rebuilt"], 1);

        // list_occurrences.
        let list = op(
            handle,
            json!({"op":"list_occurrences","account_id":"personal"}),
        );
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["occurrence_id"], occ);
        assert_eq!(list[0]["reviewed"], true);

        // Delete: FTS + embeddings removed, correction orphaned, blob purged.
        let del = op(
            handle,
            json!({"op":"delete_occurrence","occurrence_id":occ}),
        );
        assert_eq!(del["existed"], true);
        assert_eq!(del["blob_removed"], true);
        assert_eq!(del["fts_rows_removed"], 1);
        assert_eq!(del["embeddings_removed"], 1);
        assert_eq!(del["corrections_orphaned"], 1);
        let counts = op(handle, json!({"op":"counts"}));
        assert_eq!(counts["blobs"], 0);
        assert_eq!(counts["fts_rows"], 0);
        assert_eq!(counts["embeddings"], 0);
        assert_eq!(counts["corrections"], 1, "correction survives as orphaned");
        assert_eq!(counts["orphaned_corrections"], 1);
        let hits = op(
            handle,
            json!({"op":"search_passages","account_id":"personal","query":"needle-br-77","limit":8}),
        );
        assert_eq!(hits.as_array().unwrap().len(), 0);
        let err = op_err(
            handle,
            json!({"op":"resolve_locator","occurrence_id":occ,"locator":locator}),
        );
        assert!(
            ["invalid_input", "parse"].contains(&err["kind"].as_str().unwrap()),
            "deleted occurrence must fail closed: {err}"
        );

        // Close, reopen with the same key: durable.
        let env = ffi_close(handle);
        assert_eq!(env["ok"], true);
        assert_eq!(env["data"]["closed"], true);
        let (handle2, _) = open_store(&db, &KEY_A);
        let counts = op(handle2, json!({"op":"counts"}));
        assert_eq!(counts["corrections"], 1);
        assert_eq!(counts["orphaned_corrections"], 1);
        let env = ffi_close(handle2);
        assert_eq!(env["ok"], true);

        // Wrong 32-byte key fails closed with kind "auth".
        let env = ffi_open(&db, &KEY_B);
        assert_eq!(env["ok"], false, "wrong key must fail closed: {env}");
        assert_eq!(env["error"]["kind"], "auth");
        assert!(
            !env["error"]["message"].as_str().unwrap().contains("needle"),
            "error must not leak plaintext"
        );
    }
}

// ---------------------------------------------------------------------------
// FFI: fail-closed inputs (zero panics across the boundary)
// ---------------------------------------------------------------------------

#[test]
fn ffi_fail_closed_on_invalid_handles_keys_and_ops() {
    let t = TempDir::new("fail-closed");
    let db = t.db();
    unsafe {
        // Wrong key length (must be exactly 32).
        let key31 = [1u8; 31];
        let env = ffi_open_len(&db, key31.as_ptr(), 31);
        assert_eq!(env["ok"], false);
        assert_eq!(env["error"]["kind"], "invalid_input");
        let key33 = [1u8; 33];
        let env = ffi_open_len(&db, key33.as_ptr(), 33);
        assert_eq!(env["ok"], false);
        assert_eq!(env["error"]["kind"], "invalid_input");
        // Null key pointer.
        let env = ffi_open_len(&db, std::ptr::null(), 32);
        assert_eq!(env["ok"], false);
        assert_eq!(env["error"]["kind"], "invalid_input");
        let ptr = vestrum_store_open_raw_key(std::ptr::null(), KEY_A.as_ptr(), 32);
        let s = CStr::from_ptr(ptr).to_str().unwrap().to_string();
        vestrum_store_free_string(ptr);
        let env: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(env["ok"], false);
        assert_eq!(env["error"]["kind"], "invalid_input");
        // Empty path.
        let empty = CString::new("").unwrap();
        let ptr = vestrum_store_open_raw_key(empty.as_ptr(), KEY_A.as_ptr(), 32);
        let s = CStr::from_ptr(ptr).to_str().unwrap().to_string();
        vestrum_store_free_string(ptr);
        let env: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(env["error"]["kind"], "invalid_input");

        // Open a real store for the call-level cases.
        let (handle, _) = open_store(&db, &KEY_A);

        // Invalid handle.
        let env = ffi_call(999_999, &json!({"op":"counts"}).to_string());
        assert_eq!(env["ok"], false);
        assert_eq!(env["error"]["kind"], "invalid_input");

        // Null op_json.
        let env = ffi_call_raw(handle, std::ptr::null());
        assert_eq!(env["ok"], false);
        assert_eq!(env["error"]["kind"], "invalid_input");

        // Malformed JSON -> parse.
        let env = ffi_call(handle, "{not json");
        assert_eq!(env["ok"], false);
        assert_eq!(env["error"]["kind"], "parse");
        // Non-object document.
        let env = ffi_call(handle, "[1,2,3]");
        assert_eq!(env["error"]["kind"], "invalid_input");
        // Missing op / non-string op.
        let env = ffi_call(handle, "{}");
        assert_eq!(env["error"]["kind"], "invalid_input");
        let env = ffi_call(handle, r#"{"op": 42}"#);
        assert_eq!(env["error"]["kind"], "invalid_input");
        // Unknown op.
        let env = ffi_call(handle, r#"{"op":"drop_everything"}"#);
        assert_eq!(env["error"]["kind"], "invalid_input");
        assert!(
            env["error"]["message"]
                .as_str()
                .unwrap()
                .contains("unknown op")
        );
        // Unknown extra field (deny_unknown_fields).
        let env = ffi_call(handle, r#"{"op":"counts","surprise":1}"#);
        assert_eq!(env["error"]["kind"], "invalid_input");
        // Missing required field.
        let env = ffi_call(handle, r#"{"op":"set_reviewed","occurrence_id":"occ:x"}"#);
        assert_eq!(env["error"]["kind"], "invalid_input");
        // Wrong type.
        let env = ffi_call(
            handle,
            r#"{"op":"set_reviewed","occurrence_id":"occ:x","reviewed":"yes"}"#,
        );
        assert_eq!(env["error"]["kind"], "invalid_input");
        // Invalid base64.
        let env = ffi_call(
            handle,
            r#"{"op":"ingest_eml","account_id":"a","external_id":"b","raw_eml_base64":"!!!not-base64!!!","reviewed":true}"#,
        );
        assert_eq!(env["error"]["kind"], "invalid_input");
        // Valid base64 but not an email -> parse kind, and the error must not
        // echo the (synthetic) secret body content.
        let env = ffi_call(
            handle,
            &json!({
                "op":"ingest_eml","account_id":"a","external_id":"b",
                "raw_eml_base64": STANDARD.encode(b"not an email needle-secret-99"),
                "reviewed": true,
            })
            .to_string(),
        );
        assert_eq!(env["ok"], false);
        assert_eq!(env["error"]["kind"], "parse");
        assert!(
            !env["error"]["message"]
                .as_str()
                .unwrap()
                .contains("needle-secret-99"),
            "error must not leak message content: {}",
            env["error"]["message"]
        );

        // Double close + use-after-close.
        let env = ffi_close(handle);
        assert_eq!(env["ok"], true);
        let env = ffi_close(handle);
        assert_eq!(env["ok"], false, "double close must fail closed");
        assert_eq!(env["error"]["kind"], "invalid_input");
        let env = ffi_call(handle, &json!({"op":"counts"}).to_string());
        assert_eq!(env["ok"], false, "use-after-close must fail closed");
        assert_eq!(env["error"]["kind"], "invalid_input");

        // free_string(NULL) is a no-op (must not crash).
        vestrum_store_free_string(std::ptr::null_mut());
    }
}

// ---------------------------------------------------------------------------
// FFI: two-account shared-blob isolation through the bridge
// ---------------------------------------------------------------------------

#[test]
fn ffi_two_account_shared_blob_isolation() {
    let t = TempDir::new("two-accounts");
    let db = t.db();
    let raw = mail(
        "shared-br",
        "Shared booking",
        "Reference SH-4242, tracking needle-shared-br-99.\n",
    );
    unsafe {
        let (handle, _) = open_store(&db, &KEY_A);
        let p = op(handle, ingest_op("personal", "msg-1", &raw, true));
        let w = op(handle, ingest_op("work", "msg-1", &raw, true));
        assert_eq!(
            p["blob_hash"], w["blob_hash"],
            "identical bytes share one blob"
        );
        assert_ne!(p["occurrence_id"], w["occurrence_id"]);
        let p_occ = p["occurrence_id"].as_str().unwrap().to_string();
        let w_occ = w["occurrence_id"].as_str().unwrap().to_string();
        let counts = op(handle, json!({"op":"counts"}));
        assert_eq!(counts["blobs"], 1);
        assert_eq!(counts["occurrences"], 2);
        assert_eq!(counts["fts_rows"], 2);

        // Unreview work: hidden from work search only.
        op(
            handle,
            json!({"op":"set_reviewed","occurrence_id":w_occ,"reviewed":false}),
        );
        let hw = op(
            handle,
            json!({"op":"search_passages","account_id":"work","query":"needle-shared-br-99","limit":8}),
        );
        assert_eq!(hw.as_array().unwrap().len(), 0);
        let hp = op(
            handle,
            json!({"op":"search_passages","account_id":"personal","query":"needle-shared-br-99","limit":8}),
        );
        assert_eq!(hp.as_array().unwrap().len(), 1);
        assert_eq!(hp[0]["occurrence_id"], p_occ);

        // Delete the work occurrence: the shared blob survives for personal.
        let del = op(
            handle,
            json!({"op":"delete_occurrence","occurrence_id":w_occ}),
        );
        assert_eq!(del["existed"], true);
        assert_eq!(del["blob_removed"], false);
        let counts = op(handle, json!({"op":"counts"}));
        assert_eq!(counts["blobs"], 1);
        let hp = op(
            handle,
            json!({"op":"search_passages","account_id":"personal","query":"needle-shared-br-99","limit":8}),
        );
        assert_eq!(hp.as_array().unwrap().len(), 1);
        // list_occurrences is account-scoped.
        let lw = op(handle, json!({"op":"list_occurrences","account_id":"work"}));
        assert_eq!(lw.as_array().unwrap().len(), 1);
        assert_eq!(
            lw[0]["deleted"], true,
            "tombstone kept while personal is live"
        );
        let lp = op(
            handle,
            json!({"op":"list_occurrences","account_id":"personal"}),
        );
        assert_eq!(lp.as_array().unwrap().len(), 1);
        assert_eq!(lp[0]["deleted"], false);

        // Delete personal too: orphaned blob purged.
        let del = op(
            handle,
            json!({"op":"delete_occurrence","occurrence_id":p_occ}),
        );
        assert_eq!(del["blob_removed"], true);
        let counts = op(handle, json!({"op":"counts"}));
        assert_eq!(counts["blobs"], 0);
        assert_eq!(counts["occurrences"], 0);
        assert_eq!(counts["fts_rows"], 0);

        let env = ffi_close(handle);
        assert_eq!(env["ok"], true);
    }
}

/// FFI envelopes are pure ASCII (safe for JNI NewStringUTF / modified UTF-8)
/// even when the payload contains non-ASCII text.
#[test]
fn ffi_envelopes_are_ascii_safe_with_unicode_payloads() {
    let t = TempDir::new("ascii");
    let db = t.db();
    let raw = mail(
        "uni1",
        "Unicode café ☕",
        "Body with unicode needle-ünï-5 and emoji 🚀 inside.\n",
    );
    unsafe {
        let (handle, _) = open_store(&db, &KEY_A);
        let c_op = CString::new(ingest_op("personal", "uni1", &raw, true).to_string()).unwrap();
        let ptr = vestrum_store_call(handle, c_op.as_ptr());
        let bytes = CStr::from_ptr(ptr).to_bytes();
        assert!(
            bytes.iter().all(|b| b.is_ascii()),
            "envelope must be pure ASCII"
        );
        let s = std::str::from_utf8(bytes).unwrap().to_string();
        vestrum_store_free_string(ptr);
        let env: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(env["ok"], true, "{env}");
        // The escaped \uXXXX sequences decode back to the real characters.
        let hits = op(
            handle,
            json!({"op":"search_passages","account_id":"personal","query":"needle-ünï-5","limit":4}),
        );
        assert_eq!(hits.as_array().unwrap().len(), 1);
        assert!(
            hits[0]["passage"]["text"]
                .as_str()
                .unwrap()
                .contains("needle-ünï-5")
        );
        let env = ffi_close(handle);
        assert_eq!(env["ok"], true);
    }
}

// ---------------------------------------------------------------------------
// Typed Rust API of the bridge (same code path the extern fns wrap)
// ---------------------------------------------------------------------------

#[test]
fn typed_bridge_api_round_trip() {
    let t = TempDir::new("typed");
    let db = t.db();
    let handle = bridge::open_raw_key(&db, &KEY_A).unwrap();
    let data = bridge::call_json(
        handle,
        &json!({"op":"ingest_eml","account_id":"personal","external_id":"t1",
                "raw_eml_base64": STANDARD.encode(mail("t1","T","needle-typed-5\n")),
                "reviewed":true})
        .to_string(),
    )
    .unwrap();
    let occ = data["occurrence_id"].as_str().unwrap().to_string();
    let hits = bridge::call_json(
        handle,
        &json!({"op":"search_passages","account_id":"personal","query":"needle-typed-5","limit":4})
            .to_string(),
    )
    .unwrap();
    assert_eq!(hits.as_array().unwrap().len(), 1);
    // Invalid handle through the typed API.
    assert!(bridge::call_json(424_242, r#"{"op":"counts"}"#).is_err());
    bridge::close_handle(handle).unwrap();
    // Double close is an error, not a panic.
    let err = bridge::close_handle(handle).unwrap_err();
    assert_eq!(err.kind, bridge::BridgeErrorKind::InvalidInput);
    // Wrong key through the typed API.
    let err = bridge::open_raw_key(&db, &KEY_B).unwrap_err();
    assert_eq!(err.kind, bridge::BridgeErrorKind::Auth);
    let _ = occ;
}
