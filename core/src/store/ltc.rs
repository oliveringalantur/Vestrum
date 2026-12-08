//! SQLCipher crypto provider for Android, implemented in pure Rust (VADR-002 /
//! VADR-005 / VADR-013).
//!
//! `libsqlite3-sys`'s `bundled-sqlcipher` amalgamation picks its crypto
//! provider at C-compile time: CommonCrypto on Apple, OpenSSL everywhere else
//! (the build script then links `dylib=crypto`). The Android NDK ships neither
//! OpenSSL nor libtomcrypt, so a plain `aarch64-linux-android` build fails with
//! `fatal error: 'openssl/crypto.h' file not found` (recorded in
//! docs/results/native-store-android.md).
//!
//! This module closes that gap with **zero new crates**: the amalgamation is
//! compiled with `-DSQLCIPHER_CRYPTO_LIBTOMCRYPT` against a minimal shim header
//! (`core/android/ltc-shim/include/tomcrypt.h`, applied via
//! `CFLAGS_aarch64_linux_android` by `scripts/build-android-store.mjs`), and the
//! libtomcrypt symbols that provider calls (`cbc_start`, `hmac_init`,
//! `pkcs_5_alg2`, `fortuna_read`, ...) are implemented here in Rust:
//!
//! - AES-256-CBC (FIPS-197) — hand-rolled, verified against the FIPS-197 and
//!   NIST SP 800-38A test vectors in `core/tests/native_store_bridge.rs`;
//! - HMAC-SHA-1/256/512 and PBKDF2-HMAC-SHA-1/256/512 on top of the existing
//!   `sha2` dependency (RFC 2104 / RFC 8018, vector-verified);
//! - `fortuna_read` backed by `/dev/urandom`.
//!
//! Because these are the standard SQLCipher primitives (AES-256-CBC, HMAC-SHA512,
//! PBKDF2-HMAC-SHA512, page size 4096, kdf_iter 256000), databases created on
//! Android are byte-compatible with the CommonCrypto/OpenSSL builds — the
//! provider choice is internal to SQLCipher, not part of the file format.
//!
//! On the host (macOS/Linux) the amalgamation keeps its default CommonCrypto /
//! OpenSSL provider; the symbols below simply exist unused. The safe wrappers
//! (`aes256_cbc_*`, `hmac`, `pbkdf2_hmac`, `random_bytes`) are public so the
//! integration tests can vector-check them on any native host.
use sha2::{Digest, Sha256, Sha512};
use std::ffi::{CStr, c_char, c_int, c_ulong};
use std::sync::OnceLock;

/// One-shot SHA-1 (RFC 3174). SQLCipher only uses HMAC-SHA1 when a database
/// explicitly sets `cipher_hmac_algorithm = HMAC_SHA1`; the default is
/// SHA-512. `sha2` does not ship SHA-1, so it is implemented here (the `sha1`
/// crate is not a dependency).
fn sha1(data: &[u8]) -> Vec<u8> {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bitlen = (data.len() as u64).wrapping_mul(8);
    let mut msg = data.to_vec();
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bitlen.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[4 * i],
                chunk[4 * i + 1],
                chunk[4 * i + 2],
                chunk[4 * i + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let tmp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = tmp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = Vec::with_capacity(20);
    for x in h {
        out.extend_from_slice(&x.to_be_bytes());
    }
    out
}

// ---------------------------------------------------------------------------
// GF(2^8) arithmetic and the AES S-boxes (computed, not transcribed)
// ---------------------------------------------------------------------------

/// Multiply in GF(2^8) modulo the AES polynomial x^8 + x^4 + x^3 + x + 1.
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if b & 1 != 0 {
            p ^= a;
        }
        let hi = a & 0x80 != 0;
        a <<= 1;
        if hi {
            a ^= 0x1b;
        }
        b >>= 1;
    }
    p
}

