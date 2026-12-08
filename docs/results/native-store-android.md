# Native store on Android — C-ABI bridge, Keystore vault wrapper, aarch64-linux-android cross-compile — 2026-12-08

Branch `review/native-store-android` (off `eed51cf`). Moves toward the
permanent Vestrum Android architecture (VADR-002 / VADR-005 / VADR-013): a
verified Rust C-ABI/FFI dispatch layer over the encrypted SQLCipher
`NativeStore` (schema v2), a clean C header, an Android Keystore-backed
`VaultStore.kt` wrapper, and a **verified `aarch64-linux-android`
cross-compilation** of `vestrum-core`. No new crates; `Cargo.lock` unchanged;
fully offline (all crates from the local cargo cache, NDK 28.2.13676358).

## Deliverables

| Piece | Where |
|---|---|
| FFI dispatch (handle table, typed API, `extern "C"` JSON-RPC) | `core/src/store/bridge.rs` |
| Rust SQLCipher crypto provider (AES-256-CBC, HMAC-SHA-1/256/512, PBKDF2, urandom) | `core/src/store/ltc.rs` |
| libtomcrypt shim header used to compile the SQLCipher amalgamation on Android | `core/android/ltc-shim/include/tomcrypt.h` |
| C header for the JNI shim | `core/include/vestrum_store.h` |
| Cross-build + verification script | `scripts/build-android-store.mjs` (+ `scripts/android-store-smoke.c`) |
| JNI shim (links the staticlib into `libvestrumstore.so`) | `android/app/src/main/cpp/vestrum_store_jni.cpp` + `CMakeLists.txt` |
| Keystore DEK wrapping + Kotlin store wrapper (staged; `MainActivity` untouched) | `android/app/src/main/java/org/vestrum/desk/store/VaultKeyManager.kt`, `VaultStore.kt` |
| FFI tests (round trip, fail-closed, two-account, crypto vectors) | `core/tests/native_store_bridge.rs` |

## The FFI bridge (`core/src/store/bridge.rs`)

- Thread-safe handle table: `Mutex<BTreeMap<u64, Arc<Mutex<NativeStore>>>>`.
  Handles are opaque `u64`s — never raw pointers — so invalid-handle,
  double-close and use-after-close all fail closed as structured
  `invalid_input` errors (no use-after-free possible).
- `extern "C"` entry points (all `catch_unwind`-guarded, zero panics across
  FFI): `vestrum_store_open_raw_key(path, key, key_len)`,
  `vestrum_store_call(handle, op_json)`, `vestrum_store_close(handle)`,
  `vestrum_store_free_string(s)`, plus `vestrum_store_abi_version()`.
- Canonical JSON envelopes: `{"ok":true,"data":...}` /
  `{"ok":false,"error":{"kind":"auth|invalid_input|parse|sql|io","message":...}}`.
  Error strings never contain plaintext or key material (asserted in tests);
  envelopes are escaped to pure ASCII so JNI `NewStringUTF` (modified UTF-8)
  is safe with unicode payloads.
- Ops (each params struct `#[serde(deny_unknown_fields)]`): `ingest_eml`,
  `set_reviewed`, `delete_occurrence`, `list_occurrences`, `search_passages`,
  `put_embedding`, `enqueue_embedding_job`, `pending_embedding_jobs`,
  `search_hybrid`, `resolve_locator`, `add_correction`, `corrections_for`,
  `rebuild_derived`, `counts`.
- Key handling: the 32-byte key is copied, used, and the copy (plus the hex
  PRAGMA string inside `NativeStore::open_raw_key`) is volatile-zeroed before
  returning; `key_len != 32`, null pointers and empty paths fail closed.
- A clean typed Rust API mirrors the FFI (`bridge::open_raw_key`,
  `bridge::call_json`, `bridge::close_handle`, `bridge::dispatch`).

## Verified `aarch64-linux-android` cross-compilation — honest results

Environment: macOS host, rustc 1.98.1, target `aarch64-linux-android`
installed, NDK `28.2.13676358`
(`toolchains/llvm/prebuilt/darwin-x86_64/bin/aarch64-linux-android26-clang`,
API level = app `minSdk 26`), `llvm-ar`/`llvm-nm`/`llvm-objdump`/`llvm-readelf`.

**1. Plain `bundled-sqlcipher` does NOT compile out of the box for Android.**
`cargo build -p vestrum-core --lib --target aarch64-linux-android --release`
with only CC/AR/LINKER set fails in `libsqlite3-sys 0.35.0`'s build script:

```
sqlcipher/sqlite3.c:110872:10: fatal error: 'openssl/crypto.h' file not found
```

