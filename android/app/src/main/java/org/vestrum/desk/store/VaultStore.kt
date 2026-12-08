package org.vestrum.desk.store

import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.Closeable
import java.util.Base64

/**
 * Kotlin wrapper over the encrypted SQLCipher [NativeStore] through the Rust
 * C-ABI bridge (libvestrumstore.so → libvestrum_core.a; C header
 * core/include/vestrum_store.h; Rust dispatch core/src/store/bridge.rs).
 *
 * Key flow (VADR-002 / VADR-005 / VADR-013): [VaultKeyManager] wraps a random
 * 32-byte DEK with an Android Keystore AES/GCM KEK (StrongBox preferred, TEE
 * fallback) and persists only the wrapped ciphertext. [openWithKeyManager]
 * unwraps the DEK, passes it to `vestrum_store_open_raw_key`, and zeroes the
 * ByteArray in a `finally` block.
 *
 * Every call is one JSON envelope — `{"ok":true,"data":...}` or
 * `{"ok":false,"error":{"kind":"auth|invalid_input|parse|sql|io",...}}` —
 * surfaced here as [VaultStoreException] with the structured kind. The native
 * side never panics across JNI and never returns raw pointers as handles:
 * stores are opaque u64 handles, so double-close / unknown-handle misuse fails
 * closed instead of crashing.
 *
 * Staged integration: MainActivity and the WebView desk are untouched; this
 * class is compiled and packaged but not yet called from the UI.
 */
class VaultStore(val dbPath: String) : Closeable {

    /** Structured bridge error (envelope `error.kind` + `error.message`). */
    class VaultStoreException(val kind: String, message: String) :
        Exception("$kind: $message")

    private var handle: Long = 0
    private var isOpen = false

    /** Schema version reported by the open envelope ("" when unknown). */
    var schemaVersion: String = ""
        private set

    init {
        loadNativeLibrary()
    }

    // --- lifecycle -----------------------------------------------------------

    /**
     * Opens (creating if necessary) the encrypted store at [dbPath] with the
     * raw 32-byte DEK. The key array is zeroed before this returns; the
     * caller's copy must be zeroed too. Throws [VaultStoreException] with
     * kind `auth` on a wrong key (fail closed).
     */
    @Synchronized
    fun open(dek: ByteArray): Long {
        checkNative()
        require(dek.size == 32) { "DEK must be 32 bytes, got ${dek.size}" }
        val key = dek.copyOf()
        try {
            val env = callEnvelope(nativeOpenRawKey(dbPath, key))
            val data = requireOk(env).getJSONObject("data")
            handle = data.getLong("handle")
            schemaVersion = data.optString("schema_version", "")
            isOpen = true
            Log.i(TAG, "vault store opened (handle=$handle, schema=${data.optString("schema_version")})")
            return handle
        } finally {
            key.fill(0)
        }
    }

    /** Convenience: unwrap the DEK from [keys], open, and zero the DEK. */
    @Synchronized
    fun openWithKeyManager(keys: VaultKeyManager): Long {
        val dek = keys.unwrapDek()
        try {
            return open(dek)
        } finally {
            dek.fill(0)
        }
    }

    /** Closes the store if open. Double close is safe (no-op). */
    @Synchronized
    override fun close() {
        if (isOpen) {
            val env = callEnvelope(nativeClose(handle))
            if (!env.optBoolean("ok", false)) {
                Log.w(TAG, "close reported: ${env.optJSONObject("error")}")
            }
            handle = 0
            isOpen = false
        }
    }

    // --- generic op call ------------------------------------------------------

    /**
     * Runs one op (`{"op": name, ...params}`) and returns the envelope's
     * `data` payload (JSONObject / JSONArray / scalar). Throws
     * [VaultStoreException] on `{"ok":false,...}`.
     */
    @Synchronized
    fun call(handle: Long, op: String, params: JSONObject = JSONObject()): Any {
        // The bridge expects the op params flat next to "op"; merge them in.
        val flat = JSONObject().put("op", op)
        for (name in params.keys()) flat.put(name, params.get(name))
        return callData(handle, flat.toString())
    }

