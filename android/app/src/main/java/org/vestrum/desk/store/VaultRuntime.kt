package org.vestrum.desk.store

import android.content.Context
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import org.vestrum.desk.engine.ModelStore
import java.io.File
import java.util.Base64

/**
 * Staged runtime for the encrypted persistent user-import store
 * (VADR-002 / VADR-005 / VADR-013).
 *
 * Lifecycle: [init] is called once from `MainActivity.onCreate` and [close]
 * from `MainActivity.onDestroy`. [init] lazily initializes the
 * [VaultKeyManager] for `context.filesDir` — creating the Keystore-wrapped DEK
 * on first run when absent, unwrapping it on subsequent runs — and opens
 * `filesDir/vault.db` through [VaultStore]. The raw DEK exists in memory only
 * for the duration of the open and is always zeroed in a `finally` block.
 *
 * Fail-safe by construction: when `libvestrumstore.so` is absent or the
 * Android Keystore is unavailable (some emulators), the failure is logged and
 * [statusJson] reports `ready: false` — the app never crashes because the
 * vault store is missing, and the web desk keeps its current worker path.
 *
 * User-imported mail persistence (VADR-002 / VADR-005 / VADR-013): the web
 * desk mirrors every user-imported `.eml` into this store under the fixed
 * [LOCAL_ACCOUNT] account, using the Rust-assigned source id as the external
 * id, so review flags, deletions and `Clear session` persist encrypted at
 * rest across app restarts. The JavaScript-facing entry points
 * ([loadPersistedEmlsJson], [saveEmlJson], [setReviewedByExternalIdJson],
 * [deleteByExternalIdJson], [clearAccountJson], [searchHybridJson]) are
 * exposed through `HostBridge` as `window.vestrumAndroid.vault*`. All entry
 * points are thread-safe (synchronized on [lock]) and never throw — they
 * return clean JSON envelopes (`{"ready":…,"items":[…]}`, `{"ok":…,…}`)
 * instead.
 *
 * On-device semantic retrieval (ING-598 / VADR-018): once the store opens,
 * a single daemon thread (`vestrum-embedding-boot`) stages, SHA-256-verifies
 * and loads a pinned EmbeddingGemma 2 model via [ModelStore.findOrStageEmbeddingModel]
 * + [EmbeddingRunner.verifyAndLoad] — never blocking `MainActivity.onCreate` —
 * and then starts [EmbeddingIndexer], which embeds every reviewed
 * user-imported email into encrypted `occurrence_embeddings` in the background.
 * [searchHybridJson] then serves the web desk a hybrid (lexical + semantic)
 * search over reviewed mail only. When no pinned embedding model is staged,
 * everything stays cleanly unavailable (`{"ready":false,"hits":[]}`).
 */
object VaultRuntime {
    private const val TAG = "vestrum-vaultruntime"
    private const val DB_FILE = "vault.db"

    /** Fixed account id for the on-device owner's imported mail. */
    private const val LOCAL_ACCOUNT = "local-owner"

    private val lock = Any()
    private var activeActivities = 0
    @Volatile private var appContext: Context? = null
    @Volatile private var store: VaultStore? = null
    @Volatile private var handle: Long = 0
    @Volatile private var schemaVersion: String? = null
    @Volatile private var ready = false
    @Volatile private var initError: String? = null
    /** In-memory external_id -> occurrence_id map for [LOCAL_ACCOUNT],
     * hydrated on open and on every mutation; guarded by [lock]. */
    private val externalToOccurrence = HashMap<String, String>()
    /** Inverse map (occurrence_id -> external_id) for [searchHybridJson];
     * maintained alongside [externalToOccurrence]; guarded by [lock]. */
    private val occurrenceToExternal = HashMap<String, String>()
    /** Model staging for the on-device embedding runtime; guarded by [lock]. */
    private var modelStore: ModelStore? = null
    /** Loaded embedding engine (null until the boot daemon finishes). */
    private var embeddingRunner: EmbeddingRunner? = null
    /** Background indexer over the open store handle (null when unavailable). */
    private var embeddingIndexer: EmbeddingIndexer? = null
    /** Boot generation: bumped on every close/init so a stale boot thread can
     * never install its runner against a closed/reopened runtime. */
    private var embeddingBootGen = 0