Cause (inspected in the cached crate): with `bundled-sqlcipher` and no
`OPENSSL_DIR`, the build script takes the non-Apple branch and emits
`cargo:rustc-link-lib=dylib=crypto`, and the SQLCipher amalgamation defaults to
`SQLCIPHER_CRYPTO_OPENSSL` (`#if !defined(CC) && !defined(LIBTOMCRYPT) && ...
#define SQLCIPHER_CRYPTO_OPENSSL`). The NDK ships no OpenSSL headers and no
`libcrypto.so`, and libtomcrypt is **not** bundled in the amalgamation (its
`SQLCIPHER_CRYPTO_LIBTOMCRYPT` path only `#include <tomcrypt.h>`). No
`openssl-src`/`libtomcrypt` crate is in the offline cargo cache either, and
`LIBSQLITE3_SYS_USE_PKG_CONFIG` has nothing to find. So a Cargo/env flag alone
cannot fix it without new dependencies or a downloaded crypto library.

**2. The zero-new-crate route that works (verified):** compile the amalgamation
with `-DSQLCIPHER_CRYPTO_LIBTOMCRYPT` against the minimal shim header
`core/android/ltc-shim/include/tomcrypt.h` (applied via
`CFLAGS_aarch64_linux_android` by `scripts/build-android-store.mjs`), and
implement the ~20 libtomcrypt symbols that provider calls **in Rust**
(`core/src/store/ltc.rs`): AES-256-CBC (hand-rolled FIPS-197, sboxes computed
from GF(2^8) math), HMAC-SHA-1/256/512 + PBKDF2-HMAC-SHA-1/256/512 on the
existing `sha2` dep (+ a small SHA-1), and `fortuna_read` on `/dev/urandom`.
Because these are exactly SQLCipher's standard primitives, the on-disk format
is unchanged. A stub `libcrypto.so` (one empty symbol) only satisfies the
`-lcrypto` search path; `-Wl,--as-needed` drops the DT_NEEDED again because no
OpenSSL symbol is referenced (asserted in the build script).

**3. Verified build command** (what `scripts/build-android-store.mjs` runs):

```sh
CC_aarch64_linux_android=$LLVM/aarch64-linux-android26-clang \
AR_aarch64_linux_android=$LLVM/llvm-ar \
CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$LLVM/aarch64-linux-android26-clang \
CFLAGS_aarch64_linux_android="-DSQLCIPHER_CRYPTO_LIBTOMCRYPT -Icore/android/ltc-shim/include" \
CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS="-L<stubdir> -C link-arg=-Wl,--as-needed -C link-arg=-Wl,-z,max-page-size=16384" \
cargo build --locked -p vestrum-core --lib --target aarch64-linux-android --release
```

`core/Cargo.toml` now builds `crate-type = ["cdylib", "rlib", "staticlib"]`
(the wasm32 build stays green and emits the same `vestrum_core.wasm`; verified).
Result (Apple Silicon Mac, release, LTO, `opt-level="s"`):

| Artifact | Size | Notes |
|---|---|---|
| `libvestrum_core.a` (staticlib) | 45.39 MiB (499 members) | linked into `libvestrumstore.so` by CMake |
| `libvestrum_core.so` (cdylib) | 3.18 MiB | AArch64 ELF; NEEDED only `libdl/liblog/libm/libc` (bionic) — **no libcrypto**; exports `vestrum_store_*` + the Rust ltc crypto symbols; 16 KiB max-page-size |
| `libvestrum_core.rlib` | 16.31 MiB | |

Build-script assertions (all passing): AArch64 ELF header; no `libcrypto` in
NEEDED; `vestrum_store_open_raw_key/call/close/free_string/abi_version` and
`cbc_start/cbc_encrypt/cbc_decrypt/hmac_init/hmac_process/hmac_done/pkcs_5_alg2/fortuna_read/hash_descriptor/cipher_descriptor`
exported; no unresolved ltc/OpenSSL symbols. Plus a **link smoke test**:
`scripts/android-store-smoke.c` compiled with the NDK clang against the
staticlib → `libsmoke.so` (11.98 MiB) with `vestrum_store_*` and `sqlite3_open`
defined and no unresolved crypto symbols — exactly what CMake does for
`libvestrumstore.so`.

**4. Crypto correctness evidence (host-verified):**
- `core/tests/native_store_bridge.rs` vector-tests the Rust provider:
  AES-256-CBC against FIPS-197 C.3 and NIST SP 800-38A F.2.5; HMAC-SHA-256/512
  against RFC 4231 TC1; PBKDF2-HMAC-SHA1 (RFC 6070, c=1/2/4096) and
  PBKDF2-HMAC-SHA256/SHA512 against the standard vectors — all pass.
- Full-provider interop on the host: rebuilding the amalgamation with
  `-DSQLCIPHER_CRYPTO_LIBTOMCRYPT -USQLCIPHER_CRYPTO_CC` (so SQLCipher's
  *active* provider is our Rust one; `PRAGMA cipher_provider` reports
  `libtomcrypt`, `cipher_version 4.6.1 community`) and running the whole
  `native_store` + `native_store_bridge` suites: **33/33 pass**. Cross-provider
  database interop both directions: a DB written by the normal CommonCrypto
  build is searched correctly by the Rust-provider build (and vice versa), and
  a wrong passphrase fails closed with `Auth` under both.

