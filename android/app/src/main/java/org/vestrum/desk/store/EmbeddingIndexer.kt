package org.vestrum.desk.store

import android.util.Log
import java.io.Closeable
import java.util.Collections
import java.util.concurrent.ConcurrentHashMap
import org.json.JSONArray
import org.json.JSONObject

/**
 * Background encrypted indexing worker (ING-598 / VADR-018): a single
 * low-priority daemon thread that drains the store's `pending_embedding_jobs`
 * queue for the active [EmbeddingRunner] encoder across ALL [accounts] (the
 * local user account AND the bundled archive account), on-device, inside the
 * SQLCipher vault.
 *
 * Per pass (bounded to [BATCH_OCCURRENCES] occurrences, cooperative cancellation
 * on [close]):
 *   `enqueue_missing_embeddings` → `pending_embedding_jobs` →
 *   `chunk_occurrence_text` → [EmbeddingRunner.embedDocumentsBatch] →
 *   `put_embedding` (one call per chunk, each its own store transaction).
 *
 * All store access goes through raw `store.call(handle, op, params)` —
 * deliberately **not** through new typed helpers on [VaultStore], which a
 * sibling worker owns in parallel. The two ops used here
 * (`chunk_occurrence_text`, `enqueue_missing_embeddings`) are exposed by the
 * Rust bridge (`core/src/store/bridge.rs`); thin wrappers live in this file's
 * companion ([chunkOccurrenceText], [enqueueMissingEmbeddings]).
 *
 * Eligibility is enforced Rust-side and fails closed: only reviewed,
 * non-deleted occurrences are ever chunked or queued, unreviewed mail is never
 * embedded, and every stored span verifies verbatim against the live blob
 * body. Vectors land in `occurrence_embeddings` inside the same SQLCipher
 * database, so they are AES-256-encrypted at rest with the mail.
 *
 * Fail-safe by construction: when no pinned model is staged/loaded
 * ([EmbeddingRunner.encoderId] == null) the worker idles and [statusJson]
 * reports `available: false`; every store/model call is wrapped and never
 * throws; per-occurrence failures are counted in memory and skipped after
 * [MAX_ATTEMPTS] so one poison mail can never wedge the queue.
 */
