// JNI shim over the Rust C-ABI store bridge (core/include/vestrum_store.h,
// VADR-002 / VADR-005 / VADR-013). Links the aarch64-linux-android staticlib
// libvestrum_core.a (staged by scripts/build-android-store.mjs into
// app/src/main/cpp/prebuilt/) into libvestrumstore.so.
//
// String convention: the native entry points return the bridge's heap char*
// as a jlong; Kotlin converts it with nativePtrToString(ptr) and then releases
// it with nativeFreeString(ptr) — the Rust side owns and frees the buffer, so
// no Java-side copy leaks. All envelopes are pure ASCII (the Rust bridge
// escapes non-ASCII as \uXXXX), which keeps NewStringUTF (modified UTF-8)
// safe.
#include <jni.h>

#include <cstdint>
#include <cstring>

#include "vestrum_store.h"

namespace {

constexpr const char *kVaultStoreClass = "org/vestrum/desk/store/VaultStore";

}  // namespace

extern "C" {

// Opens the encrypted store at `path` with the raw 32-byte DEK `key`.
// The Java byte array is zeroed before release; the caller (Kotlin) zeroes
// its own copy in a finally block as well.
JNIEXPORT jlong JNICALL Java_org_vestrum_desk_store_VaultStore_nativeOpenRawKey(
    JNIEnv *env, jobject /*thiz*/, jstring path, jbyteArray key) {
  const char *path_c = path != nullptr ? env->GetStringUTFChars(path, nullptr) : nullptr;
  jbyte *key_c = key != nullptr ? env->GetByteArrayElements(key, nullptr) : nullptr;
  const jsize key_len = key != nullptr ? env->GetArrayLength(key) : 0;
  char *out = vestrum_store_open_raw_key(
      path_c, reinterpret_cast<const uint8_t *>(key_c), static_cast<size_t>(key_len));
  if (key != nullptr) {
    if (key_c != nullptr) {
      std::memset(key_c, 0, static_cast<size_t>(key_len));
      env->ReleaseByteArrayElements(key, key_c, 0);  // copy the zeros back
    }
  }
  if (path != nullptr && path_c != nullptr) {
    env->ReleaseStringUTFChars(path, path_c);
  }
  return reinterpret_cast<jlong>(out);
}

// Runs one op JSON document against the handle; returns the envelope pointer.
JNIEXPORT jlong JNICALL Java_org_vestrum_desk_store_VaultStore_nativeCall(
    JNIEnv *env, jobject /*thiz*/, jlong handle, jstring op_json) {
  const char *op_c = op_json != nullptr ? env->GetStringUTFChars(op_json, nullptr) : nullptr;
  char *out = vestrum_store_call(static_cast<uint64_t>(handle), op_c);
  if (op_json != nullptr && op_c != nullptr) {
    env->ReleaseStringUTFChars(op_json, op_c);
  }
  return reinterpret_cast<jlong>(out);
}

// Closes the handle; returns the envelope pointer.
JNIEXPORT jlong JNICALL Java_org_vestrum_desk_store_VaultStore_nativeClose(
    JNIEnv * /*env*/, jobject /*thiz*/, jlong handle) {
  return reinterpret_cast<jlong>(vestrum_store_close(static_cast<uint64_t>(handle)));
}

// Converts a returned envelope pointer to a Java String (does NOT free).
JNIEXPORT jstring JNICALL Java_org_vestrum_desk_store_VaultStore_nativePtrToString(
    JNIEnv *env, jobject /*thiz*/, jlong ptr) {
  if (ptr == 0) return nullptr;
  return env->NewStringUTF(reinterpret_cast<const char *>(ptr));
}

// Frees a returned envelope pointer (no-op on 0).
JNIEXPORT void JNICALL Java_org_vestrum_desk_store_VaultStore_nativeFreeString(
    JNIEnv * /*env*/, jobject /*thiz*/, jlong ptr) {
  vestrum_store_free_string(reinterpret_cast<char *>(ptr));
}

}  // extern "C"
