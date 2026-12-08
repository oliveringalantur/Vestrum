/*
 * Link smoke test for the aarch64-linux-android vestrum-core staticlib.
 * Compiled by scripts/build-android-store.mjs with the NDK clang exactly the
 * way android/app/src/main/cpp/CMakeLists.txt links libvestrumstore.so, then
 * checked for the exported FFI symbols and resolved SQLCipher/crypto symbols.
 */
#include <assert.h>
#include <stdint.h>
#include <stdio.h>
#include "vestrum_store.h"

int main(void) {
    assert(vestrum_store_abi_version() == VESTRUM_STORE_ABI_VERSION);
    uint8_t key[32];
    for (int i = 0; i < 32; i++) key[i] = (uint8_t)(i * 7 + 1);
    /* wrong key length must fail closed with a structured error envelope */
    char *bad = vestrum_store_open_raw_key("/nonexistent/smoke.db", key, 31);
    assert(bad != NULL);
    printf("%s\n", bad);
    vestrum_store_free_string(bad);
    vestrum_store_free_string(NULL); /* no-op, must not crash */
    return 0;
}
