package org.vestrum.desk.store

import android.util.Log
import com.google.ai.edge.litertlm.Backend
import com.google.ai.edge.litertlm.EmbeddingEngine
import com.google.ai.edge.litertlm.EmbeddingEngineConfig
import com.google.ai.edge.litertlm.EmbeddingOptions
import com.google.ai.edge.litertlm.InputData
import java.io.File
import java.io.FileInputStream
import java.security.MessageDigest
import kotlin.math.abs
import kotlin.math.sqrt

/**
 * Thread-safe wrapper over the pinned official LiteRT-LM Android Kotlin API
 * (`com.google.ai.edge.litertlm:litertlm-android:0.20.1`, already depended —
 * zero new Gradle dependencies) running **EmbeddingGemma 2** on-device for the
 * encrypted vector index (ING-598 / VADR-018).
 *
 * Fail-safe by construction:
 * - [verifyAndLoad] checks the staged file's exact byte size and a streaming
 *   SHA-256 against [EmbeddingManifest] **before** the engine opens it — any
 *   digest mismatch fails closed and nothing is loaded.
 * - Backends are tried in order: `Backend.NPU(nativeLibraryDir)` (only for a
 *   manifest entry with an NPU target and a non-null native library dir),
 *   then `Backend.GPU()`, then `Backend.CPU(threadCount = 4)`.
 * - Every embed call is wrapped: it returns null instead of throwing when no
 *   pinned model is loaded, and every returned vector is validated (finite,
 *   non-zero, expected dim) and L2-normalized — re-normalized defensively when
 *   the engine's norm deviates from 1.0 by more than 1e-3.
 * - No network access of any kind: the model file is local and the engine is
 *   constructed only from local paths.
 *
 * All public methods are synchronized on [lock] (the engine handle is
 * swapped on reload/close), so a concurrent [close] can never race an embed.
 */
class EmbeddingRunner : AutoCloseable {

    private val lock = Any()
    private var engine: EmbeddingEngine? = null

    /** Backend that actually loaded ("none" when unavailable). */
    @Volatile
    var backendName: String = "none"
        private set

    /** Canonical encoder id of the loaded model ([EmbeddingManifest.encoderId]). */
    @Volatile
    var encoderId: String? = null
        private set

    /** Matryoshka output dimension of the loaded model. */
    @Volatile
    var outputDim: Int = 0
        private set

    /** Wall time of the successful [verifyAndLoad] in milliseconds (0 when not loaded). */
    @Volatile
    var loadMs: Long = 0
        private set

    /** True when a manifest-verified model is loaded and ready. */
    val isReady: Boolean
        get() = synchronized(lock) { engine?.isInitialized() == true }

    /**
     * Verify [modelFile] against [EmbeddingManifest] (exact byte size +
     * streaming SHA-256, fail closed on any mismatch) and load it through the
     * backend fallback chain NPU → GPU → CPU. Returns true when the engine is
     * initialized and [encoderId]/[backendName]/[outputDim]/[loadMs] are set.
     * Any failure (unknown file, digest mismatch, all backends failing,
     * malformed [outputDim]) returns false and leaves no engine loaded. Never
     * throws.
     */
    fun verifyAndLoad(
        modelFile: File,
        cacheDir: File,
        nativeLibraryDir: String?,
        outputDim: Int = EmbeddingManifest.DEFAULT_DIM,
    ): Boolean {
        synchronized(lock) {
            closeLocked()
            try {
                val entry = EmbeddingManifest.findByFileName(modelFile.name)
                if (entry == null) {
                    Log.w(TAG, "not a pinned EmbeddingGemma 2 file: ${modelFile.name}")
                    return false
                }
                if (outputDim <= 0 || outputDim > EmbeddingManifest.MAX_DIM) {
                    Log.w(TAG, "invalid outputDim $outputDim (cap ${EmbeddingManifest.MAX_DIM})")
                    return false
                }
                if (!verifyDigest(modelFile, entry)) return false
                cacheDir.mkdirs()
                val backends = buildList<Backend> {
                    if (entry.npuTarget != null && nativeLibraryDir != null) {
                        add(Backend.NPU(nativeLibraryDir))
                    }
                    add(Backend.GPU())
                    add(Backend.CPU(threadCount = 4))
                }
                val t0 = System.nanoTime()
                var last: Throwable? = null
                for (backend in backends) {
                    var candidate: EmbeddingEngine? = null
                    try {
                        val cfg = EmbeddingEngineConfig(
                            modelPath = modelFile.absolutePath,
                            backend = backend,
                            cacheDir = cacheDir.absolutePath,
                        )
                        val e = EmbeddingEngine(cfg)
                        candidate = e
                        e.initialize()
                        if (!e.isInitialized()) {
                            throw IllegalStateException("engine reported not initialized")
                        }
                        engine = e
                        backendName = backend.name
                        this.outputDim = outputDim
                        encoderId = EmbeddingManifest.encoderId(entry, outputDim)
                        loadMs = (System.nanoTime() - t0) / 1_000_000
                        Log.i(
                            TAG,
                            "EmbeddingGemma 2 loaded: ${entry.fileName} backend=${backend.name} " +
                                "dim=$outputDim encoderId=$encoderId loadMs=$loadMs",
                        )
                        return true
                    } catch (t: Throwable) {
                        last = t
                        Log.w(TAG, "embedding backend ${backend.name} failed: ${t.message}")
                        try {
                            candidate?.close()
                        } catch (_: Throwable) {
                        }
                    }
                }
                Log.w(TAG, "all embedding backends failed for ${entry.fileName}: ${last?.message}")
                return false
            } catch (t: Throwable) {
                Log.w(TAG, "verifyAndLoad failed fail-safe: ${t.message}")
                closeLocked()
                return false
            }
        }
    }

