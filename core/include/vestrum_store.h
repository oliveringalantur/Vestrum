/*
 * vestrum_store.h — C-ABI bridge over the encrypted SQLCipher NativeStore
 * (VADR-002 / VADR-005 / VADR-013). Consumed by the Android JNI shim
 * (android/app/src/main/cpp/vestrum_store_jni.cpp) and any other native host.
 *
 * Threading: all functions are thread-safe. A store is represented by an
 * opaque u64 handle obtained from vestrum_store_open_raw_key; handles are
 * never raw pointers, so invalid/double-closed handles fail closed instead of
 * causing use-after-free.
 *
 * Memory: every function returning char* hands ownership of a heap string to
 * the caller; release it exactly once with vestrum_store_free_string.
 *
 * Envelopes: every call returns one canonical JSON envelope —
 *   {"ok":true,"data":...}
 *   {"ok":false,"error":{"kind":"auth|invalid_input|parse|sql|io","message":"..."}}
 * Error strings never contain message plaintext or key material, and no panic
 * ever crosses this boundary.
 *
 * Ops for vestrum_store_call (op document = {"op": name, ...params}; every
 * params object is strictly validated — unknown fields are rejected):
 *   ingest_eml            {account_id, external_id, raw_eml_base64, reviewed}
 *                         -> IngestOutcome
 *   set_reviewed          {occurrence_id, reviewed}          -> {"updated": bool}
 *   delete_occurrence     {occurrence_id}                    -> DeleteOutcome
 *   list_occurrences      {account_id}                       -> [OccurrenceInfo]
 *   search_passages       {account_id, query, limit?}        -> [SearchPassage]
 *   put_embedding         {occurrence_id, chunk_index, encoder_id,
 *                          span_start, span_end, vector}    -> {"stored": true}
 *   enqueue_embedding_job {occurrence_id, encoder_id}        -> {"enqueued": bool}
 *   pending_embedding_jobs{encoder_id, limit?}               -> [EmbeddingJob]
 *   search_hybrid         {account_id, query, encoder_id,
 *                          query_vec? (array of f32|null), limit?}
 *                                                             -> [HybridHit]
 *   resolve_locator       {occurrence_id, locator}           -> Resolved
 *   add_correction        {occurrence_id, field, corrected_value, note?}
 *                                                             -> Correction
 *   corrections_for       {occurrence_id}                    -> [Correction]
 *   rebuild_derived       {}                                 -> RebuildStats
 *   counts                {}                                 -> Counts
 * (limit == 0 selects the store's default bound.)
 */
#ifndef VESTRUM_STORE_H
#define VESTRUM_STORE_H

#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Bridge ABI version (bump on any signature change). */
#define VESTRUM_STORE_ABI_VERSION 1u

uint32_t vestrum_store_abi_version(void);

/*
 * Open (creating if necessary) the encrypted store at `path` with a raw
 * 32-byte key (on Android: the DEK unwrapped from the Android Keystore).
 * The key is copied internally and the copy is zeroed before return; the
 * caller should zero its own buffer as well.
 *
 * Returns a heap JSON envelope string, or NULL only on OOM:
 *   success: {"ok":true,"data":{"handle":N,"schema_version":"2"}}
 *   failure: {"ok":false,"error":{"kind":"auth"|"invalid_input"|...,"message":"..."}}
 * A wrong key on an existing database fails closed with kind "auth".
 * `key_len` must be exactly 32.
 */
char *vestrum_store_open_raw_key(const char *path,
                                 const uint8_t *key,
                                 size_t key_len);

/*
 * Run one op JSON document against an open handle (see the op list above).
 * Returns a heap JSON envelope string (never NULL except on OOM).
 */
char *vestrum_store_call(uint64_t handle, const char *op_json);

/*
 * Close a handle and drop the store. Unknown or already-closed handles return
 * {"ok":false,"error":{"kind":"invalid_input",...}} — never a crash.
 * Returns a heap JSON envelope string.
 */
char *vestrum_store_close(uint64_t handle);

/*
 * Free a string previously returned by this library. NULL is a no-op.
 * Passing any other pointer is undefined behavior.
 */
void vestrum_store_free_string(char *s);

#ifdef __cplusplus
}
#endif

#endif /* VESTRUM_STORE_H */