fn sboxes() -> &'static ([u8; 256], [u8; 256]) {
    static TABLES: OnceLock<([u8; 256], [u8; 256])> = OnceLock::new();
    TABLES.get_or_init(|| {
        // exp/log tables over GF(2^8) with generator 3.
        let mut exp = [0u8; 255];
        let mut log = [0u8; 256];
        let mut e = 1u8;
        for (i, slot) in exp.iter_mut().enumerate() {
            *slot = e;
            log[e as usize] = i as u8;
            e = gf_mul(e, 3);
        }
        let mut sbox = [0u8; 256];
        let mut inv_sbox = [0u8; 256];
        for x in 0..256usize {
            let inv = if x == 0 {
                0
            } else {
                exp[(255 - log[x] as usize) % 255]
            };
            let s = inv
                ^ inv.rotate_left(1)
                ^ inv.rotate_left(2)
                ^ inv.rotate_left(3)
                ^ inv.rotate_left(4)
                ^ 0x63;
            sbox[x] = s;
            inv_sbox[s as usize] = x as u8;
        }
        (sbox, inv_sbox)
    })
}

// ---------------------------------------------------------------------------
// AES-256 block cipher (FIPS-197)
// ---------------------------------------------------------------------------

const AES_NK: usize = 8; // 256-bit key
const AES_NR: usize = 14;
const AES_ROUNDS_WORDS: usize = 4 * (AES_NR + 1); // 60

struct Aes256 {
    /// Round keys as 32-bit words, `w[4*round + col]`.
    w: [u32; AES_ROUNDS_WORDS],
}

impl Aes256 {
    fn new(key: &[u8; 32]) -> Self {
        let (sbox, _) = sboxes();
        let mut w = [0u32; AES_ROUNDS_WORDS];
        for i in 0..AES_NK {
            w[i] = u32::from_be_bytes([key[4 * i], key[4 * i + 1], key[4 * i + 2], key[4 * i + 3]]);
        }
        let mut rcon = 1u8;
        for i in AES_NK..AES_ROUNDS_WORDS {
            let mut temp = w[i - 1];
            if i % AES_NK == 0 {
                // RotWord
                temp = temp.rotate_left(8);
                // SubWord
                temp = u32::from_be_bytes([
                    sbox[(temp >> 24) as usize & 0xff],
                    sbox[(temp >> 16) as usize & 0xff],
                    sbox[(temp >> 8) as usize & 0xff],
                    sbox[temp as usize & 0xff],
                ]);
                temp ^= u32::from(rcon) << 24;
                rcon = gf_mul(rcon, 2);
            } else if i % AES_NK == 4 {
                // AES-256 extra SubWord
                temp = u32::from_be_bytes([
                    sbox[(temp >> 24) as usize & 0xff],
                    sbox[(temp >> 16) as usize & 0xff],
                    sbox[(temp >> 8) as usize & 0xff],
                    sbox[temp as usize & 0xff],
                ]);
            }
            w[i] = w[i - AES_NK] ^ temp;
        }
        Aes256 { w }
    }

    fn add_round_key(&self, state: &mut [u8; 16], round: usize) {
        for c in 0..4 {
            let word = self.w[4 * round + c];
            for r in 0..4 {
                state[r + 4 * c] ^= (word >> (24 - 8 * r)) as u8;
            }
        }
    }

    fn sub_bytes(state: &mut [u8; 16], sbox: &[u8; 256]) {
        for b in state.iter_mut() {
            *b = sbox[*b as usize];
        }
    }

    fn shift_rows(state: &mut [u8; 16]) {
        let old = *state;
        for r in 0..4 {
            for c in 0..4 {
                state[r + 4 * c] = old[r + 4 * ((c + r) % 4)];
            }
        }
    }

    fn inv_shift_rows(state: &mut [u8; 16]) {
        let old = *state;
        for r in 0..4 {
            for c in 0..4 {
                state[r + 4 * c] = old[r + 4 * ((c + 4 - r) % 4)];
            }
        }
    }