    /**
     * Records the application context, increments the active-activity refcount,
     * and lazily starts the encrypted vault store. Idempotent across overlapping
     * foldable/rotation Activity recreations; never throws. Safe to call from
     * any thread.
     */
    @JvmStatic
    fun init(context: Context) {
        synchronized(lock) {
            activeActivities += 1
            if (ready || initError != null || appContext != null) return
            appContext = context.applicationContext
            try {
                val ctx = appContext!!
                val keys = VaultKeyManager(ctx.filesDir)
                // First run: create the wrapped DEK; later runs: unwrap it.
                val dek =
                    if (keys.hasWrappedDek()) keys.unwrapDek()
                    else keys.createWrappedDek()
                try {
                    val s = VaultStore(File(ctx.filesDir, DB_FILE).absolutePath)
                    val h = s.open(dek)
                    store = s
                    handle = h
                    schemaVersion = s.schemaVersion.ifEmpty { null }
                    ready = true
                    hydrateMapLocked()
                    Log.i(
                        TAG,
                        "vault store ready (db=${File(ctx.filesDir, DB_FILE).name}, schema=$schemaVersion, handle=$h)",
                    )
                    // Kick the embedding boot daemon AFTER the store is ready;
                    // it never blocks this (UI) thread.
                    startEmbeddingBootLocked(ctx)
                } finally {
                    // The raw DEK is zeroed no matter how the open ended.
                    dek.fill(0)
                }
            } catch (t: Throwable) {
                initError = t.message ?: t.toString()
                ready = false
                handle = 0
                try {
                    store?.close()
                } catch (_: Throwable) {
                }
                store = null
                Log.w(
                    TAG,
                    "encrypted vault store unavailable; continuing without it: $initError",
                )
            }
        }
    }

    /**
     * Clean status snapshot: `{ ready, schemaVersion, counts, embedding }`
     * where `counts` comes from the store's `counts` op when ready and is an
     * empty object otherwise, and `embedding` is the indexer's telemetry
     * (`{available:false,…}` when no pinned embedding model is staged/loaded).
     * Never throws.
     */
    @JvmStatic
    fun statusJson(): String {
        synchronized(lock) {
            val out = JSONObject()
            val isReady = ready && store != null && handle != 0L
            out.put("ready", isReady)
            val sv = schemaVersion
            if (sv != null) out.put("schemaVersion", sv) else out.put("schemaVersion", JSONObject.NULL)
            if (isReady) {
                try {
                    out.put("counts", store!!.counts(handle))
                } catch (t: Throwable) {
                    Log.w(TAG, "vault counts failed: ${t.message}")
                    out.put("counts", JSONObject())
                }
            } else {
                out.put("counts", JSONObject())
            }
            out.put("embedding", embeddingStatusLocked())
            return out.toString()
        }
    }

    /** Embedding telemetry for [statusJson]: the indexer's snapshot when
     * running, else a clean `{available:false,…}`. Caller must hold [lock]. */
    private fun embeddingStatusLocked(): JSONObject {
        val idx = embeddingIndexer
        if (idx != null) {
            return try {
                JSONObject(idx.statusJson())
            } catch (t: Throwable) {
                Log.w(TAG, "embedding status failed: ${t.message}")
                embeddingUnavailableStatus()
            }
        }
        return embeddingUnavailableStatus()
    }

    private fun embeddingUnavailableStatus(): JSONObject = JSONObject()
        .put("available", false)
        .put("encoderId", JSONObject.NULL)
        .put("backend", "none")
        .put("indexedCount", 0)
        .put("pendingCount", 0)
        .put("lastError", JSONObject.NULL)

    /**
     * Decrements the active-activity refcount and closes the vault store only
     * when the last Activity releases it (so overlapping Fold hinge / rotation
     * Activity recreations never close the store out from under the new
     * Activity). Hooked into `MainActivity.onDestroy`. Never throws.
     */
    @JvmStatic
    fun release() {
        synchronized(lock) {
            if (activeActivities > 0) activeActivities -= 1
            if (activeActivities > 0) return
            closeLocked()
        }
    }

    /**
     * Unconditionally closes the vault store; double close is a safe no-op.
     * Never throws.
     */
    @JvmStatic
    fun close() {
        synchronized(lock) {
            activeActivities = 0
            closeLocked()
        }
    }

