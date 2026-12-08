//! C-ABI / JSON-RPC dispatch bridge over [`NativeStore`] (VADR-002 / VADR-005 /
//! VADR-013) — the permanent Android integration surface.
//!
//! The Android host (Kotlin `VaultStore` via a thin JNI shim, see
//! `core/include/vestrum_store.h` and `android/app/src/main/cpp/vestrum_store_jni.cpp`)
//! never touches a raw `NativeStore` pointer: it opens the store with a
//! hardware-wrapped 32-byte DEK through [`vestrum_store_open_raw_key`] and then
//! talks to an opaque `u64` handle through [`vestrum_store_call`] /
//! [`vestrum_store_close`]. Every call crosses the FFI as one JSON envelope:
//!
//! ```json
//! {"ok": true, "data": ...}
//! {"ok": false, "error": {"kind": "auth|invalid_input|parse|sql|io", "message": "..."}}
//! ```
//!
//! Invariants:
//! - **No raw pointers leave Rust.** Handles live in a process-global
//!   `Mutex<BTreeMap<u64, Arc<Mutex<NativeStore>>>>`; an unknown, closed or
//!   double-closed handle is a structured `invalid_input` error, never a
//!   use-after-free.
//! - **No panics cross the FFI.** Every `extern "C"` entry point runs inside
//!   `catch_unwind`; a panic becomes a generic `io` error envelope and can
//!   never unwind into C.
//! - **No key or plaintext leaks.** Returned strings are heap-allocated
//!   `CString`s owned by the caller and released with
//!   [`vestrum_store_free_string`]; the temporary 32-byte key copy is
//!   volatile-zeroed before `open_raw_key` returns, and error messages never
//!   contain message content or key material.
//! - **Strict ops.** Each op is validated with `#[serde(deny_unknown_fields)]`;
//!   unknown ops, unknown fields, wrong types, malformed JSON and invalid
//!   base64 all fail closed with a structured error.
//!
//! This module compiles only off-wasm (the WASM host has no disk); the
//! `wasm32-unknown-unknown` bundle contains none of it.
use super::ltc::zeroize_bytes;
use super::{NativeStore, SCHEMA_VERSION, StoreError};
use crate::Locator;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::ffi::{CStr, CString, c_char};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

/// Opaque store handle handed to the FFI caller. `0` is never a valid handle.
pub type NativeStoreHandle = u64;

/// Hard cap on one op JSON document (same order as the desk's import cap).
const MAX_OP_JSON_BYTES: usize = 8 * 1024 * 1024;

/// Structured bridge error; serializes as `{"kind": ..., "message": ...}`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BridgeError {
    pub kind: BridgeErrorKind,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeErrorKind {
    Auth,
    InvalidInput,
    Parse,
    Sql,
    Io,
}

impl BridgeErrorKind {
    fn as_str(self) -> &'static str {
        match self {
            BridgeErrorKind::Auth => "auth",
            BridgeErrorKind::InvalidInput => "invalid_input",
            BridgeErrorKind::Parse => "parse",
            BridgeErrorKind::Sql => "sql",
            BridgeErrorKind::Io => "io",
        }
    }
}

impl BridgeError {
    fn new(kind: BridgeErrorKind, message: impl Into<String>) -> Self {
        BridgeError {
            kind,
            message: message.into(),
        }
    }
    fn auth(m: impl Into<String>) -> Self {
        Self::new(BridgeErrorKind::Auth, m)
    }
    fn invalid_input(m: impl Into<String>) -> Self {
        Self::new(BridgeErrorKind::InvalidInput, m)
    }
    fn parse(m: impl Into<String>) -> Self {
        Self::new(BridgeErrorKind::Parse, m)
    }
    fn sql(m: impl Into<String>) -> Self {
        Self::new(BridgeErrorKind::Sql, m)
    }
    fn io(m: impl Into<String>) -> Self {
        Self::new(BridgeErrorKind::Io, m)
    }
}

impl From<StoreError> for BridgeError {
    fn from(e: StoreError) -> Self {
        // Error strings never carry message content or key material: the
        // store's own messages are static strings, and rusqlite errors quote
        // only our static SQL (all user data is bound parameters).
        match e {
            StoreError::Auth(m) => BridgeError::auth(m),
            StoreError::InvalidInput(m) => BridgeError::invalid_input(m),
            StoreError::Parse(m) => BridgeError::parse(m),
            StoreError::Sql(e) => BridgeError::sql(e.to_string()),
            StoreError::Io(e) => BridgeError::io(e.to_string()),
        }
    }
}