    fn mix_columns(state: &mut [u8; 16]) {
        for c in 0..4 {
            let a = [
                state[4 * c],
                state[4 * c + 1],
                state[4 * c + 2],
                state[4 * c + 3],
            ];
            state[4 * c] = gf_mul(a[0], 2) ^ gf_mul(a[1], 3) ^ a[2] ^ a[3];
            state[4 * c + 1] = a[0] ^ gf_mul(a[1], 2) ^ gf_mul(a[2], 3) ^ a[3];
            state[4 * c + 2] = a[0] ^ a[1] ^ gf_mul(a[2], 2) ^ gf_mul(a[3], 3);
            state[4 * c + 3] = gf_mul(a[0], 3) ^ a[1] ^ a[2] ^ gf_mul(a[3], 2);
        }
    }

    fn inv_mix_columns(state: &mut [u8; 16]) {
        for c in 0..4 {
            let a = [
                state[4 * c],
                state[4 * c + 1],
                state[4 * c + 2],
                state[4 * c + 3],
            ];
            state[4 * c] = gf_mul(a[0], 14) ^ gf_mul(a[1], 11) ^ gf_mul(a[2], 13) ^ gf_mul(a[3], 9);
            state[4 * c + 1] =
                gf_mul(a[0], 9) ^ gf_mul(a[1], 14) ^ gf_mul(a[2], 11) ^ gf_mul(a[3], 13);
            state[4 * c + 2] =
                gf_mul(a[0], 13) ^ gf_mul(a[1], 9) ^ gf_mul(a[2], 14) ^ gf_mul(a[3], 11);
            state[4 * c + 3] =
                gf_mul(a[0], 11) ^ gf_mul(a[1], 13) ^ gf_mul(a[2], 9) ^ gf_mul(a[3], 14);
        }
    }

    fn encrypt_block(&self, block: &mut [u8; 16]) {
        let (sbox, _) = sboxes();
        let mut state = *block;
        self.add_round_key(&mut state, 0);
        for round in 1..AES_NR {
            Self::sub_bytes(&mut state, sbox);
            Self::shift_rows(&mut state);
            Self::mix_columns(&mut state);
            self.add_round_key(&mut state, round);
        }
        Self::sub_bytes(&mut state, sbox);
        Self::shift_rows(&mut state);
        self.add_round_key(&mut state, AES_NR);
        *block = state;
    }

    fn decrypt_block(&self, block: &mut [u8; 16]) {
        let (_, inv_sbox) = sboxes();
        let mut state = *block;
        self.add_round_key(&mut state, AES_NR);
        for round in (1..AES_NR).rev() {
            Self::inv_shift_rows(&mut state);
            Self::sub_bytes(&mut state, inv_sbox);
            self.add_round_key(&mut state, round);
            Self::inv_mix_columns(&mut state);
        }
        Self::inv_shift_rows(&mut state);
        Self::sub_bytes(&mut state, inv_sbox);
        self.add_round_key(&mut state, 0);
        *block = state;
    }
}

// ---------------------------------------------------------------------------
// Safe Rust API (vector-tested from core/tests)
// ---------------------------------------------------------------------------

/// Hash algorithms SQLCipher's provider switches on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HashAlg {
    Sha1,
    Sha256,
    Sha512,
}

impl HashAlg {
    fn block_size(self) -> usize {
        match self {
            HashAlg::Sha1 | HashAlg::Sha256 => 64,
            HashAlg::Sha512 => 128,
        }
    }
    fn hash(self, data: &[u8]) -> Vec<u8> {
        match self {
            HashAlg::Sha1 => sha1(data),
            HashAlg::Sha256 => Sha256::digest(data).to_vec(),
            HashAlg::Sha512 => Sha512::digest(data).to_vec(),
        }
    }
}

/// AES-256-CBC encrypt `data` in place (length must be a multiple of 16);
/// `iv` is updated to the last ciphertext block.
pub fn aes256_cbc_encrypt_into(key: &[u8; 32], iv: &mut [u8; 16], data: &mut [u8]) {
    let aes = Aes256::new(key);
    for chunk in data.chunks_mut(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(chunk);
        for i in 0..16 {
            block[i] ^= iv[i];
        }
        aes.encrypt_block(&mut block);
        chunk.copy_from_slice(&block);
        *iv = block;
    }
}