    private fun closeLocked() {
        // Invalidate any in-flight embedding boot first, then stop the
        // indexer BEFORE the runner and the store, so the daemon never
        // touches a closed store handle.
        embeddingBootGen += 1
        val idx = embeddingIndexer
        embeddingIndexer = null
        if (idx != null) {
            try {
                idx.close()
            } catch (t: Throwable) {
                Log.w(TAG, "embedding indexer close failed: ${t.message}")
            }
        }
        val runner = embeddingRunner
        embeddingRunner = null
        if (runner != null) {
            try {
                runner.close()
            } catch (t: Throwable) {
                Log.w(TAG, "embedding runner close failed: ${t.message}")
            }
        }
        modelStore = null
        val s = store
        if (s != null) {
            try {
                s.close()
                Log.i(TAG, "vault store closed")
            } catch (t: Throwable) {
                Log.w(TAG, "vault store close failed: ${t.message}")
            }
        }
        store = null
        handle = 0
        schemaVersion = null
        ready = false
        initError = null
        appContext = null
        externalToOccurrence.clear()
        occurrenceToExternal.clear()
    }

    // --- on-device embedding runtime (ING-598 / VADR-018) --------------------

    /**
     * Start the single embedding boot daemon (`vestrum-embedding-boot`):
     * stage → SHA-256-verify → load the pinned EmbeddingGemma 2 model, then
     * start [EmbeddingIndexer] against the open store. Runs entirely off the
     * caller's thread; caller must hold [lock]. Never throws.
     */
    private fun startEmbeddingBootLocked(ctx: Context) {
        val ms = ModelStore(ctx)
        modelStore = ms
        embeddingBootGen += 1
        val gen = embeddingBootGen
        val t = Thread({
            val runner = EmbeddingRunner()
            try {
                val file = ms.findOrStageEmbeddingModel()
                if (file == null) {
                    Log.i(TAG, "no pinned embedding model staged; hybrid vault search stays unavailable")
                    return@Thread
                }
                val ok = runner.verifyAndLoad(
                    file,
                    ms.cacheDir,
                    ctx.applicationInfo?.nativeLibraryDir,
                    EmbeddingManifest.DEFAULT_DIM,
                )
                if (!ok) {
                    Log.w(TAG, "embedding model failed verify/load: ${file.name}")
                    try {
                        runner.close()
                    } catch (_: Throwable) {
                    }
                    return@Thread
                }
                synchronized(lock) {
                    // The runtime may have been closed (and re-opened) while
                    // the model was loading: a stale boot never installs its
                    // runner and never starts an indexer on a closed handle.
                    if (gen != embeddingBootGen || !isReadyLocked()) {
                        try {
                            runner.close()
                        } catch (_: Throwable) {
                        }
                        return@synchronized
                    }
                    embeddingRunner = runner
                    val idx = EmbeddingIndexer(store!!, handle, runner, LOCAL_ACCOUNT)
                    embeddingIndexer = idx
                    idx.start()
                    Log.i(
                        TAG,
                        "embedding runtime ready (encoder=${runner.encoderId}, backend=${runner.backendName})",
                    )
                }
            } catch (t: Throwable) {
                Log.w(TAG, "embedding boot failed fail-safe: ${t.message}")
                try {
                    runner.close()
                } catch (_: Throwable) {
                }
            }
        }, "vestrum-embedding-boot")
        t.isDaemon = true
        t.start()
    }