class EmbeddingIndexer(
    private val store: VaultStore,
    private val handle: Long,
    private val runner: EmbeddingRunner,
    private val accounts: List<String>,
) : Closeable {

    private val threadLock = Any()
    private var worker: Thread? = null
    @Volatile
    private var running = false

    @Volatile
    private var indexedCount = 0

    @Volatile
    private var lastError: String? = null

    /** In-memory per-occurrence failure counts (bounded retries). */
    private val failureCounts = ConcurrentHashMap<String, Int>()

    /** Occurrences whose body chunked to zero chunks (nothing to embed). */
    private val emptyBodies = Collections.synchronizedSet(HashSet<String>())

    /** Start the daemon worker thread (idempotent). Never throws. */
    fun start() {
        synchronized(threadLock) {
            if (worker != null) return
            running = true
            val t = Thread({ loop() }, "vestrum-embedding-indexer")
            t.isDaemon = true
            t.priority = Thread.MIN_PRIORITY
            worker = t
            t.start()
            Log.i(TAG, "embedding indexer started (accounts=$accounts)")
        }
    }

    /**
     * Run one bounded drain pass synchronously. Returns true when at least one
     * occurrence was fully indexed. Never throws.
     */
    fun drainOnce(): Boolean {
        val encoder = runner.encoderId
        if (encoder == null || !runner.isReady) return false
        // Arm the queue for EVERY drained account (local-owner user imports
        // and the bundled archive account alike); the pending-jobs query below
        // is per-encoder, so one drain pass covers all accounts' jobs.
        for (accountId in accounts) {
            enqueueMissingEmbeddings(store, handle, accountId, encoder)
        }
        val jobs = try {
            store.call(
                handle,
                "pending_embedding_jobs",
                JSONObject()
                    .put("encoder_id", encoder)
                    .put("limit", BATCH_OCCURRENCES),
            ) as JSONArray
        } catch (t: Throwable) {
            lastError = t.message ?: t.toString()
            Log.w(TAG, "pending_embedding_jobs failed: $lastError")
            return false
        }
        var progress = false
        val n = minOf(jobs.length(), BATCH_OCCURRENCES)
        for (i in 0 until n) {
            if (!running && worker != null) break
            val job = jobs.optJSONObject(i) ?: continue
            if (processJob(job, encoder)) progress = true
        }
        return progress
    }

    /**
     * Clean telemetry snapshot:
     * `{available, encoderId, backend, indexedCount, pendingCount, lastError}`.
     * `pendingCount` probes up to [PENDING_PROBE_LIMIT] jobs (-1 on error).
     * Never throws.
     */
    fun statusJson(): String {
        val encoder = runner.encoderId
        val out = JSONObject()
        out.put("available", encoder != null && runner.isReady)
        if (encoder != null) out.put("encoderId", encoder) else out.put("encoderId", JSONObject.NULL)
        out.put("backend", runner.backendName)
        out.put("indexedCount", indexedCount)
        out.put("pendingCount", pendingCount())
        val err = lastError
        if (err != null) out.put("lastError", err) else out.put("lastError", JSONObject.NULL)
        return out.toString()
    }

    /** Stop the worker (cooperative cancellation) and wait briefly. Never throws. */
    override fun close() {
        val t = synchronized(threadLock) {
            running = false
            val w = worker
            worker = null
            w
        }
        try {
            t?.interrupt()
            t?.join(2000)
        } catch (_: InterruptedException) {
            Thread.currentThread().interrupt()
        }
        Log.i(TAG, "embedding indexer stopped (indexed=$indexedCount)")
    }

    // --- internals -----------------------------------------------------------

    private fun loop() {
        while (running) {
            var progress = false
            var failed = false
            try {
                progress = drainOnce()
            } catch (t: Throwable) {
                failed = true
                if (running) {
                    lastError = t.message ?: t.toString()
                    Log.w(TAG, "drain pass failed: $lastError")
                }
            }
            try {
                Thread.sleep(
                    if (failed) ERROR_SLEEP_MS
                    else if (progress) YIELD_SLEEP_MS
                    else IDLE_SLEEP_MS
                )
            } catch (_: InterruptedException) {
                // close() interrupted us; the running flag ends the loop.
            }
        }
    }

    private fun pendingCount(): Int {
        val encoder = runner.encoderId ?: return 0
        return try {
            (
                store.call(
                    handle,
                    "pending_embedding_jobs",
                    JSONObject()
                        .put("encoder_id", encoder)
                        .put("limit", PENDING_PROBE_LIMIT),
                ) as JSONArray
                ).length()
        } catch (t: Throwable) {
            -1
        }
    }

    /**
     * Index one pending job all-or-nothing: chunk → batch-embed → store every
     * chunk. Returns true when the occurrence is fully stored (or had an empty
     * body), false on any failure (counted toward [MAX_ATTEMPTS]).
     */
    private fun processJob(job: JSONObject, encoder: String): Boolean {
        val occId = job.optString("occurrence_id")
        if (occId.isEmpty()) return false
        if (emptyBodies.contains(occId)) return false
        if ((failureCounts[occId] ?: 0) >= MAX_ATTEMPTS) return false
        val chunksJson = chunkOccurrenceText(store, handle, occId)
        if (chunksJson == null) {
            recordFailure(occId, "chunk_occurrence_text failed (unreviewed/deleted/unknown?)")
            return false
        }
        val subject = chunksJson.optString("subject", "")
        val chunks = chunksJson.optJSONArray("chunks") ?: JSONArray()
        if (chunks.length() == 0) {
            // Empty body: nothing to embed; remember so the queue can drain.
            emptyBodies.add(occId)
            return true
        }
        val texts = (0 until chunks.length()).map { chunks.getJSONObject(it).getString("text") }
        val vectors = runner.embedDocumentsBatch(subject, texts)
        if (vectors.size != chunks.length()) {
            recordFailure(occId, "embed batch size mismatch (${vectors.size}/${chunks.length()})")
            return false
        }
        // All-or-nothing: only store when every chunk encoded successfully, so
        // a partial failure never leaves a half-embedded occurrence that the
        // queue would then consider up-to-date.
        for (v in vectors) {
            if (v == null) {
                recordFailure(occId, "a chunk failed to encode")
                return false
            }
        }
        for (i in 0 until chunks.length()) {
            val c = chunks.getJSONObject(i)
            val vector = vectors[i]!!
            val ok = putEmbedding(
                occId,
                c.getInt("chunk_index"),
                encoder,
                c.getInt("span_start"),
                c.getInt("span_end"),
                vector,
            )
            if (!ok) {
                recordFailure(occId, "put_embedding rejected chunk $i")
                return false
            }
        }
        indexedCount++
        failureCounts.remove(occId)
        return true
    }

    private fun putEmbedding(
        occurrenceId: String,
        chunkIndex: Int,
        encoderId: String,
        spanStart: Int,
        spanEnd: Int,
        vector: FloatArray,
    ): Boolean {
        val arr = JSONArray()
        for (v in vector) arr.put(v.toDouble())
        val out = try {
            store.call(
                handle,
                "put_embedding",
                JSONObject()
                    .put("occurrence_id", occurrenceId)
                    .put("chunk_index", chunkIndex)
                    .put("encoder_id", encoderId)
                    .put("span_start", spanStart)
                    .put("span_end", spanEnd)
                    .put("vector", arr),
            ) as? JSONObject
        } catch (t: Throwable) {
            Log.w(TAG, "put_embedding failed: ${t.message}")
            null
        }
        return out?.optBoolean("stored", false) == true
    }

    private fun recordFailure(occId: String, message: String) {
        failureCounts.merge(occId, 1, Int::plus)
        val msg = "$occId: $message"
        lastError = msg
        Log.w(TAG, msg)
    }

    companion object {
        private const val TAG = "vestrum-embedding-indexer"

        /** Occurrences processed per drain pass. */
        const val BATCH_OCCURRENCES = 8

        /** Idle sleep when a pass made no progress. */
        const val IDLE_SLEEP_MS = 5_000L

        /** Short yield after a productive pass. */
        const val YIELD_SLEEP_MS = 250L

        /** Longer sleep after a failed pass. */
        const val ERROR_SLEEP_MS = 15_000L

        /** In-memory retry cap per occurrence before it is skipped. */
        const val MAX_ATTEMPTS = 3

        /** Upper bound for the pendingCount probe (matches the store's cap). */
        const val PENDING_PROBE_LIMIT = 4096

        /**
         * Typed wrapper for the `chunk_occurrence_text` bridge op (Rust:
         * `core/src/store/vectors.rs` `NativeStore::chunk_occurrence_text`).
         * Returns the `{occurrence_id, subject, chunks[]}` payload, or null
         * on any error (unknown/deleted/unreviewed occurrence fails closed
         * Rust-side). Never throws.
         */
        fun chunkOccurrenceText(
            store: VaultStore,
            handle: Long,
            occurrenceId: String,
        ): JSONObject? {
            return try {
                store.call(
                    handle,
                    "chunk_occurrence_text",
                    JSONObject().put("occurrence_id", occurrenceId),
                ) as? JSONObject
            } catch (t: Throwable) {
                Log.w(TAG, "chunk_occurrence_text failed: ${t.message}")
                null
            }
        }

        /**
         * Typed wrapper for the `enqueue_missing_embeddings` bridge op (Rust:
         * `NativeStore::enqueue_missing_embeddings`). Returns the number of
         * newly enqueued pending jobs (`enqueued`), or -1 on error. Never
         * throws.
         */
        fun enqueueMissingEmbeddings(
            store: VaultStore,
            handle: Long,
            accountId: String,
            encoderId: String,
        ): Int {
            return try {
                (
                    store.call(
                        handle,
                        "enqueue_missing_embeddings",
                        JSONObject()
                            .put("account_id", accountId)
                            .put("encoder_id", encoderId),
                    ) as? JSONObject
                    )?.optInt("enqueued", 0) ?: 0
            } catch (t: Throwable) {
                Log.w(TAG, "enqueue_missing_embeddings failed: ${t.message}")
                -1
            }
        }
    }
}