/// AES-256-CBC decrypt `data` in place (length must be a multiple of 16);
/// `iv` is updated to the last ciphertext block.
pub fn aes256_cbc_decrypt_into(key: &[u8; 32], iv: &mut [u8; 16], data: &mut [u8]) {
    let aes = Aes256::new(key);
    for chunk in data.chunks_mut(16) {
        let mut block = [0u8; 16];
        block.copy_from_slice(chunk);
        let saved = block;
        aes.decrypt_block(&mut block);
        for i in 0..16 {
            block[i] ^= iv[i];
        }
        chunk.copy_from_slice(&block);
        *iv = saved;
    }
}

/// HMAC (RFC 2104) over one or more message parts.
pub fn hmac(hash: HashAlg, key: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let bs = hash.block_size();
    let mut key_block = vec![0u8; bs];
    if key.len() > bs {
        let h = hash.hash(key);
        key_block[..h.len()].copy_from_slice(&h);
    } else {
        key_block[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(bs + parts.iter().map(|p| p.len()).sum::<usize>());
    for b in key_block.iter_mut() {
        *b ^= 0x36;
    }
    inner.extend_from_slice(&key_block);
    for p in parts {
        inner.extend_from_slice(p);
    }
    let inner_hash = hash.hash(&inner);
    let mut outer = Vec::with_capacity(bs + inner_hash.len());
    for b in key_block.iter_mut() {
        *b ^= 0x36 ^ 0x5c;
    }
    outer.extend_from_slice(&key_block);
    outer.extend_from_slice(&inner_hash);
    hash.hash(&outer)
}

/// PBKDF2-HMAC (RFC 8018) with the given hash.
pub fn pbkdf2_hmac(
    hash: HashAlg,
    password: &[u8],
    salt: &[u8],
    iterations: u32,
    dk_len: usize,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(dk_len);
    let mut block_index = 1u32;
    while out.len() < dk_len {
        let mut salt_block = salt.to_vec();
        salt_block.extend_from_slice(&block_index.to_be_bytes());
        let mut u = hmac(hash, password, &[&salt_block]);
        let mut t = u.clone();
        for _ in 1..iterations.max(1) {
            u = hmac(hash, password, &[&u]);
            for (a, b) in t.iter_mut().zip(u.iter()) {
                *a ^= b;
            }
        }
        let take = (dk_len - out.len()).min(t.len());
        out.extend_from_slice(&t[..take]);
        block_index += 1;
    }
    out
}

/// Fill `buf` from the OS CSPRNG (`/dev/urandom`; present on Android).
pub fn random_bytes(buf: &mut [u8]) -> bool {
    use std::io::Read;
    match std::fs::File::open("/dev/urandom") {
        Ok(mut f) => f.read_exact(buf).is_ok(),
        Err(_) => false,
    }
}

/// Volatile zeroing of a byte buffer (best-effort; no external crate).
pub fn zeroize_bytes(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
}

// ---------------------------------------------------------------------------
// C-ABI shim: the exact symbols SQLCipher's LIBTOMCRYPT provider calls.
// Layouts must match core/android/ltc-shim/include/tomcrypt.h.
// ---------------------------------------------------------------------------

#[repr(C)]
pub struct PrngState {
    started: c_int,
}

#[repr(C)]
pub struct HmacState {
    hash_idx: c_int,
    key_block: [u8; 128],
    key_block_len: c_ulong,
    buf: *mut u8,
    buf_len: c_ulong,
    buf_cap: c_ulong,
}

#[repr(C)]
pub struct SymmetricCbc {
    cipher_idx: c_int,
    key: [u8; 64],
    key_len: c_int,
    iv: [u8; 16],
}

#[repr(C)]
pub struct VltcHashDesc {
    name: *const c_char,
    hashsize: c_ulong,
}
#[repr(C)]
pub struct VltcCipherDesc {
    name: *const c_char,
    block_length: c_int,
    min_key_length: c_int,
    max_key_length: c_int,
}
#[repr(C)]
pub struct VltcPrngDesc {
    name: *const c_char,
    id: c_int,
}
// Statics containing raw pointers are read-only descriptor tables.
unsafe impl Sync for VltcHashDesc {}
unsafe impl Sync for VltcCipherDesc {}
unsafe impl Sync for VltcPrngDesc {}

const CRYPT_OK: c_int = 0;
const CRYPT_ERROR: c_int = 1;

fn hash_alg(idx: c_int) -> Option<HashAlg> {
    match idx {
        0 => Some(HashAlg::Sha1),
        1 => Some(HashAlg::Sha256),
        2 => Some(HashAlg::Sha512),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub static hash_descriptor: [VltcHashDesc; 8] = [
    VltcHashDesc {
        name: c"sha1".as_ptr(),
        hashsize: 20,
    },
    VltcHashDesc {
        name: c"sha256".as_ptr(),
        hashsize: 32,
    },
    VltcHashDesc {
        name: c"sha512".as_ptr(),
        hashsize: 64,
    },
    VltcHashDesc {
        name: std::ptr::null(),
        hashsize: 0,
    },
    VltcHashDesc {
        name: std::ptr::null(),
        hashsize: 0,
    },
    VltcHashDesc {
        name: std::ptr::null(),
        hashsize: 0,
    },
    VltcHashDesc {
        name: std::ptr::null(),
        hashsize: 0,
    },
    VltcHashDesc {
        name: std::ptr::null(),
        hashsize: 0,
    },
];

#[unsafe(no_mangle)]
pub static cipher_descriptor: [VltcCipherDesc; 8] = [
    VltcCipherDesc {
        name: c"rijndael".as_ptr(),
        block_length: 16,
        min_key_length: 16,
        max_key_length: 32,
    },
    VltcCipherDesc {
        name: std::ptr::null(),
        block_length: 0,
        min_key_length: 0,
        max_key_length: 0,
    },
    VltcCipherDesc {
        name: std::ptr::null(),
        block_length: 0,
        min_key_length: 0,
        max_key_length: 0,
    },
    VltcCipherDesc {
        name: std::ptr::null(),
        block_length: 0,
        min_key_length: 0,
        max_key_length: 0,
    },
    VltcCipherDesc {
        name: std::ptr::null(),
        block_length: 0,
        min_key_length: 0,
        max_key_length: 0,
    },
    VltcCipherDesc {
        name: std::ptr::null(),
        block_length: 0,
        min_key_length: 0,
        max_key_length: 0,
    },
    VltcCipherDesc {
        name: std::ptr::null(),
        block_length: 0,
        min_key_length: 0,
        max_key_length: 0,
    },
    VltcCipherDesc {
        name: std::ptr::null(),
        block_length: 0,
        min_key_length: 0,
        max_key_length: 0,
    },
];

#[unsafe(no_mangle)]
pub static prng_descriptor: [VltcPrngDesc; 8] = [
    VltcPrngDesc {
        name: c"fortuna".as_ptr(),
        id: 0,
    },
    VltcPrngDesc {
        name: std::ptr::null(),
        id: 0,
    },
    VltcPrngDesc {
        name: std::ptr::null(),
        id: 0,
    },
    VltcPrngDesc {
        name: std::ptr::null(),
        id: 0,
    },
    VltcPrngDesc {
        name: std::ptr::null(),
        id: 0,
    },
    VltcPrngDesc {
        name: std::ptr::null(),
        id: 0,
    },
    VltcPrngDesc {
        name: std::ptr::null(),
        id: 0,
    },
    VltcPrngDesc {
        name: std::ptr::null(),
        id: 0,
    },
];

#[unsafe(no_mangle)]
pub static fortuna_desc: VltcPrngDesc = VltcPrngDesc {
    name: c"fortuna".as_ptr(),
    id: 0,
};
#[unsafe(no_mangle)]
pub static rijndael_desc: VltcCipherDesc = VltcCipherDesc {
    name: c"rijndael".as_ptr(),
    block_length: 16,
    min_key_length: 16,
    max_key_length: 32,
};
#[unsafe(no_mangle)]
pub static sha1_desc: VltcHashDesc = VltcHashDesc {
    name: c"sha1".as_ptr(),
    hashsize: 20,
};
#[unsafe(no_mangle)]
pub static sha256_desc: VltcHashDesc = VltcHashDesc {
    name: c"sha256".as_ptr(),
    hashsize: 32,
};
#[unsafe(no_mangle)]
pub static sha512_desc: VltcHashDesc = VltcHashDesc {
    name: c"sha512".as_ptr(),
    hashsize: 64,
};

fn c_name<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

/// # Safety
/// `prng` must point to a valid descriptor or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn register_prng(_prng: *const VltcPrngDesc) -> c_int {
    CRYPT_OK
}

/// # Safety
/// `cipher` must point to a valid descriptor or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn register_cipher(_cipher: *const VltcCipherDesc) -> c_int {
    CRYPT_OK
}

/// # Safety
/// `hash` must point to a valid descriptor or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn register_hash(_hash: *const VltcHashDesc) -> c_int {
    CRYPT_OK
}

/// # Safety
/// `name` must be a valid NUL-terminated string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_prng(name: *const c_char) -> c_int {
    match c_name(name) {
        Some("fortuna") => 0,
        _ => -1,
    }
}