    /**
     * Hybrid (FTS5 lexical + on-device EmbeddingGemma 2 semantic) search over
     * the encrypted vault of REVIEWED user-imported mail, exposed to the web
     * desk as `window.vestrumAndroid.vaultSearchHybrid`.
     *
     * Returns `{"ready":true,"encoderId":…,"hits":[{external_id,
     * occurrence_id, start, end, text, rrf_score}, …]}` — or
     * `{"ready":false,"hits":[]}` when the store or the embedding runner is
     * not ready (plain fail-closed envelope, zero cost when unstaged). Each
     * hit's `occurrence_id` is mapped back to its `external_id` (the exact
     * Rust-assigned source id) via the inverse id map; hits that cannot be
     * mapped are dropped, never leaked. Synchronized on [lock], never throws.
     */
    @JvmStatic
    fun searchHybridJson(query: String, limit: Int): String {
        synchronized(lock) {
            val out = JSONObject()
            val runner = embeddingRunner
            val encoder = if (runner != null && runner.isReady) runner.encoderId else null
            if (!isReadyLocked() || encoder == null) {
                out.put("ready", false)
                out.put("hits", JSONArray())
                return out.toString()
            }
            val vec = try {
                runner!!.embedQuery(query)
            } catch (t: Throwable) {
                Log.w(TAG, "embedQuery failed: ${t.message}")
                null
            }
            if (vec == null) {
                out.put("ready", false)
                out.put("hits", JSONArray())
                return out.toString()
            }
            return try {
                val hits = store!!.searchHybrid(
                    handle,
                    LOCAL_ACCOUNT,
                    query,
                    encoder,
                    vec,
                    limit.coerceIn(1, 12),
                )
                val arr = JSONArray()
                for (i in 0 until hits.length()) {
                    val h = hits.optJSONObject(i) ?: continue
                    val occ = h.optString("occurrence_id")
                    if (occ.isEmpty()) continue
                    var external = occurrenceToExternal[occ]
                    if (external == null) {
                        // Lazily re-hydrate once (e.g. after a process restart).
                        hydrateMapLocked()
                        external = occurrenceToExternal[occ]
                    }
                    if (external == null) continue
                    val p = h.optJSONObject("passage") ?: continue
                    arr.put(
                        JSONObject()
                            .put("external_id", external)
                            .put("occurrence_id", occ)
                            .put("start", p.optInt("start", 0))
                            .put("end", p.optInt("end", 0))
                            .put("text", p.optString("text", ""))
                            .put("rrf_score", h.optDouble("rrf_score", 0.0)),
                    )
                }
                out.put("ready", true)
                out.put("encoderId", encoder)
                out.put("hits", arr)
                out.toString()
            } catch (t: Throwable) {
                Log.w(TAG, "searchHybrid failed: ${t.message}")
                out.put("ready", false)
                out.put("hits", JSONArray())
                out.toString()
            }
        }
    }

    // --- user-imported mail persistence (web desk mirror) --------------------

    /** Rebuild the external_id -> occurrence_id map from the store. Caller
     *  must hold [lock]. Never throws. */
    private fun hydrateMapLocked() {
        externalToOccurrence.clear()
        occurrenceToExternal.clear()
        val s = store ?: return
        if (handle == 0L) return
        try {
            val arr = s.listOccurrences(handle, LOCAL_ACCOUNT)
            for (i in 0 until arr.length()) {
                val o = arr.getJSONObject(i)
                if (!o.optBoolean("deleted", true)) {
                    val external = o.getString("external_id")
                    val occ = o.getString("occurrence_id")
                    externalToOccurrence[external] = occ
                    occurrenceToExternal[occ] = external
                }
            }
        } catch (t: Throwable) {
            Log.w(TAG, "vault map hydration failed: ${t.message}")
        }
    }

    /** Resolve an external id to its occurrence id, lazily re-hydrating the
     *  map once if the id is missing (e.g. after a process restart before
     *  the first load). Caller must hold [lock]. */
    private fun occurrenceForLocked(externalId: String): String? {
        externalToOccurrence[externalId]?.let { return it }
        hydrateMapLocked()
        return externalToOccurrence[externalId]
    }

    private fun isReadyLocked(): Boolean = ready && store != null && handle != 0L

    /**
     * Persisted user-imported mail as a clean JSON envelope:
     * `{"ready":true,"items":[{occurrence_id, external_id, reviewed,
     * raw_eml_base64}, …]}` — or `{"ready":false,"items":[]}` when the
     * encrypted store is unavailable. Never throws.
     */
    @JvmStatic
    fun loadPersistedEmlsJson(): String {
        synchronized(lock) {
            val out = JSONObject()
            if (!isReadyLocked()) {
                out.put("ready", false)
                out.put("items", JSONArray())
                return out.toString()
            }
            return try {
                val arr = store!!.exportAccountRawEmls(handle, LOCAL_ACCOUNT)
                val items = JSONArray()
                for (i in 0 until arr.length()) {
                    val o = arr.getJSONObject(i)
                    items.put(
                        JSONObject()
                            .put("occurrence_id", o.getString("occurrence_id"))
                            .put("external_id", o.getString("external_id"))
                            .put("reviewed", o.getBoolean("reviewed"))
                            .put("raw_eml_base64", o.getString("raw_eml_base64")),
                    )
                    externalToOccurrence[o.getString("external_id")] = o.getString("occurrence_id")
                    occurrenceToExternal[o.getString("occurrence_id")] = o.getString("external_id")
                }
                out.put("ready", true)
                out.put("items", items)
                out.toString()
            } catch (t: Throwable) {
                Log.w(TAG, "loadPersistedEmls failed: ${t.message}")
                out.put("ready", false)
                out.put("items", JSONArray())
                out.toString()
            }
        }
    }

