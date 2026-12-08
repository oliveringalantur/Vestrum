#!/usr/bin/env node
// Cross-compiles vestrum-core (Rust) for aarch64-linux-android and stages the
// staticlib for the Android JNI shim (VADR-002 / VADR-005 / VADR-013).
//
// What this does, and why:
//  1. Locates the Android NDK and its llvm prebuilt toolchain (clang wrappers
//     per API level, llvm-ar, llvm-nm/objdump/readelf for verification).
//  2. Compiles a stub libcrypto.so. libsqlite3-sys's `bundled-sqlcipher`
//     build script unconditionally emits `dylib=crypto` on non-Apple targets
//     (its default SQLCipher crypto provider is OpenSSL, whose headers the
//     NDK does not ship). We compile the SQLCipher amalgamation with
//     -DSQLCIPHER_CRYPTO_LIBTOMCRYPT against core/android/ltc-shim (the real
//     primitives are implemented in Rust, core/src/store/ltc.rs), so no
//     OpenSSL symbol is ever referenced; the stub only satisfies the linker
//     search path and `-Wl,--as-needed` drops the DT_NEEDED again (verified
//     below: the produced .so must not NEED libcrypto).
//  3. cargo build --locked -p vestrum-core --lib --target aarch64-linux-android
//     --release with CC/AR/LINKER/CFLAGS/RUSTFLAGS pointing at the NDK.
//     core/Cargo.toml builds crate-type cdylib + rlib + staticlib, so this
//     yields libvestrum_core.so (self-contained jniLib candidate) and
//     libvestrum_core.a (linked into the JNI shim by CMake).
//  4. Verifies the artifacts: AArch64 ELF, no libcrypto NEEDED, the
//     vestrum_store_* FFI symbols and the Rust ltc crypto symbols exported,
//     no unresolved ltc/openssl symbols.
//  5. Link smoke test: compiles scripts/android-store-smoke.c against the
//     staticlib with the NDK clang (exactly what CMake does for
//     libvestrumstore.so).
//  6. Stages libvestrum_core.a into android/app/src/main/cpp/prebuilt/
//     (gitignored) where android/app/src/main/cpp/CMakeLists.txt picks it up
//     via -DVESTRUM_STORE_A=... (passed by android/app/build.gradle).
//
// Offline by construction: no network, no new crates (Cargo.lock untouched),
// all crates come from the local cargo cache.
import { spawnSync } from "node:child_process";
import {
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const log = (...a) => console.log("[build-android-store]", ...a);
const die = (msg) => {
  console.error("[build-android-store] ERROR:", msg);
  process.exit(1);
};

function run(cmd, args, opts = {}) {
  const r = spawnSync(cmd, args, {
    stdio: opts.inherit ? "inherit" : "pipe",
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    ...opts,
  });
  if (r.status !== 0) {
    if (r.stdout) process.stdout.write(r.stdout);
    if (r.stderr) process.stderr.write(r.stderr);
    die(`command failed (${r.status}): ${cmd} ${args.join(" ")}`);
  }
  return r.stdout ?? "";
}

// --- 1. NDK + toolchain discovery -------------------------------------------

function findNdk() {
  const candidates = [
    process.env.VESTRUM_ANDROID_NDK,
    process.env.ANDROID_NDK_HOME,
    process.env.ANDROID_NDK_ROOT,
  ].filter(Boolean);
  for (const c of candidates) if (existsSync(path.join(c, "toolchains"))) return c;
  const sdkRoots = [process.env.ANDROID_HOME, process.env.ANDROID_SDK_ROOT].filter(Boolean);
  for (const sdk of sdkRoots) {
    const ndkDir = path.join(sdk, "ndk");
    if (!existsSync(ndkDir)) continue;
    const versions = readdirSync(ndkDir)
      .filter((v) => /^\d+\.\d+\.\d+$/.test(v))
      .sort((a, b) => (a < b ? 1 : -1)); // newest first
    for (const v of versions) {
      const p = path.join(ndkDir, v);
      if (existsSync(path.join(p, "toolchains"))) return p;
    }
  }
  die(
    "Android NDK not found. Set ANDROID_HOME / ANDROID_SDK_ROOT / ANDROID_NDK_HOME " +
      "(expected $ANDROID_HOME/ndk/<version> with toolchains/llvm/prebuilt).",
  );
}

const ndk = findNdk();
const hostTag = process.platform === "darwin" ? "darwin-x86_64" : "linux-x86_64";
const llvm = path.join(ndk, "toolchains", "llvm", "prebuilt", hostTag, "bin");
if (!existsSync(llvm)) die(`NDK llvm prebuilt toolchain missing at ${llvm}`);

// API level = the app's minSdk (from android/app/build.gradle), so the
// compiled code never references symbols newer than the oldest supported OS.
const gradle = readFileSync(path.join(root, "android/app/build.gradle"), "utf8");
const minSdk = Number((gradle.match(/minSdk\s+(\d+)/) || [])[1] ?? "26");
const wrappers = readdirSync(llvm).filter((f) => /^aarch64-linux-android\d+-clang$/.test(f));
const apiLevels = wrappers.map((w) => Number(w.match(/android(\d+)-clang$/)[1])).sort((a, b) => a - b);
const api = apiLevels.find((a) => a >= minSdk) ?? apiLevels[apiLevels.length - 1];
const clang = path.join(llvm, `aarch64-linux-android${api}-clang`);
const clangxx = path.join(llvm, `aarch64-linux-android${api}-clang++`);
const ar = path.join(llvm, "llvm-ar");
const nm = path.join(llvm, "llvm-nm");
const objdump = path.join(llvm, "llvm-objdump");
const readelf = path.join(llvm, "llvm-readelf");
for (const t of [clang, ar, nm, objdump, readelf])
  if (!existsSync(t)) die(`missing NDK tool ${t}`);
log(`NDK ${ndk} (API level ${api}, minSdk ${minSdk})`);

// --- 2. stub libcrypto.so (see header comment) -------------------------------

const work = path.join(root, "target", "android-store");
const stubDir = path.join(work, "stub");
mkdirSync(stubDir, { recursive: true });
const stubC = path.join(stubDir, "libcrypto_stub.c");
const stubSo = path.join(stubDir, "libcrypto.so");
writeFileSync(stubC, "void __vestrum_libcrypto_stub(void){}\n");
if (!existsSync(stubSo)) {
  run(clang, ["-shared", "-fPIC", "-o", stubSo, stubC]);
}
log(`stub libcrypto.so built at ${path.relative(root, stubSo)} (satisfies -lcrypto; --as-needed drops it)`);

// --- 3. cargo cross-build ----------------------------------------------------

const shimInclude = path.join(root, "core", "android", "ltc-shim", "include");
const env = {
  ...process.env,
  CC_aarch64_linux_android: clang,
  AR_aarch64_linux_android: ar,
  CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER: clang,
  // Compile the SQLCipher amalgamation against the Rust-implemented
  // libtomcrypt shim (core/src/store/ltc.rs + core/android/ltc-shim).
  CFLAGS_aarch64_linux_android: `-DSQLCIPHER_CRYPTO_LIBTOMCRYPT -I${shimInclude}`,
  // -L stub (libcrypto), --as-needed (drop the unused DT_NEEDED), 16 KiB
  // max-page-size (loadable on 4 KiB- and 16 KiB-page devices alike).
  CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS: [
    `-L ${stubDir}`,
    "-C link-arg=-Wl,--as-needed",
    "-C link-arg=-Wl,-z,max-page-size=16384",
  ].join(" "),
};
log("cargo build --locked -p vestrum-core --lib --target aarch64-linux-android --release");
run("cargo", ["build", "--locked", "-p", "vestrum-core", "--lib", "--target", "aarch64-linux-android", "--release"], {
  cwd: root,
  env,
  inherit: true,
});

const outDir = path.join(root, "target", "aarch64-linux-android", "release");
const staticlib = path.join(outDir, "libvestrum_core.a");
const cdylib = path.join(outDir, "libvestrum_core.so");
const rlib = path.join(outDir, "libvestrum_core.rlib");
for (const f of [staticlib, cdylib, rlib]) if (!existsSync(f)) die(`expected artifact missing: ${f}`);

// --- 4. verify artifacts ------------------------------------------------------

const mb = (f) => (statSync(f).size / 1048576).toFixed(2);
const header = run(readelf, ["-h", cdylib]);
if (!/Machine:\s+AArch64/.test(header)) die(`cdylib is not AArch64:\n${header}`);
const needed = run(objdump, ["-p", cdylib]).split("\n").filter((l) => l.includes("NEEDED")).map((l) => l.trim());
if (needed.some((l) => l.includes("libcrypto"))) die(`cdylib must not NEED libcrypto: ${needed.join(", ")}`);
const defined = run(nm, ["-D", "--defined-only", cdylib]);
for (const sym of [
  "vestrum_store_open_raw_key",
  "vestrum_store_call",
  "vestrum_store_close",
  "vestrum_store_free_string",
  "vestrum_store_abi_version",
  // Rust-implemented SQLCipher crypto provider symbols:
  "cbc_start",
  "cbc_encrypt",
  "cbc_decrypt",
  "hmac_init",
  "hmac_process",
  "hmac_done",
  "pkcs_5_alg2",
  "fortuna_read",
  "hash_descriptor",
  "cipher_descriptor",
]) {
  if (!new RegExp(`\\b${sym}\\b`).test(defined)) die(`cdylib does not export ${sym}`);
}
const undefined = run(nm, ["-D", "--undefined-only", cdylib]);
// Word-boundary patterns so e.g. bionic's __register_atfork does not match.
const forbidden = [/\bcbc_/, /\bfortuna_/, /\bpkcs_5/, /\bhmac_/, /\bfind_hash/, /\bfind_cipher/, /\bregister_prng/, /\bregister_cipher/, /\bregister_hash/, /\bEVP_/, /\bPKCS5/];
const leaked = undefined.split("\n").filter((l) => forbidden.some((re) => re.test(l)));
if (leaked.length) die(`unresolved crypto symbols in cdylib: ${leaked.join(" | ")}`);
log(`cdylib ${mb(cdylib)} MiB, AArch64, NEEDED: ${needed.join(", ")}`);
log(`staticlib ${mb(staticlib)} MiB, rlib ${mb(rlib)} MiB; FFI + ltc crypto symbols exported, no libcrypto`);

// --- 5. link smoke test against the staticlib --------------------------------

const smokeDir = path.join(work, "smoke");
mkdirSync(smokeDir, { recursive: true });
const smokeSo = path.join(smokeDir, "libsmoke.so");
run(clang, [
  "-O2",
  `-I${path.join(root, "core", "include")}`,
  path.join(root, "scripts", "android-store-smoke.c"),
  staticlib,
  "-shared",
  "-fPIC",
  "-o",
  smokeSo,
  "-Wl,-z,max-page-size=16384",
  "-landroid",
  "-llog",
]);
const smokeDefined = run(nm, ["-D", "--defined-only", smokeSo]);
for (const sym of ["vestrum_store_open_raw_key", "vestrum_store_call", "sqlite3_open"]) {
  if (!new RegExp(`\\b${sym}\\b`).test(smokeDefined)) die(`smoke .so does not define ${sym}`);
}
const smokeUndef = run(nm, ["-D", "--undefined-only", smokeSo]);
const smokeLeaked = smokeUndef.split("\n").filter((l) => forbidden.some((re) => re.test(l)));
if (smokeLeaked.length) die(`smoke .so has unresolved crypto symbols: ${smokeLeaked.join(" | ")}`);
log(`link smoke test ok: ${path.relative(root, smokeSo)} (${mb(smokeSo)} MiB, sqlite + FFI + crypto all resolve)`);

// --- 6. stage the staticlib for the Android CMake JNI shim -------------------

const prebuilt = path.join(root, "android", "app", "src", "main", "cpp", "prebuilt");
mkdirSync(prebuilt, { recursive: true });
cpSync(staticlib, path.join(prebuilt, "libvestrum_core.a"));
log(`staged ${path.relative(root, path.join(prebuilt, "libvestrum_core.a"))} (gitignored; CMake links it via -DVESTRUM_STORE_A)`);

log("OK: aarch64-linux-android staticlib + cdylib built and verified.");