/// # Safety
/// `name` must be a valid NUL-terminated string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_cipher(name: *const c_char) -> c_int {
    match c_name(name) {
        Some("rijndael") => 0,
        _ => -1,
    }
}

/// # Safety
/// `name` must be a valid NUL-terminated string or null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn find_hash(name: *const c_char) -> c_int {
    match c_name(name) {
        Some("sha1") => 0,
        Some("sha256") => 1,
        Some("sha512") => 2,
        _ => -1,
    }
}

/// # Safety
/// `prng` must point to writable `PrngState` storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fortuna_start(prng: *mut PrngState) -> c_int {
    if prng.is_null() {
        return CRYPT_ERROR;
    }
    unsafe { (*prng).started = 1 };
    CRYPT_OK
}

/// # Safety
/// `prng` must point to writable `PrngState` storage; `data` is readable for
/// `datalen` bytes. Entropy is ignored: `fortuna_read` draws from
/// `/dev/urandom` directly.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fortuna_add_entropy(
    _data: *const std::ffi::c_void,
    _datalen: c_ulong,
    prng: *mut PrngState,
) -> c_int {
    if prng.is_null() {
        return CRYPT_ERROR;
    }
    CRYPT_OK
}

/// # Safety
/// `prng` must point to writable `PrngState` storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fortuna_ready(prng: *mut PrngState) -> c_int {
    if prng.is_null() {
        return CRYPT_ERROR;
    }
    CRYPT_OK
}