    /**
     * Persist one user-imported `.eml` (base64 raw bytes) under [externalId]
     * with its review flag. Returns `{"ok":true,"occurrence_id":…}` or
     * `{"ok":false,"error":…}`. Never throws.
     */
    @JvmStatic
    fun saveEmlJson(externalId: String, rawEmlBase64: String, reviewed: Boolean): String {
        synchronized(lock) {
            val out = JSONObject()
            if (!isReadyLocked()) {
                out.put("ok", false).put("error", "encrypted vault store unavailable")
                return out.toString()
            }
            return try {
                val bytes = Base64.getDecoder().decode(rawEmlBase64)
                val res = store!!.ingestEml(handle, LOCAL_ACCOUNT, externalId, bytes, reviewed)
                val occ = res.getString("occurrence_id")
                externalToOccurrence[externalId] = occ
                occurrenceToExternal[occ] = externalId
                out.put("ok", true).put("occurrence_id", occ)
                out.toString()
            } catch (t: Throwable) {
                Log.w(TAG, "saveEml failed: ${t.message}")
                out.put("ok", false).put("error", t.message ?: t.toString())
                out.toString()
            }
        }
    }

    /**
     * Set the exact review flag of the occurrence identified by [externalId].
     * Returns `{"ok":true}` or `{"ok":false,"error":…}`. Never throws.
     */
    @JvmStatic
    fun setReviewedByExternalIdJson(externalId: String, reviewed: Boolean): String {
        synchronized(lock) {
            val out = JSONObject()
            if (!isReadyLocked()) {
                out.put("ok", false).put("error", "encrypted vault store unavailable")
                return out.toString()
            }
            val occ = occurrenceForLocked(externalId)
            if (occ == null) {
                out.put("ok", false).put("error", "unknown external_id")
                return out.toString()
            }
            return try {
                store!!.setReviewed(handle, occ, reviewed)
                out.put("ok", true)
                out.toString()
            } catch (t: Throwable) {
                Log.w(TAG, "setReviewed failed: ${t.message}")
                out.put("ok", false).put("error", t.message ?: t.toString())
                out.toString()
            }
        }
    }

    /**
     * Delete the occurrence identified by [externalId] (its blob is purged
     * too when no other occurrence references it). Returns `{"ok":true}` or
     * `{"ok":false,"error":…}`. Never throws.
     */
    @JvmStatic
    fun deleteByExternalIdJson(externalId: String): String {
        synchronized(lock) {
            val out = JSONObject()
            if (!isReadyLocked()) {
                out.put("ok", false).put("error", "encrypted vault store unavailable")
                return out.toString()
            }
            val occ = occurrenceForLocked(externalId)
            if (occ == null) {
                out.put("ok", false).put("error", "unknown external_id")
                return out.toString()
            }
            return try {
                store!!.deleteOccurrence(handle, occ)
                externalToOccurrence.remove(externalId)
                occurrenceToExternal.remove(occ)
                out.put("ok", true)
                out.toString()
            } catch (t: Throwable) {
                Log.w(TAG, "deleteByExternalId failed: ${t.message}")
                out.put("ok", false).put("error", t.message ?: t.toString())
                out.toString()
            }
        }
    }

    /**
     * Permanently wipe the whole local account (user-imported mail, review
     * flags, deletions) from the encrypted store in one atomic transaction
     * and clear the in-memory id map. Returns `{"ok":true,"removed":N}` or
     * `{"ok":false,"error":…}`. Never throws.
     */
    @JvmStatic
    fun clearAccountJson(): String {
        synchronized(lock) {
            val out = JSONObject()
            if (!isReadyLocked()) {
                out.put("ok", false).put("error", "encrypted vault store unavailable")
                return out.toString()
            }
            return try {
                val removed = store!!.clearAccount(handle, LOCAL_ACCOUNT)
                externalToOccurrence.clear()
                occurrenceToExternal.clear()
                out.put("ok", true).put("removed", removed)
                out.toString()
            } catch (t: Throwable) {
                Log.w(TAG, "clearAccount failed: ${t.message}")
                out.put("ok", false).put("error", t.message ?: t.toString())
                out.toString()
            }
        }
    }
}