    /** Runs a raw op JSON document and returns the parsed `data` payload. */
    @Synchronized
    fun callData(handle: Long, opJson: String): Any {
        val env = callEnvelope(nativeCall(handle, opJson))
        return requireOk(env).get("data")
    }

    /** Runs a raw op JSON document and returns the full envelope JSONObject. */
    @Synchronized
    fun callEnvelopeJson(handle: Long, opJson: String): JSONObject =
        callEnvelope(nativeCall(handle, opJson))

    // --- typed helpers ---------------------------------------------------------

    @Synchronized
    fun ingestEml(handle: Long, accountId: String, externalId: String, rawEml: ByteArray, reviewed: Boolean): JSONObject =
        call(handle, "ingest_eml", JSONObject()
            .put("account_id", accountId)
            .put("external_id", externalId)
            .put("raw_eml_base64", Base64.getEncoder().encodeToString(rawEml))
            .put("reviewed", reviewed)) as JSONObject

    @Synchronized
    fun setReviewed(handle: Long, occurrenceId: String, reviewed: Boolean): Boolean =
        (call(handle, "set_reviewed", JSONObject()
            .put("occurrence_id", occurrenceId)
            .put("reviewed", reviewed)) as JSONObject).getBoolean("updated")

    @Synchronized
    fun deleteOccurrence(handle: Long, occurrenceId: String): JSONObject =
        call(handle, "delete_occurrence", JSONObject().put("occurrence_id", occurrenceId)) as JSONObject

    @Synchronized
    fun listOccurrences(handle: Long, accountId: String): JSONArray =
        call(handle, "list_occurrences", JSONObject().put("account_id", accountId)) as JSONArray

    /**
     * Exports every non-deleted occurrence of [accountId] with its exact raw
     * message bytes (base64) and review flag, as a JSON array of
     * `{occurrence_id, external_id, reviewed, raw_eml_base64}` ordered by
     * `created_at, occurrence_id`. Deleted occurrences are never returned.
     */
    @Synchronized
    fun exportAccountRawEmls(handle: Long, accountId: String): JSONArray =
        call(handle, "export_account_raw_emls", JSONObject().put("account_id", accountId)) as JSONArray

    /**
     * Permanently deletes everything belonging to [accountId] in one atomic
     * transaction (occurrences, FTS rows, embeddings, embedding jobs,
     * corrections, orphan blobs) and returns the number of removed
     * occurrence rows.
     */
    @Synchronized
    fun clearAccount(handle: Long, accountId: String): Int =
        (call(handle, "clear_account", JSONObject().put("account_id", accountId)) as JSONObject)
            .getInt("removed")

    @Synchronized
    fun searchPassages(handle: Long, accountId: String, query: String, limit: Int = 0): JSONArray =
        call(handle, "search_passages", JSONObject()
            .put("account_id", accountId)
            .put("query", query)
            .put("limit", limit)) as JSONArray

    @Synchronized
    fun putEmbedding(
        handle: Long, occurrenceId: String, chunkIndex: Int, encoderId: String,
        spanStart: Int, spanEnd: Int, vector: FloatArray,
    ): Boolean {
        val arr = JSONArray()
        for (v in vector) arr.put(v.toDouble())
        return (call(handle, "put_embedding", JSONObject()
            .put("occurrence_id", occurrenceId)
            .put("chunk_index", chunkIndex)
            .put("encoder_id", encoderId)
            .put("span_start", spanStart)
            .put("span_end", spanEnd)
            .put("vector", arr)) as JSONObject).getBoolean("stored")
    }

    @Synchronized
    fun pendingEmbeddingJobs(handle: Long, encoderId: String, limit: Int = 0): JSONArray =
        call(handle, "pending_embedding_jobs", JSONObject()
            .put("encoder_id", encoderId)
            .put("limit", limit)) as JSONArray