/// # Safety
/// `prng` must point to writable `PrngState` storage; `out` is writable for
/// `outlen` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fortuna_read(
    out: *mut u8,
    outlen: c_ulong,
    prng: *mut PrngState,
) -> c_int {
    if out.is_null() || prng.is_null() {
        return CRYPT_ERROR;
    }
    let buf = unsafe { std::slice::from_raw_parts_mut(out, outlen as usize) };
    if random_bytes(buf) {
        CRYPT_OK
    } else {
        CRYPT_ERROR
    }
}

/// # Safety
/// `prng` must point to writable `PrngState` storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fortuna_done(prng: *mut PrngState) -> c_int {
    if prng.is_null() {
        return CRYPT_ERROR;
    }
    unsafe { (*prng).started = 0 };
    CRYPT_OK
}

/// # Safety
/// `state` must point to writable `HmacState` storage; `key` is readable for
/// `keylen` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hmac_init(
    state: *mut HmacState,
    hash_idx: c_int,
    key: *const u8,
    keylen: c_ulong,
) -> c_int {
    if state.is_null() {
        return CRYPT_ERROR;
    }
    let Some(alg) = hash_alg(hash_idx) else {
        return CRYPT_ERROR;
    };
    let bs = alg.block_size();
    let key_slice = if key.is_null() {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(key, keylen as usize) }
    };
    let st = unsafe { &mut *state };
    st.hash_idx = hash_idx;
    let mut key_block = [0u8; 128];
    if key_slice.len() > bs {
        let h = alg.hash(key_slice);
        key_block[..h.len()].copy_from_slice(&h);
    } else {
        key_block[..key_slice.len()].copy_from_slice(key_slice);
    }
    st.key_block = key_block;
    st.key_block_len = bs as c_ulong;
    st.buf = std::ptr::null_mut();
    st.buf_len = 0;
    st.buf_cap = 0;
    CRYPT_OK
}