## Android wiring (staged, verified green)

- `npm run android:store` (= `scripts/build-android-store.mjs`) cross-builds
  and stages `libvestrum_core.a` into `android/app/src/main/cpp/prebuilt/`
  (gitignored).
- `android:apk` now runs the store build between `npm run build` and
  `android-sync`, so `ANDROID_HOME="$HOME/Library/Android/sdk" npm run android:apk`
  is green end-to-end: `BUILD SUCCESSFUL`, `app-debug.apk` (22.5 MB) contains
  `lib/arm64-v8a/libvestrumstore.so` (5.83 MB, arm64-v8a, NEEDED only bionic
  libs, 16 KiB page alignment, exports all five
  `Java_org_vestrum_desk_store_VaultStore_*` JNI functions plus the
  `vestrum_store_*` FFI symbols, no unresolved crypto symbols).
  `MainActivity` / the WebView desk are untouched. Without the prebuilt `.a`,
  CMake skips the target and the APK still assembles (verified both ways).
- `VaultKeyManager.kt`: random 32-byte DEK via `SecureRandom`, wrapped with an
  Android Keystore `AES/GCM/NoPadding` 256-bit KEK (StrongBox preferred with
  TEE fallback, API-28 guarded); only the wrapped ciphertext (IV included) is
  persisted in app-private `filesDir`; `unwrapDek()` returns the raw DEK for
  `open_raw_key` and callers zero the `ByteArray` in `finally`.
- `VaultStore.kt`: loads `libvestrumstore.so` (graceful, typed error when
  absent), unwraps the DEK, opens the store through
  `vestrum_store_open_raw_key`, and exposes typed helpers for every bridge op
  (`ingestEml`, `setReviewed`, `deleteOccurrence`, `listOccurrences`,
  `searchPassages`, `putEmbedding`, `pendingEmbeddingJobs`, `searchHybrid`,
  `resolveLocator`, `addCorrection`, `correctionsFor`, `rebuildDerived`,
  `counts`). The JNI shim zeroes the Java key array before release; envelopes
  are converted with `nativePtrToString` and freed with `nativeFreeString`.

## Verification gates (all run, all green)

- `cargo fmt --manifest-path core/Cargo.toml --check` — clean.
- `cargo clippy --manifest-path core/Cargo.toml --all-targets -- -D warnings` — clean.
- `cargo test --manifest-path core/Cargo.toml` — **174 passed, 0 failed**
  (includes the new `native_store_bridge` suite: 8 tests through the actual
  `extern "C"` functions — full round trip open→ingest→review→search→embed→
  hybrid→resolve→correct→delete→close→reopen→wrong-key-`auth`, fail-closed
  matrix for invalid handle / double close / malformed JSON / unknown fields /
  invalid base64 / null pointers / wrong key length with zero panics,
  two-account shared-blob isolation through the bridge, ASCII-safe envelopes,
  and the crypto vectors).
- `npm run core && npm run build` — green; the fresh
  `target/wasm32-unknown-unknown/release/vestrum_core.wasm` (1,508,515 B)
  contains **zero** occurrences of `rusqlite`, `sqlcipher`/`SQLCipher`,
  `NativeStore`, `vestrum_store_*`, `cbc_start`, `fortuna`, `pkcs_5_alg2`,
  `tomcrypt`, `bridge` (grep -a count = 0 for each); `dist/` likewise clean.
- `npm run eval` — exit 0, `"failures": []`; `npm run eval:passages` — exit 0,
  `"failures": 0`; `npm run test:gate` — exit 0, 66 pass / 0 fail.
- `ANDROID_HOME="$HOME/Library/Android/sdk" npm run android:apk` — exit 0,
  `BUILD SUCCESSFUL`, `libvestrumstore.so` packaged (see above).

## Notes / open items

- `cargo rustc -- --crate-type=staticlib` is ignored by cargo 1.98 (manifest
  crate-type wins), which is why `staticlib` was added to
  `core/Cargo.toml`'s crate-type instead — the wasm32 build was re-verified
  green with it.
- Runtime behavior on a device/emulator is intentionally not claimed here: no
  `adb`, no physical Fold (orchestrator-owned). The staged Kotlin classes are
  compiled and packaged but not yet called from `MainActivity`.
- The Rust ltc provider is compiled on all native targets (unused on
  macOS/Linux hosts where CommonCrypto/OpenSSL serves); on Android it is the
  active provider. SHA-1 is included for completeness though SQLCipher 4
  defaults to SHA-512 everywhere.
- **Security note (audit):** `core/src/store/ltc.rs` uses pure-Rust table-lookup
  AES-256-CBC to keep this offline bring-up zero-new-crate and cross-provider
  compatible; before external production release, replace the AES block cipher
  in `ltc.rs` with audited constant-time / ARMv8-CE hardware AES (e.g.
  BoringSSL or the `aes` crate with `armv8` target feature).