impl Serialize for BridgeError {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        json!({"kind": self.kind.as_str(), "message": self.message}).serialize(s)
    }
}

type BridgeResult<T> = Result<T, BridgeError>;

// ---------------------------------------------------------------------------
// Handle table
// ---------------------------------------------------------------------------

fn handles() -> &'static Mutex<BTreeMap<NativeStoreHandle, Arc<Mutex<NativeStore>>>> {
    static HANDLES: OnceLock<Mutex<BTreeMap<NativeStoreHandle, Arc<Mutex<NativeStore>>>>> =
        OnceLock::new();
    HANDLES.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn next_handle() -> NativeStoreHandle {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Typed Rust API: open (creating if necessary) the encrypted store at `path`
/// with a high-entropy 32-byte raw key (e.g. unwrapped from the Android
/// Keystore). The key copy is volatile-zeroed before returning. Returns the
/// opaque handle for [`call_json`] / [`close_handle`].
pub fn open_raw_key(path: &str, key: &[u8; 32]) -> BridgeResult<NativeStoreHandle> {
    if path.is_empty() {
        return Err(BridgeError::invalid_input("path must not be empty"));
    }
    if path.contains('\0') {
        return Err(BridgeError::invalid_input(
            "path must not contain NUL bytes",
        ));
    }
    let mut key_copy = *key;
    let result = NativeStore::open_raw_key(std::path::Path::new(path), &key_copy);
    zeroize_bytes(&mut key_copy);
    let store = result.map_err(BridgeError::from)?;
    let handle = next_handle();
    handles()
        .lock()
        .expect("handle table poisoned")
        .insert(handle, Arc::new(Mutex::new(store)));
    Ok(handle)
}

fn with_store<T>(
    handle: NativeStoreHandle,
    f: impl FnOnce(&mut NativeStore) -> BridgeResult<T>,
) -> BridgeResult<T> {
    let store = {
        let table = handles().lock().expect("handle table poisoned");
        table
            .get(&handle)
            .cloned()
            .ok_or_else(|| BridgeError::invalid_input(format!("invalid handle {handle}")))?
    };
    let mut guard = store.lock().expect("store mutex poisoned");
    f(&mut guard)
}

/// Typed Rust API: close and drop a handle. Closing an unknown or already
/// closed handle is an `invalid_input` error (double-close safe).
pub fn close_handle(handle: NativeStoreHandle) -> BridgeResult<()> {
    let removed = handles()
        .lock()
        .expect("handle table poisoned")
        .remove(&handle);
    match removed {
        Some(_) => Ok(()),
        None => Err(BridgeError::invalid_input(format!(
            "invalid handle {handle}"
        ))),
    }
}

/// How many stores are currently open through the bridge (verification helper).
pub fn open_handle_count() -> usize {
    handles().lock().expect("handle table poisoned").len()
}

// ---------------------------------------------------------------------------
// Op definitions (strict: deny_unknown_fields on every params struct)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct IngestEmlParams {
    account_id: String,
    external_id: String,
    raw_eml_base64: String,
    reviewed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetReviewedParams {
    occurrence_id: String,
    reviewed: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OccurrenceIdParams {
    occurrence_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListOccurrencesParams {
    account_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountIdParams {
    account_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchPassagesParams {
    account_id: String,
    query: String,
    #[serde(default)]
    limit: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PutEmbeddingParams {
    occurrence_id: String,
    chunk_index: u32,
    encoder_id: String,
    span_start: usize,
    span_end: usize,
    vector: Vec<f32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PendingJobsParams {
    encoder_id: String,
    #[serde(default)]
    limit: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchHybridParams {
    account_id: String,
    query: String,
    encoder_id: String,
    #[serde(default)]
    query_vec: Option<Vec<f32>>,
    #[serde(default)]
    limit: usize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ResolveLocatorParams {
    occurrence_id: String,
    locator: Locator,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AddCorrectionParams {
    occurrence_id: String,
    field: String,
    corrected_value: String,
    note: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnqueueJobParams {
    occurrence_id: String,
    encoder_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ChunkOccurrenceParams {
    occurrence_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EnqueueMissingParams {
    account_id: String,
    encoder_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyParams {}

/// Decode one op document and run it against the store. Returns the `data`
/// payload of the success envelope.
pub fn dispatch(store: &mut NativeStore, op_json: &str) -> BridgeResult<Value> {
    let mut value: Value = serde_json::from_str(op_json)
        .map_err(|e| BridgeError::parse(format!("malformed op JSON: {e}")))?;
    let obj = value
        .as_object_mut()
        .ok_or_else(|| BridgeError::invalid_input("op document must be a JSON object"))?;
    let op = obj
        .remove("op")
        .ok_or_else(|| BridgeError::invalid_input("missing \"op\" field"))?;
    let op = op
        .as_str()
        .ok_or_else(|| BridgeError::invalid_input("\"op\" must be a string"))?
        .to_string();
    // Any serde shape error (missing/unknown field, wrong type) is an
    // input-validation failure and fails closed.
    fn params<T: serde::de::DeserializeOwned>(op: &str, value: Value) -> BridgeResult<T> {
        serde_json::from_value(value)
            .map_err(|e| BridgeError::invalid_input(format!("invalid params for op {op:?}: {e}")))
    }
    let out: Value = match op.as_str() {
        "ingest_eml" => {
            let p: IngestEmlParams = params(&op, value)?;
            let raw = STANDARD
                .decode(p.raw_eml_base64.as_bytes())
                .map_err(|_| BridgeError::invalid_input("raw_eml_base64 is not valid base64"))?;
            if raw.len() > 2 * 1024 * 1024 {
                return Err(BridgeError::invalid_input(
                    "raw EML exceeds the 2 MiB parse cap",
                ));
            }
            let outcome = store.ingest_eml(&p.account_id, &p.external_id, &raw, p.reviewed)?;
            json!(outcome)
        }
        "set_reviewed" => {
            let p: SetReviewedParams = params(&op, value)?;
            let updated = store.set_reviewed(&p.occurrence_id, p.reviewed)?;
            json!({ "updated": updated })
        }
        "delete_occurrence" => {
            let p: OccurrenceIdParams = params(&op, value)?;
            let outcome = store.delete_occurrence(&p.occurrence_id)?;
            json!(outcome)
        }
        "list_occurrences" => {
            let p: ListOccurrencesParams = params(&op, value)?;
            json!(store.list_occurrences(&p.account_id)?)
        }
        "search_passages" => {
            let p: SearchPassagesParams = params(&op, value)?;
            json!(store.search_passages(&p.account_id, &p.query, p.limit)?)
        }
        "put_embedding" => {
            let p: PutEmbeddingParams = params(&op, value)?;
            store.put_embedding(
                &p.occurrence_id,
                p.chunk_index,
                &p.encoder_id,
                p.span_start,
                p.span_end,
                &p.vector,
            )?;
            json!({ "stored": true })
        }
        "enqueue_embedding_job" => {
            let p: EnqueueJobParams = params(&op, value)?;
            let enqueued = store.enqueue_embedding_job(&p.occurrence_id, &p.encoder_id)?;
            json!({ "enqueued": enqueued })
        }
        "pending_embedding_jobs" => {
            let p: PendingJobsParams = params(&op, value)?;
            json!(store.pending_embedding_jobs(&p.encoder_id, p.limit)?)
        }
        "chunk_occurrence_text" => {
            let p: ChunkOccurrenceParams = params(&op, value)?;
            json!(store.chunk_occurrence_text(&p.occurrence_id)?)
        }
        "enqueue_missing_embeddings" => {
            let p: EnqueueMissingParams = params(&op, value)?;
            let enqueued = store.enqueue_missing_embeddings(&p.account_id, &p.encoder_id)?;
            json!({ "enqueued": enqueued })
        }
        "search_hybrid" => {
            let p: SearchHybridParams = params(&op, value)?;
            json!(store.search_hybrid(
                &p.account_id,
                &p.query,
                &p.encoder_id,
                p.query_vec.as_deref(),
                p.limit,
            )?)
        }
        "resolve_locator" => {
            let p: ResolveLocatorParams = params(&op, value)?;
            json!(store.resolve_locator(&p.occurrence_id, &p.locator)?)
        }
        "add_correction" => {
            let p: AddCorrectionParams = params(&op, value)?;
            let correction = store.add_correction(
                &p.occurrence_id,
                &p.field,
                &p.corrected_value,
                p.note.as_deref(),
            )?;
            json!(correction)
        }
        "corrections_for" => {
            let p: OccurrenceIdParams = params(&op, value)?;
            json!(store.corrections_for(&p.occurrence_id)?)
        }
        "rebuild_derived" => {
            let _: EmptyParams = params(&op, value)?;
            json!(store.rebuild_derived()?)
        }
        "counts" => {
            let _: EmptyParams = params(&op, value)?;
            json!(store.counts()?)
        }
        // VADR-002 / VADR-005 / VADR-013: user-imported mail persistence for
        // the Android desk. Both ops are strict (`deny_unknown_fields`) and
        // added at the END of dispatch() so merging with sibling branches is
        // trivial.
        "export_account_raw_emls" => {
            let p: AccountIdParams = params(&op, value)?;
            json!(store.export_account_raw_emls(&p.account_id)?)
        }
        "clear_account" => {
            let p: AccountIdParams = params(&op, value)?;
            json!({ "removed": store.clear_account(&p.account_id)? })
        }
        other => {
            return Err(BridgeError::invalid_input(format!("unknown op {other:?}")));
        }
    };
    Ok(out)
}

/// Typed Rust API: run one op JSON document against an open handle and return
/// the `data` payload (the caller wraps it in the envelope if it wants one).
pub fn call_json(handle: NativeStoreHandle, op_json: &str) -> BridgeResult<Value> {
    with_store(handle, |store| dispatch(store, op_json))
}

// ---------------------------------------------------------------------------
// Envelope helpers + extern "C" entry points
// ---------------------------------------------------------------------------

fn ok_envelope(data: Value) -> String {
    json!({ "ok": true, "data": data }).to_string()
}

fn err_envelope(e: &BridgeError) -> String {
    json!({ "ok": false, "error": e }).to_string()
}

/// Serialize a result into a heap `CString` and hand ownership to the caller
/// (release with `vestrum_store_free_string`). Never returns null.
///
/// The JSON is first escaped to pure ASCII (`\uXXXX`, with surrogate pairs for
/// astral chars) so the C string is safe for JNI `NewStringUTF` (modified
/// UTF-8) on the Android side as well as plain C consumers.
fn into_c_string(s: String) -> *mut c_char {
    let ascii = ascii_escape_json(&s);
    match CString::new(ascii) {
        Ok(c) => c.into_raw(),
        // The escaped envelope can never contain NUL, but fail closed anyway.
        Err(_) => CString::new(err_envelope(&BridgeError::io("envelope encoding failed")))
            .expect("static envelope has no NUL")
            .into_raw(),
    }
}

/// Escape every non-ASCII char of a JSON document as a `\uXXXX` sequence
/// (surrogate pair above the BMP). Valid JSON string escaping; keeps the
/// envelope pure ASCII for safe C/JNI handling.
fn ascii_escape_json(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if c.is_ascii() {
            out.push(c);
        } else {
            let v = c as u32;
            if v <= 0xFFFF {
                out.push_str(&format!("\\u{v:04x}"));
            } else {
                let x = v - 0x1_0000;
                out.push_str(&format!(
                    "\\u{:04x}\\u{:04x}",
                    0xD800 + (x >> 10),
                    0xDC00 + (x & 0x3FF)
                ));
            }
        }
    }
    out
}

fn envelope<T>(result: BridgeResult<T>, wrap: impl FnOnce(T) -> Value) -> *mut c_char {
    match result {
        Ok(v) => into_c_string(ok_envelope(wrap(v))),
        Err(e) => into_c_string(err_envelope(&e)),
    }
}

/// Run `f`, converting a panic at the FFI boundary into a generic error
/// envelope (no panic ever unwinds into C).
fn ffi_guard<T>(f: impl FnOnce() -> BridgeResult<T>, wrap: impl FnOnce(T) -> Value) -> *mut c_char {
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(result) => envelope(result, wrap),
        Err(_) => into_c_string(err_envelope(&BridgeError::io(
            "internal error (panic caught at the FFI boundary)",
        ))),
    }
}

/// Open (creating if necessary) the encrypted store at `path` with a raw
/// 32-byte key (Android Keystore-unwrapped DEK).
///
/// Returns a heap JSON envelope string (release with
/// `vestrum_store_free_string`):
/// `{"ok":true,"data":{"handle":N,"schema_version":"2"}}` or
/// `{"ok":false,"error":{"kind":"auth|invalid_input|...","message":"..."}}`.
///
/// # Safety
/// `path` must be a valid NUL-terminated UTF-8 string (or null → error);
/// `key` must point to `key_len` readable bytes. The key is copied, used, and
/// the copy is volatile-zeroed before this function returns; the caller owns
/// the original buffer and should zero it too.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vestrum_store_open_raw_key(
    path: *const c_char,
    key: *const u8,
    key_len: usize,
) -> *mut c_char {
    ffi_guard(
        || {
            if path.is_null() {
                return Err(BridgeError::invalid_input("path is null"));
            }
            let path_str = unsafe { CStr::from_ptr(path) }
                .to_str()
                .map_err(|_| BridgeError::invalid_input("path is not valid UTF-8"))?
                .to_string();
            if key.is_null() {
                return Err(BridgeError::invalid_input("key is null"));
            }
            if key_len != 32 {
                return Err(BridgeError::invalid_input(format!(
                    "key_len must be 32 bytes, got {key_len}"
                )));
            }
            let mut key_copy = [0u8; 32];
            unsafe { std::ptr::copy_nonoverlapping(key, key_copy.as_mut_ptr(), 32) };
            let result = open_raw_key(&path_str, &key_copy);
            zeroize_bytes(&mut key_copy);
            let handle = result?;
            let schema_version =
                with_store(handle, |s| s.schema_version().map_err(BridgeError::from))?;
            Ok(json!({ "handle": handle, "schema_version": schema_version }))
        },
        |v| v,
    )
}

/// Run one op JSON document against an open handle.
///
/// `op_json` is `{"op": "<name>", ...params}` (see the module docs /
/// `vestrum_store.h` for the op list; every params struct is
/// `deny_unknown_fields`). Returns a heap JSON envelope string:
/// `{"ok":true,"data":...}` or `{"ok":false,"error":{...}}`.
///
/// # Safety
/// `op_json` must be a valid NUL-terminated UTF-8 string (or null → error).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vestrum_store_call(
    handle: NativeStoreHandle,
    op_json: *const c_char,
) -> *mut c_char {
    ffi_guard(
        || {
            if op_json.is_null() {
                return Err(BridgeError::invalid_input("op_json is null"));
            }
            let bytes = unsafe { CStr::from_ptr(op_json) }.to_bytes();
            if bytes.len() > MAX_OP_JSON_BYTES {
                return Err(BridgeError::invalid_input("op JSON exceeds the 8 MiB cap"));
            }
            let op_str = std::str::from_utf8(bytes)
                .map_err(|_| BridgeError::invalid_input("op_json is not valid UTF-8"))?;
            call_json(handle, op_str)
        },
        |v| v,
    )
}

/// Close a handle and drop the store. Double close / unknown handle →
/// structured `invalid_input` error envelope, never a panic or UAF.
///
/// # Safety
/// No pointers involved; safe to call with any handle value.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vestrum_store_close(handle: NativeStoreHandle) -> *mut c_char {
    ffi_guard(
        || close_handle(handle).map(|_| json!({ "closed": true })),
        |v| v,
    )
}

/// Free a string returned by `vestrum_store_open_raw_key`,
/// `vestrum_store_call` or `vestrum_store_close`. Null is a no-op.
///
/// # Safety
/// `s` must be null or a pointer previously returned by this library and not
/// yet freed.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vestrum_store_free_string(s: *mut c_char) {
    if !s.is_null() {
        unsafe { drop(CString::from_raw(s)) };
    }
}

/// Bridge ABI version (bump on any signature change). Not a store format
/// version — the store format is `store_meta.schema_version`.
pub const VESTRUM_STORE_ABI_VERSION: u32 = 1;

/// ABI version as a C constant.
///
/// # Safety
/// No pointers involved.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn vestrum_store_abi_version() -> u32 {
    VESTRUM_STORE_ABI_VERSION
}

/// Schema version this bridge was built against (documentation constant).
pub fn schema_version_const() -> &'static str {
    SCHEMA_VERSION
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::occurrence_id_for;
    use std::path::PathBuf;

    struct TempStore {
        dir: PathBuf,
    }

    impl TempStore {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir()
                .join(format!("vestrum-bridge-test-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            TempStore { dir }
        }
        fn open(&self) -> NativeStore {
            NativeStore::open(&self.dir.join("store.db"), "bridge-test-pass").unwrap()
        }
    }

    impl Drop for TempStore {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    struct TempDir {
        dir: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "vestrum-bridge-vectors-test-{}-{name}",
                std::process::id()
            ));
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

    /// Minimal synthetic RFC 822 message (never the public archive).
    fn eml(mid: &str, subject: &str, body: &str) -> Vec<u8> {
        format!(
            "From: Alice <alice@example.test>\r\n\
             To: Bob <bob@example.test>\r\n\
             Message-ID: <{mid}>\r\n\
             Subject: {subject}\r\n\
             Content-Type: text/plain; charset=\"utf-8\"\r\n\
             \r\n\
             {body}\r\n"
        )
        .into_bytes()
    }

    const KEY: [u8; 32] = [0x3Cu8; 32];

    fn mail(mid: &str, subject: &str, body: &str) -> Vec<u8> {
        format!(
            "From: Desk <desk@example.test>\nMessage-ID: <{mid}@example.test>\nSubject: {subject}\nDate: Mon, 05 Jan 2026 10:00:00 +0000\nContent-Type: text/plain; charset=\"utf-8\"\n\n{body}"
        )
        .into_bytes()
    }

    fn ingest_op(account: &str, ext: &str, raw: &[u8], reviewed: bool) -> String {
        json!({
            "op": "ingest_eml",
            "account_id": account,
            "external_id": ext,
            "raw_eml_base64": STANDARD.encode(raw),
            "reviewed": reviewed,
        })
        .to_string()
    }

    #[test]
    fn export_and_clear_account_ops_round_trip_through_dispatch() {
        let tmp = TempStore::new("export-clear");
        let mut s = tmp.open();
        let raw = eml("br@example.test", "Bridge export", "exact bytes body");
        let out = dispatch(&mut s, &ingest_op("acct-a", "ext-1", &raw, true)).unwrap();
        let occ = out["occurrence_id"].as_str().unwrap().to_string();
        assert_eq!(out["indexed"], json!(true));

        // export_account_raw_emls returns the exact raw bytes + review flag.
        let out = dispatch(
            &mut s,
            &json!({"op": "export_account_raw_emls", "account_id": "acct-a"}).to_string(),
        )
        .unwrap();
        let items = out.as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["occurrence_id"], json!(occ));
        assert_eq!(items[0]["external_id"], json!("ext-1"));
        assert_eq!(items[0]["reviewed"], json!(true));
        assert_eq!(
            STANDARD
                .decode(items[0]["raw_eml_base64"].as_str().unwrap().as_bytes())
                .unwrap(),
            raw
        );

        // clear_account removes the occurrence and reports the count.
        let out = dispatch(
            &mut s,
            &json!({"op": "clear_account", "account_id": "acct-a"}).to_string(),
        )
        .unwrap();
        assert_eq!(out["removed"], json!(1));
        let out = dispatch(
            &mut s,
            &json!({"op": "export_account_raw_emls", "account_id": "acct-a"}).to_string(),
        )
        .unwrap();
        assert!(out.as_array().unwrap().is_empty());
        // Zero residue: counts show no occurrences, blobs, FTS rows.
        let counts = dispatch(&mut s, &json!({"op": "counts"}).to_string()).unwrap();
        assert_eq!(counts["occurrences"], json!(0));
        assert_eq!(counts["blobs"], json!(0));
        assert_eq!(counts["fts_rows"], json!(0));
        // Clearing again is a clean no-op.
        let out = dispatch(
            &mut s,
            &json!({"op": "clear_account", "account_id": "acct-a"}).to_string(),
        )
        .unwrap();
        assert_eq!(out["removed"], json!(0));
    }

    #[test]
    fn export_omits_deleted_and_clear_account_keeps_other_accounts() {
        let tmp = TempStore::new("isolation");
        let mut s = tmp.open();
        let raw_a = eml("ia@example.test", "A mail", "body A");
        let raw_b = eml("ib@example.test", "B mail", "body B");
        let occ_a = dispatch(&mut s, &ingest_op("acct-a", "ext-a", &raw_a, false))
            .unwrap()["occurrence_id"]
            .as_str()
            .unwrap()
            .to_string();
        dispatch(&mut s, &ingest_op("acct-b", "ext-b", &raw_b, true)).unwrap();

        // Delete acct-a's occurrence: export must omit it.
        dispatch(
            &mut s,
            &json!({"op": "delete_occurrence", "occurrence_id": occ_a}).to_string(),
        )
        .unwrap();
        let out = dispatch(
            &mut s,
            &json!({"op": "export_account_raw_emls", "account_id": "acct-a"}).to_string(),
        )
        .unwrap();
        assert!(out.as_array().unwrap().is_empty());

        // clear_account on acct-a leaves acct-b fully intact. (removed == 0:
        // delete_occurrence already purged the tombstone with its orphaned
        // blob, so no acct-a rows remain.)
        let out = dispatch(
            &mut s,
            &json!({"op": "clear_account", "account_id": "acct-a"}).to_string(),
        )
        .unwrap();
        assert_eq!(out["removed"], json!(0));
        let out = dispatch(
            &mut s,
            &json!({"op": "export_account_raw_emls", "account_id": "acct-b"}).to_string(),
        )
        .unwrap();
        let items = out.as_array().unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0]["external_id"], json!("ext-b"));
        assert_eq!(items[0]["reviewed"], json!(true));
        assert_eq!(
            STANDARD
                .decode(items[0]["raw_eml_base64"].as_str().unwrap().as_bytes())
                .unwrap(),
            raw_b
        );
        let list = dispatch(
            &mut s,
            &json!({"op": "list_occurrences", "account_id": "acct-b"}).to_string(),
        )
        .unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
    }

    #[test]
    fn export_and_clear_account_ops_are_strict_deny_unknown_fields() {
        let tmp = TempStore::new("strict");
        let mut s = tmp.open();
        for op_json in [
            json!({"op": "export_account_raw_emls", "account_id": "a", "extra": 1}).to_string(),
            json!({"op": "export_account_raw_emls"}).to_string(),
            json!({"op": "export_account_raw_emls", "account_id": 5}).to_string(),
            json!({"op": "clear_account", "account_id": "a", "extra": true}).to_string(),
            json!({"op": "clear_account"}).to_string(),
        ] {
            let err = dispatch(&mut s, &op_json).unwrap_err();
            assert_eq!(
                err.kind,
                BridgeErrorKind::InvalidInput,
                "op {op_json} must fail closed as invalid_input"
            );
        }
        // Unknown op still fails closed.
        let err = dispatch(&mut s, &json!({"op": "nope"}).to_string()).unwrap_err();
        assert_eq!(err.kind, BridgeErrorKind::InvalidInput);
    }

    fn open_store(t: &TempDir) -> NativeStoreHandle {
        open_raw_key(&t.db(), &KEY).unwrap()
    }

    fn call(handle: NativeStoreHandle, op_json: &str) -> Value {
        call_json(handle, op_json).unwrap()
    }

    fn call_err(handle: NativeStoreHandle, op_json: &str) -> BridgeError {
        call_json(handle, op_json).unwrap_err()
    }

    fn ingest(
        handle: NativeStoreHandle,
        account: &str,
        ext: &str,
        body: &str,
        reviewed: bool,
    ) -> String {
        let raw = STANDARD.encode(mail(ext, "Onderwerp", body));
        let out = call(
            handle,
            &json!({
                "op": "ingest_eml",
                "account_id": account,
                "external_id": ext,
                "raw_eml_base64": raw,
                "reviewed": reviewed,
            })
            .to_string(),
        );
        out["occurrence_id"].as_str().unwrap().to_string()
    }

    #[test]
    fn chunk_occurrence_text_op_round_trip() {
        let t = TempDir::new("chunk");
        let h = open_store(&t);
        let occ = ingest(
            h,
            "acct",
            "c1",
            "Eerste zin. Tweede zin met 🎉 emoji.",
            true,
        );
        assert_eq!(occ, occurrence_id_for("acct", "c1"));
        let data = call(
            h,
            &json!({ "op": "chunk_occurrence_text", "occurrence_id": occ }).to_string(),
        );
        assert_eq!(data["occurrence_id"], occ);
        assert_eq!(data["subject"], "Onderwerp");
        let chunks = data["chunks"].as_array().unwrap();
        assert_eq!(chunks.len(), 1);
        let c = &chunks[0];
        assert_eq!(c["chunk_index"], 0);
        assert_eq!(c["span_start"], 0);
        let end = c["span_end"].as_u64().unwrap() as usize;
        assert!(end > 0);
        // The chunk text is exactly the blob body slice.
        assert_eq!(c["text"].as_str().unwrap().len(), end);
        close_handle(h).unwrap();
    }

    #[test]
    fn chunk_occurrence_text_op_fail_closed_and_strict() {
        let t = TempDir::new("chunk-strict");
        let h = open_store(&t);
        // Unknown occurrence -> invalid_input.
        let e = call_err(
            h,
            r#"{"op":"chunk_occurrence_text","occurrence_id":"occ:nope"}"#,
        );
        assert_eq!(e.kind, BridgeErrorKind::InvalidInput);
        // Unreviewed mail is never chunked -> invalid_input (VADR-018).
        let occ = ingest(h, "acct", "u1", "unreviewed body", false);
        let e = call_err(
            h,
            &json!({ "op": "chunk_occurrence_text", "occurrence_id": occ }).to_string(),
        );
        assert_eq!(e.kind, BridgeErrorKind::InvalidInput);
        // deny_unknown_fields: extra field fails closed.
        let e = call_err(
            h,
            &json!({ "op": "chunk_occurrence_text", "occurrence_id": occ, "extra": 1 }).to_string(),
        );
        assert_eq!(e.kind, BridgeErrorKind::InvalidInput);
        // Missing field fails closed.
        let e = call_err(h, r#"{"op":"chunk_occurrence_text"}"#);
        assert_eq!(e.kind, BridgeErrorKind::InvalidInput);
        // Unknown op fails closed.
        let e = call_err(h, r#"{"op":"chunk_occurrence_texts"}"#);
        assert_eq!(e.kind, BridgeErrorKind::InvalidInput);
        close_handle(h).unwrap();
    }

    #[test]
    fn enqueue_missing_embeddings_op_round_trip() {
        let t = TempDir::new("enqueue");
        let h = open_store(&t);
        let enc = "embeddinggemma-2-text-270m@256d";
        ingest(h, "acct", "a1", "body one", true);
        ingest(h, "acct", "a2", "body two", true);
        ingest(h, "acct", "a3", "body three", false); // unreviewed: excluded
        ingest(h, "other", "b1", "body four", true); // other account: excluded
        let data = call(
            h,
            &json!({ "op": "enqueue_missing_embeddings", "account_id": "acct", "encoder_id": enc })
                .to_string(),
        );
        assert_eq!(data["enqueued"], 2);
        // Idempotent.
        let data = call(
            h,
            &json!({ "op": "enqueue_missing_embeddings", "account_id": "acct", "encoder_id": enc })
                .to_string(),
        );
        assert_eq!(data["enqueued"], 0);
        // The pending queue agrees.
        let jobs = call(
            h,
            &json!({ "op": "pending_embedding_jobs", "encoder_id": enc, "limit": 100 }).to_string(),
        );
        assert_eq!(jobs.as_array().unwrap().len(), 2);
        // Strict params.
        let e = call_err(
            h,
            &json!({ "op": "enqueue_missing_embeddings", "account_id": "acct", "encoder_id": enc, "x": 0 })
                .to_string(),
        );
        assert_eq!(e.kind, BridgeErrorKind::InvalidInput);
        let e = call_err(
            h,
            r#"{"op":"enqueue_missing_embeddings","account_id":"acct"}"#,
        );
        assert_eq!(e.kind, BridgeErrorKind::InvalidInput);
        close_handle(h).unwrap();
    }

    #[test]
    fn full_indexing_flow_over_the_bridge() {
        // enqueue -> pending -> chunk -> put_embedding -> queue drains.
        let t = TempDir::new("flow");
        let h = open_store(&t);
        let enc = "embeddinggemma-2-text-270m@256d";
        let mut body = String::new();
        for i in 0..200 {
            body.push_str(&format!("Paragraaf {i} met nexus-99{i} en café 🎉. "));
        }
        let occ = ingest(h, "acct", "f1", &body, true);
        assert_eq!(
            call(
                h,
                &json!({ "op": "enqueue_missing_embeddings", "account_id": "acct", "encoder_id": enc })
                    .to_string()
            )["enqueued"],
            1
        );
        let jobs = call(
            h,
            &json!({ "op": "pending_embedding_jobs", "encoder_id": enc, "limit": 8 }).to_string(),
        );
        assert_eq!(jobs.as_array().unwrap().len(), 1);
        let chunks = call(
            h,
            &json!({ "op": "chunk_occurrence_text", "occurrence_id": occ }).to_string(),
        )["chunks"]
            .as_array()
            .unwrap()
            .clone();
        assert!(chunks.len() > 1);
        let vec: Vec<f32> = (0..256).map(|i| ((i % 5) as f32 - 2.0) / 4.0).collect();
        for c in &chunks {
            let out = call(
                h,
                &json!({
                    "op": "put_embedding",
                    "occurrence_id": occ,
                    "chunk_index": c["chunk_index"],
                    "encoder_id": enc,
                    "span_start": c["span_start"],
                    "span_end": c["span_end"],
                    "vector": vec,
                })
                .to_string(),
            );
            assert_eq!(out["stored"], true);
        }
        // Up-to-date now: nothing pending, nothing to re-enqueue.
        assert_eq!(
            call(
                h,
                &json!({ "op": "pending_embedding_jobs", "encoder_id": enc, "limit": 100 })
                    .to_string()
            )
            .as_array()
            .unwrap()
            .len(),
            0
        );
        assert_eq!(
            call(
                h,
                &json!({ "op": "enqueue_missing_embeddings", "account_id": "acct", "encoder_id": enc })
                    .to_string()
            )["enqueued"],
            0
        );
        close_handle(h).unwrap();
    }
}