/// # Safety
/// `state` must point to an initialized `HmacState`; `in_` is readable for
/// `inlen` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hmac_process(
    state: *mut HmacState,
    in_: *const u8,
    inlen: c_ulong,
) -> c_int {
    if state.is_null() {
        return CRYPT_ERROR;
    }
    if in_.is_null() && inlen > 0 {
        return CRYPT_ERROR;
    }
    let st = unsafe { &mut *state };
    let data = if inlen == 0 {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(in_, inlen as usize) }
    };
    let mut v = if st.buf.is_null() {
        Vec::new()
    } else {
        unsafe { Vec::from_raw_parts(st.buf, st.buf_len as usize, st.buf_cap as usize) }
    };
    v.extend_from_slice(data);
    st.buf = v.as_mut_ptr();
    st.buf_len = v.len() as c_ulong;
    st.buf_cap = v.capacity() as c_ulong;
    std::mem::forget(v);
    CRYPT_OK
}

/// # Safety
/// `state` must point to an initialized `HmacState`; `out` is writable for at
/// least the hash size and `outlen` points to writable storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hmac_done(
    state: *mut HmacState,
    out: *mut u8,
    outlen: *mut c_ulong,
) -> c_int {
    if state.is_null() || out.is_null() || outlen.is_null() {
        return CRYPT_ERROR;
    }
    let st = unsafe { &mut *state };
    let Some(alg) = hash_alg(st.hash_idx) else {
        return CRYPT_ERROR;
    };
    let msg = if st.buf.is_null() {
        Vec::new()
    } else {
        unsafe { Vec::from_raw_parts(st.buf, st.buf_len as usize, st.buf_cap as usize) }
    };
    let bs = alg.block_size();
    let mut key_block = [0u8; 128];
    key_block[..bs].copy_from_slice(&st.key_block[..bs]);
    let result = hmac(alg, &key_block[..bs], &[&msg[..]]);
    // Free the accumulation buffer and zero the state.
    drop(msg);
    st.buf = std::ptr::null_mut();
    st.buf_len = 0;
    st.buf_cap = 0;
    zeroize_bytes(&mut st.key_block);
    let n = result.len();
    unsafe {
        std::ptr::copy_nonoverlapping(result.as_ptr(), out, n);
        *outlen = n as c_ulong;
    }
    CRYPT_OK
}

/// # Safety
/// All pointers must be valid for their documented lengths; `outlen` is
/// in/out (desired key length in, produced length out).
#[allow(clippy::too_many_arguments)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pkcs_5_alg2(
    password: *const u8,
    password_len: c_ulong,
    salt: *const u8,
    salt_len: c_ulong,
    iteration_count: c_int,
    hash_idx: c_int,
    out: *mut u8,
    outlen: *mut c_ulong,
) -> c_int {
    if out.is_null() || outlen.is_null() {
        return CRYPT_ERROR;
    }
    let Some(alg) = hash_alg(hash_idx) else {
        return CRYPT_ERROR;
    };
    let pass = if password.is_null() {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(password, password_len as usize) }
    };
    let salt_slice = if salt.is_null() {
        &[][..]
    } else {
        unsafe { std::slice::from_raw_parts(salt, salt_len as usize) }
    };
    let dk_len = unsafe { *outlen } as usize;
    if dk_len == 0 || dk_len > 1024 * 1024 {
        return CRYPT_ERROR;
    }
    let iterations = if iteration_count <= 0 {
        1
    } else {
        iteration_count as u32
    };
    let dk = pbkdf2_hmac(alg, pass, salt_slice, iterations, dk_len);
    unsafe {
        std::ptr::copy_nonoverlapping(dk.as_ptr(), out, dk_len);
        *outlen = dk_len as c_ulong;
    }
    CRYPT_OK
}