    /** Embed one search query with the official EmbeddingGemma 2 query prompt. Null on any failure. */
    fun embedQuery(query: String): FloatArray? =
        embedOne(EmbeddingManifest.formatQuery(query))

    /** Embed one document chunk with the official EmbeddingGemma 2 document prompt. Null on any failure. */
    fun embedDocument(subject: String, text: String): FloatArray? =
        embedOne(EmbeddingManifest.formatDocument(subject, text))

    /**
     * Embed a batch of document chunks (one `computeEmbeddingBatch` call), each
     * wrapped in the official document prompt. The returned list is parallel
     * to [chunks]; an element is null when that chunk failed to encode (or the
     * whole batch failed, in which case every element is null). Never throws.
     */
    fun embedDocumentsBatch(subject: String, chunks: List<String>): List<FloatArray?> {
        if (chunks.isEmpty()) return emptyList()
        val e = synchronized(lock) { engine } ?: return List(chunks.size) { null }
        return try {
            val options = embeddingOptions()
            val inputs = chunks.map { chunk ->
                listOf(InputData.Text(EmbeddingManifest.formatDocument(subject, chunk)))
            }
            val responses = synchronized(lock) { e.computeEmbeddingBatch(inputs, options) }
            if (responses.size != chunks.size) {
                Log.w(TAG, "batch size mismatch: ${responses.size} != ${chunks.size}")
                return List(chunks.size) { null }
            }
            responses.map { normalizeChecked(it.embedding) }
        } catch (t: Throwable) {
            Log.w(TAG, "embedDocumentsBatch failed fail-safe: ${t.message}")
            List(chunks.size) { null }
        }
    }

    /** Close the engine if loaded. Double close is a safe no-op. Never throws. */
    override fun close() {
        synchronized(lock) {
            closeLocked()
        }
    }

    // --- internals -----------------------------------------------------------

    private fun closeLocked() {
        try {
            engine?.close()
        } catch (t: Throwable) {
            Log.w(TAG, "engine close failed: ${t.message}")
        }
        engine = null
        backendName = "none"
        encoderId = null
        outputDim = 0
        loadMs = 0
    }

    private fun embeddingOptions(): EmbeddingOptions {
        val dim = outputDim
        return EmbeddingOptions(
            normalize = true,
            insertSpecialTokens = true,
            outputSize = if (dim > 0) dim else null,
        )
    }

    private fun embedOne(text: String): FloatArray? {
        val e = synchronized(lock) { engine } ?: return null
        return try {
            val options = embeddingOptions()
            val response = synchronized(lock) {
                e.computeEmbedding(listOf(InputData.Text(text)), options)
            }
            normalizeChecked(response.embedding)
        } catch (t: Throwable) {
            Log.w(TAG, "embed failed fail-safe: ${t.message}")
            null
        }
    }

    /**
     * Validate an engine vector fail-closed and enforce L2 normalization:
     * rejects empty/oversized vectors, NaN/Inf values and zero norms; when the
     * engine norm deviates from 1.0 by more than 1e-3 the vector is
     * re-normalized defensively (still rejecting any non-finite result).
     * Returns null when the vector is unusable.
     */
    private fun normalizeChecked(v: FloatArray?): FloatArray? {
        if (v == null || v.isEmpty()) return null
        if (v.size > MAX_EMBEDDING_DIM) return null
        val expected = outputDim
        if (expected > 0 && v.size != expected) return null
        var sum = 0.0
        for (x in v) {
            if (!x.isFinite()) return null
            sum += x.toDouble() * x.toDouble()
        }
        val norm = sqrt(sum)
        if (!norm.isFinite() || norm <= 0.0) return null
        if (abs(norm - 1.0) <= 1e-3) return v
        val normalized = FloatArray(v.size)
        for (i in v.indices) {
            val f = (v[i].toDouble() / norm).toFloat()
            if (!f.isFinite()) return null
            normalized[i] = f
        }
        return normalized
    }

    companion object {
        private const val TAG = "vestrum-embedding"

        /** Same dimension cap as the Rust store (`MAX_EMBEDDING_DIM`). */
        private const val MAX_EMBEDDING_DIM = 4096

        /**
         * Verify [file] against the pinned [entry]: exact byte size first,
         * then a streaming SHA-256 (1 MiB buffer) compared case-insensitively
         * to the pinned digest. Fail closed on any mismatch. Never throws.
         */
        private fun verifyDigest(file: File, entry: EmbeddingManifest.Entry): Boolean {
            try {
                if (!file.isFile || file.length() != entry.bytes) {
                    Log.w(TAG, "size mismatch for ${entry.fileName}: ${file.length()} != ${entry.bytes}")
                    return false
                }
                val md = MessageDigest.getInstance("SHA-256")
                FileInputStream(file).use { input ->
                    val buf = ByteArray(1024 * 1024)
                    while (true) {
                        val n = input.read(buf)
                        if (n < 0) break
                        md.update(buf, 0, n)
                    }
                }
                val actual = md.digest().joinToString("") { "%02x".format(it) }
                if (!actual.equals(entry.sha256, ignoreCase = true)) {
                    Log.w(TAG, "sha256 mismatch for ${entry.fileName}: $actual")
                    return false
                }
                return true
            } catch (t: Throwable) {
                Log.w(TAG, "digest verification failed for ${entry.fileName}: ${t.message}")
                return false
            }
        }
    }
}