    @Synchronized
    fun searchHybrid(
        handle: Long, accountId: String, query: String, encoderId: String,
        queryVec: FloatArray? = null, limit: Int = 0,
    ): JSONArray {
        val p = JSONObject()
            .put("account_id", accountId)
            .put("query", query)
            .put("encoder_id", encoderId)
            .put("limit", limit)
        if (queryVec != null) {
            val arr = JSONArray()
            for (v in queryVec) arr.put(v.toDouble())
            p.put("query_vec", arr)
        }
        return call(handle, "search_hybrid", p) as JSONArray
    }

    @Synchronized
    fun resolveLocator(handle: Long, occurrenceId: String, locator: JSONObject): JSONObject =
        call(handle, "resolve_locator", JSONObject()
            .put("occurrence_id", occurrenceId)
            .put("locator", locator)) as JSONObject

    @Synchronized
    fun addCorrection(handle: Long, occurrenceId: String, field: String, correctedValue: String, note: String? = null): JSONObject {
        val p = JSONObject()
            .put("occurrence_id", occurrenceId)
            .put("field", field)
            .put("corrected_value", correctedValue)
        if (note != null) p.put("note", note)
        return call(handle, "add_correction", p) as JSONObject
    }

    @Synchronized
    fun correctionsFor(handle: Long, occurrenceId: String): JSONArray =
        call(handle, "corrections_for", JSONObject().put("occurrence_id", occurrenceId)) as JSONArray

    @Synchronized
    fun rebuildDerived(handle: Long): JSONObject =
        call(handle, "rebuild_derived", JSONObject()) as JSONObject

    @Synchronized
    fun counts(handle: Long): JSONObject = call(handle, "counts", JSONObject()) as JSONObject

    // --- internals -------------------------------------------------------------

    private fun requireOk(env: JSONObject): JSONObject {
        if (env.optBoolean("ok", false)) return env
        val err = env.optJSONObject("error")
        val kind = err?.optString("kind", "io") ?: "io"
        val message = err?.optString("message", "unknown error") ?: "unknown error"
        throw VaultStoreException(kind, message)
    }

    /** Calls a native entry point that returns an envelope pointer, converts
     *  and frees it, and parses it. */
    private fun callEnvelope(ptr: Long): JSONObject {
        if (ptr == 0L) throw VaultStoreException("io", "native bridge returned null")
        try {
            val json = nativePtrToString(ptr)
                ?: throw VaultStoreException("io", "native envelope was null")
            return JSONObject(json)
        } finally {
            nativeFreeString(ptr)
        }
    }

    private fun checkNative() {
        if (!nativeAvailable()) {
            throw VaultStoreException("io", "libvestrumstore.so not loaded: $nativeLoadError")
        }
    }

    // --- native ----------------------------------------------------------------

    private external fun nativeOpenRawKey(path: String, key: ByteArray): Long
    private external fun nativeCall(handle: Long, opJson: String): Long
    private external fun nativeClose(handle: Long): Long
    private external fun nativePtrToString(ptr: Long): String?
    private external fun nativeFreeString(ptr: Long)

    companion object {
        private const val TAG = "vestrum-vault"
        private const val LIB = "vestrumstore"

        @Volatile
        private var nativeAvailable = false
        @Volatile
        private var nativeLoadError: String? = null

        @JvmStatic
        @Synchronized
        fun nativeAvailable(): Boolean = loadNativeLibrary()

        private fun loadNativeLibrary(): Boolean {
            if (nativeAvailable) return true
            return try {
                System.loadLibrary(LIB)
                nativeAvailable = true
                true
            } catch (t: Throwable) {
                nativeLoadError = t.message ?: t.toString()
                Log.w(TAG, "libvestrumstore.so unavailable (run `npm run android:store` first): $nativeLoadError")
                false
            }
        }
    }
}