/// # Safety
/// `cbc` must point to writable `SymmetricCbc` storage; `IV` and `key` are
/// readable for 16 / `keylen` bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cbc_start(
    cipher: c_int,
    iv: *const u8,
    key: *const u8,
    keylen: c_int,
    _num_rounds: c_int,
    cbc: *mut SymmetricCbc,
) -> c_int {
    if cbc.is_null() || iv.is_null() || key.is_null() {
        return CRYPT_ERROR;
    }
    if cipher != 0 || keylen != 32 {
        // SQLCipher always uses AES-256 ("rijndael" with a 32-byte key).
        return CRYPT_ERROR;
    }
    let state = unsafe { &mut *cbc };
    state.cipher_idx = cipher;
    state.key_len = keylen;
    unsafe {
        std::ptr::copy_nonoverlapping(key, state.key.as_mut_ptr(), 32);
        std::ptr::copy_nonoverlapping(iv, state.iv.as_mut_ptr(), 16);
    }
    CRYPT_OK
}

/// # Safety
/// `cbc` must be initialized by `cbc_start`; `in`/`out` are valid for `len`
/// bytes (a multiple of 16); they may alias.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cbc_encrypt(
    in_: *const u8,
    out: *mut u8,
    len: c_ulong,
    cbc: *mut SymmetricCbc,
) -> c_int {
    cbc_crypt(in_, out, len, cbc, true)
}

/// # Safety
/// `cbc` must be initialized by `cbc_start`; `in`/`out` are valid for `len`
/// bytes (a multiple of 16); they may alias.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cbc_decrypt(
    in_: *const u8,
    out: *mut u8,
    len: c_ulong,
    cbc: *mut SymmetricCbc,
) -> c_int {
    cbc_crypt(in_, out, len, cbc, false)
}

fn cbc_crypt(
    in_: *const u8,
    out: *mut u8,
    len: c_ulong,
    cbc: *mut SymmetricCbc,
    encrypt: bool,
) -> c_int {
    if cbc.is_null() || in_.is_null() || out.is_null() {
        return CRYPT_ERROR;
    }
    let len = len as usize;
    if len == 0 || !len.is_multiple_of(16) {
        return CRYPT_ERROR;
    }
    let state = unsafe { &mut *cbc };
    if state.key_len != 32 {
        return CRYPT_ERROR;
    }
    let mut key = [0u8; 32];
    key.copy_from_slice(&state.key[..32]);
    let mut iv = state.iv;
    let input = unsafe { std::slice::from_raw_parts(in_, len) };
    let output = unsafe { std::slice::from_raw_parts_mut(out, len) };
    // `ptr::copy` (used by copy_from_slice) has memmove semantics, so aliased
    // in/out buffers are handled correctly.
    if !std::ptr::eq(in_, out) {
        output.copy_from_slice(input);
    }
    if encrypt {
        aes256_cbc_encrypt_into(&key, &mut iv, output);
    } else {
        aes256_cbc_decrypt_into(&key, &mut iv, output);
    }
    state.iv = iv;
    zeroize_bytes(&mut key);
    CRYPT_OK
}

/// # Safety
/// `cbc` must point to writable `SymmetricCbc` storage.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn cbc_done(cbc: *mut SymmetricCbc) -> c_int {
    if cbc.is_null() {
        return CRYPT_ERROR;
    }
    let state = unsafe { &mut *cbc };
    zeroize_bytes(&mut state.key);
    zeroize_bytes(&mut state.iv);
    state.key_len = 0;
    CRYPT_OK
}
