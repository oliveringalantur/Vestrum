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
 * and loads a pinned EmbeddingGemma 2 model — trying EVERY staged candidate
 * from [ModelStore.findOrStageEmbeddingModels] in priority order and loading
 * the first one whose `verifyAndLoad` succeeds, so an NPU-specialized file
 * that cannot load (QNN dispatch libs not bundled in the APK) automatically
 * falls back to the generic build that runs on the Adreno GPU — and then
 * starts [EmbeddingIndexer], which embeds every reviewed mail of BOTH
 * accounts into encrypted `occurrence_embeddings` in the background.
 * [searchHybridJson] then serves the web desk a hybrid (lexical + semantic)
 * search over reviewed mail only. When no pinned embedding model is staged,
 * everything stays cleanly unavailable (`{"ready":false,"hits":[]}`).
 *
 * Two isolated encrypted accounts live inside `vault.db`:
 * - [LOCAL_ACCOUNT] (`"local-owner"`): user-imported persistent mail; this is
 *   the only account `loadPersistedEmlsJson` ever returns and the only one
 *   `clearAccountJson` ("Clear session") wipes.
 * - [BUNDLED_ACCOUNT] (`"bundled-clinton"`): the active bundled archive when
 *   seeded via [seedBundledJson]; never returned by `loadPersistedEmlsJson`,
 *   never wiped by Clear session, and never mistaken for user-imported mail.
 * `searchHybridJson` searches the account that currently has live
 * occurrences: LOCAL_ACCOUNT when the user has persisted mail, otherwise
 * BUNDLED_ACCOUNT.
 */
object VaultRuntime {
    private const val TAG = "vestrum-vaultruntime"
    private const val DB_FILE = "vault.db"

    /** Fixed account id for the on-device owner's imported mail. */
    const val LOCAL_ACCOUNT = "local-owner"

    /** Fixed account id for the active bundled archive (seeded, never user-imported). */
    const val BUNDLED_ACCOUNT = "bundled-clinton"

    /** All encrypted accounts the embedding indexer drains. */
    private val EMBEDDING_ACCOUNTS = listOf(LOCAL_ACCOUNT, BUNDLED_ACCOUNT)

    private val lock = Any()
    private var activeActivities = 0
    @Volatile private var appContext: Context? = null
    @Volatile private var store: VaultStore? = null
    @Volatile private var handle: Long = 0
    @Volatile private var schemaVersion: String? = null
    @Volatile private var ready = false
    @Volatile private var initError: String? = null
    /** In-memory `"$accountId/$externalId"` -> occurrence_id map, hydrated on
     * open and on every mutation; guarded by [lock]. */
    private val externalToOccurrence = HashMap<String, String>()
    /** Inverse map (occurrence_id -> external_id) for [searchHybridJson];
     * maintained alongside [externalToOccurrence]; guarded by [lock]. */
    private val occurrenceToExternal = HashMap<String, String>()
    /** Model staging for the on-device embedding runtime; guarded by [lock]. */
    private var modelStore: ModelStore? = null
    /** Loaded embedding engine (null until the boot daemon finishes). */
    private var embeddingRunner: EmbeddingRunner? = null
    /** Name of the model file the boot daemon actually loaded (telemetry). */
    private var embeddingModelFile: String? = null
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
     * Clean status snapshot: `{ ready, schemaVersion, counts, accounts,
     * embedding }` where `counts` comes from the store's `counts` op when
     * ready and is an empty object otherwise, `accounts` maps each account id
     * to its live (non-deleted) occurrence count (`{"local-owner":N,
     * "bundled-clinton":M}`), and `embedding` is the indexer's telemetry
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
                val accounts = JSONObject()
                for (account in EMBEDDING_ACCOUNTS) {
                    accounts.put(account, liveOccurrenceCountLocked(account))
                }
                out.put("accounts", accounts)
            } else {
                out.put("counts", JSONObject())
                val accounts = JSONObject()
                for (account in EMBEDDING_ACCOUNTS) accounts.put(account, 0)
                out.put("accounts", accounts)
            }
            out.put("embedding", embeddingStatusLocked())
            return out.toString()
        }
    }

    /** Live (non-deleted) occurrence count of one account; 0 on any error.
     *  Caller must hold [lock]. Never throws. */
    private fun liveOccurrenceCountLocked(account: String): Int {
        val s = store ?: return 0
        if (handle == 0L) return 0
        return try {
            val arr = s.listOccurrences(handle, account)
            var n = 0
            for (i in 0 until arr.length()) {
                val o = arr.optJSONObject(i) ?: continue
                if (!o.optBoolean("deleted", true)) n++
            }
            n
        } catch (t: Throwable) {
            Log.w(TAG, "liveOccurrenceCount failed for $account: ${t.message}")
            0
        }
    }

    /** True when [account] currently has at least one live occurrence.
     *  Caller must hold [lock]. Never throws. */
    private fun hasLiveOccurrencesLocked(account: String): Boolean =
        liveOccurrenceCountLocked(account) > 0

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
        embeddingModelFile = null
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
     *
     * Multi-candidate fallback: every file from
     * [ModelStore.findOrStageEmbeddingModels] is tried in priority order and
     * the FIRST one whose [EmbeddingRunner.verifyAndLoad] succeeds is loaded.
     * When the NPU-specialized `.litertlm` fails (its QNN dispatch library is
     * not bundled in the APK), the generic `embeddinggemma-2-text-270m.litertlm`
     * is loaded next and runs on the Adreno GPU — instead of giving up after
     * the first file.
     */
    private fun startEmbeddingBootLocked(ctx: Context) {
        val ms = ModelStore(ctx)
        modelStore = ms
        embeddingBootGen += 1
        val gen = embeddingBootGen
        val t = Thread({
            try {
                val candidates = ms.findOrStageEmbeddingModels()
                if (candidates.isEmpty()) {
                    Log.i(TAG, "no pinned embedding model staged; hybrid vault search stays unavailable")
                    return@Thread
                }
                // Try every staged candidate in priority order; first success wins.
                var loaded: EmbeddingRunner? = null
                var loadedFile: File? = null
                for (file in candidates) {
                    val runner = EmbeddingRunner()
                    val ok = try {
                        runner.verifyAndLoad(
                            file,
                            ms.cacheDir,
                            ctx.applicationInfo?.nativeLibraryDir,
                            EmbeddingManifest.DEFAULT_DIM,
                        )
                    } catch (t: Throwable) {
                        Log.w(TAG, "verifyAndLoad threw for ${file.name}: ${t.message}")
                        false
                    }
                    if (ok) {
                        loaded = runner
                        loadedFile = file
                        break
                    }
                    Log.w(TAG, "embedding candidate failed verify/load, trying next: ${file.name}")
                    try {
                        runner.close()
                    } catch (_: Throwable) {
                    }
                }
                val runner = loaded
                if (runner == null || loadedFile == null) {
                    Log.w(TAG, "all ${candidates.size} embedding candidates failed verify/load")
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
                    embeddingModelFile = loadedFile.name
                    val idx = EmbeddingIndexer(store!!, handle, runner, EMBEDDING_ACCOUNTS)
                    embeddingIndexer = idx
                    idx.start()
                    Log.i(
                        TAG,
                        "embedding runtime ready (file=${loadedFile.name}, encoder=${runner.encoderId}, backend=${runner.backendName})",
                    )
                }
            } catch (t: Throwable) {
                Log.w(TAG, "embedding boot failed fail-safe: ${t.message}")
            }
        }, "vestrum-embedding-boot")
        t.isDaemon = true
        t.start()
    }

    /**
     * Hybrid (FTS5 lexical + on-device EmbeddingGemma 2 semantic) search over
     * the encrypted vault of REVIEWED mail, exposed to the web desk as
     * `window.vestrumAndroid.vaultSearchHybrid`.
     *
     * The searched account is the currently active one: [LOCAL_ACCOUNT] when
     * the user has persisted (live) mail, otherwise [BUNDLED_ACCOUNT] (the
     * seeded bundled archive). The JS signature `vaultSearchHybrid(query,
     * limit)` is unchanged.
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
            // Active scope: user-persisted mail wins; otherwise the bundled archive.
            val account =
                if (hasLiveOccurrencesLocked(LOCAL_ACCOUNT)) LOCAL_ACCOUNT else BUNDLED_ACCOUNT
            return try {
                val hits = store!!.searchHybrid(
                    handle,
                    account,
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

    /** Rebuild the `"$account/$external_id"` -> occurrence_id maps for every
     *  account from the store. Caller must hold [lock]. Never throws. */
    private fun hydrateMapLocked() {
        externalToOccurrence.clear()
        occurrenceToExternal.clear()
        val s = store ?: return
        if (handle == 0L) return
        for (account in EMBEDDING_ACCOUNTS) {
            try {
                val arr = s.listOccurrences(handle, account)
                for (i in 0 until arr.length()) {
                    val o = arr.getJSONObject(i)
                    if (!o.optBoolean("deleted", true)) {
                        val external = o.getString("external_id")
                        val occ = o.getString("occurrence_id")
                        externalToOccurrence["$account/$external"] = occ
                        occurrenceToExternal[occ] = external
                    }
                }
            } catch (t: Throwable) {
                Log.w(TAG, "vault map hydration failed for $account: ${t.message}")
            }
        }
    }

    /** Resolve a LOCAL_ACCOUNT external id to its occurrence id, lazily
     *  re-hydrating the maps once if the id is missing (e.g. after a process
     *  restart before the first load). Caller must hold [lock]. */
    private fun occurrenceForLocked(externalId: String): String? {
        externalToOccurrence["$LOCAL_ACCOUNT/$externalId"]?.let { return it }
        hydrateMapLocked()
        return externalToOccurrence["$LOCAL_ACCOUNT/$externalId"]
    }

    private fun isReadyLocked(): Boolean = ready && store != null && handle != 0L

    /**
     * Persisted user-imported mail as a clean JSON envelope:
     * `{"ready":true,"items":[{occurrence_id, external_id, reviewed,
     * raw_eml_base64}, …]}` — or `{"ready":false,"items":[]}` when the
     * encrypted store is unavailable. ONLY ever returns [LOCAL_ACCOUNT]
     * occurrences — the bundled archive account is never exported here and
     * can never be mistaken for user-imported mail. Never throws.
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
                    externalToOccurrence["$LOCAL_ACCOUNT/${o.getString("external_id")}"] =
                        o.getString("occurrence_id")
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
                externalToOccurrence["$LOCAL_ACCOUNT/$externalId"] = occ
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
                externalToOccurrence.remove("$LOCAL_ACCOUNT/$externalId")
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
     * Permanently wipe the whole LOCAL account (user-imported mail, review
     * flags, deletions) from the encrypted store in one atomic transaction.
     * ONLY [LOCAL_ACCOUNT] is cleared — the bundled archive account
     * ([BUNDLED_ACCOUNT]) is never touched, so Clear session semantics and
     * user-import persistence stay 100% intact and bundled re-seeding is
     * never broken. The in-memory id maps are re-hydrated afterwards.
     * Returns `{"ok":true,"removed":N}` or `{"ok":false,"error":…}`.
     * Never throws.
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
                // Re-hydrate: LOCAL entries are gone, BUNDLED entries survive.
                hydrateMapLocked()
                out.put("ok", true).put("removed", removed)
                out.toString()
            } catch (t: Throwable) {
                Log.w(TAG, "clearAccount failed: ${t.message}")
                out.put("ok", false).put("error", t.message ?: t.toString())
                out.toString()
            }
        }
    }

    // --- bundled archive account (seeded, never user-imported) ---------------

    /**
     * Seed the bundled archive account [BUNDLED_ACCOUNT]
     * (`"bundled-clinton"`) inside the encrypted `vault.db`, exposed to the
     * web desk as `window.vestrumAndroid.vaultSeedBundled`.
     *
     * [itemsJson] is a JSON array of `{external_id, raw_eml_base64,
     * reviewed}` items. **Idempotent & fast:** any `external_id` already
     * present (live) in [BUNDLED_ACCOUNT] is skipped; only missing ones are
     * ingested into the encrypted store (same Rust ingest path as user mail,
     * so FTS/review semantics are identical) and their embeddings are
     * enqueued for the active encoder (the [EmbeddingIndexer] drains both
     * accounts). Returns `{"ok":true,"seeded":N,"total":M}` where `total` is
     * the live [BUNDLED_ACCOUNT] occurrence count after the call — or
     * `{"ok":false,"error":…}`. Never throws.
     */
    @JvmStatic
    fun seedBundledJson(itemsJson: String): String {
        synchronized(lock) {
            val out = JSONObject()
            if (!isReadyLocked()) {
                out.put("ok", false).put("error", "encrypted vault store unavailable")
                return out.toString()
            }
            return try {
                val arr = JSONArray(itemsJson)
                val s = store!!
                val existing = HashSet<String>()
                try {
                    val cur = s.listOccurrences(handle, BUNDLED_ACCOUNT)
                    for (i in 0 until cur.length()) {
                        val o = cur.optJSONObject(i) ?: continue
                        if (!o.optBoolean("deleted", true)) existing.add(o.getString("external_id"))
                    }
                } catch (t: Throwable) {
                    Log.w(TAG, "seedBundled existing-id probe failed: ${t.message}")
                }
                var seeded = 0
                for (i in 0 until arr.length()) {
                    val item = arr.optJSONObject(i) ?: continue
                    val externalId = item.optString("external_id")
                    val rawB64 = item.optString("raw_eml_base64")
                    if (externalId.isEmpty() || rawB64.isEmpty()) continue
                    if (!existing.add(externalId)) continue // already present: skip
                    val reviewed = item.optBoolean("reviewed", true)
                    val bytes = Base64.getDecoder().decode(rawB64)
                    val res = s.ingestEml(handle, BUNDLED_ACCOUNT, externalId, bytes, reviewed)
                    val occ = res.getString("occurrence_id")
                    externalToOccurrence["$BUNDLED_ACCOUNT/$externalId"] = occ
                    occurrenceToExternal[occ] = externalId
                    seeded++
                }
                // Enqueue embeddings for the newly seeded occurrences.
                val runner = embeddingRunner
                val encoder = if (runner != null && runner.isReady) runner.encoderId else null
                if (encoder != null && seeded > 0) {
                    EmbeddingIndexer.enqueueMissingEmbeddings(s, handle, BUNDLED_ACCOUNT, encoder)
                }
                out.put("ok", true)
                    .put("seeded", seeded)
                    .put("total", liveOccurrenceCountLocked(BUNDLED_ACCOUNT))
                out.toString()
            } catch (t: Throwable) {
                Log.w(TAG, "seedBundled failed: ${t.message}")
                out.put("ok", false).put("error", t.message ?: t.toString())
                out.toString()
            }
        }
    }

    // --- loopback-only on-device embedding benchmark (diagnostics) -----------

    /**
     * On-device embedding benchmark, served ONLY through the loopback
     * `GET /v1/bench/embedding` endpoint on `EngineServer` (127.0.0.1:8000) —
     * never through `HostBridge` and never exposed to end-user UI copy
     * (principle P12). Uses ONLY fixed synthetic test strings (8 synthetic
     * Vestrum-style mails + 4 synthetic queries — never user mail) and returns
     * clean JSON: `ready`, `modelFile`, `backend`, `encoderId`, `loadMs`,
     * `singleQueryLatencyMs` (8 warm runs + median/p95), `batch8LatencyMs` +
     * `docsPerSecond`, `dims` (active dim + query-vector norm check
     * `minNorm`/`maxNorm`), and `vaultStatus` (`counts` + `embedding`
     * telemetry). Synchronized on [lock], never throws.
     */
    @JvmStatic
    fun benchmarkEmbeddingJson(): String {
        synchronized(lock) {
            val out = JSONObject()
            val runner = embeddingRunner
            val readyNow = isReadyLocked() && runner != null && runner.isReady
            out.put("ready", readyNow)
            val file = embeddingModelFile
            if (file != null) out.put("modelFile", file) else out.put("modelFile", JSONObject.NULL)
            out.put("backend", runner?.backendName ?: "none")
            val enc = runner?.encoderId
            if (enc != null) out.put("encoderId", enc) else out.put("encoderId", JSONObject.NULL)
            out.put("loadMs", runner?.loadMs ?: 0L)
            if (readyNow && runner != null) {
                // Fixed synthetic corpus — never user mail.
                val docs = listOf(
                    "Synthetic benchmark note alpha: the morning delivery window moved to ten o'clock.",
                    "Synthetic benchmark note bravo: invoice INV-0001 totals forty two euro and is due Friday.",
                    "Synthetic benchmark note charlie: the meeting moved from room three to room five.",
                    "Synthetic benchmark note delta: password rotation is scheduled for the first Monday.",
                    "Synthetic benchmark note echo: the parcel pickup code changed to a new four digit value.",
                    "Synthetic benchmark note foxtrot: lunch with the team is confirmed for next Wednesday.",
                    "Synthetic benchmark note golf: the train to the harbor leaves at nine forty in the morning.",
                    "Synthetic benchmark note hotel: please review the attached draft before the deadline.",
                )
                val queries = listOf(
                    "When does the train leave?",
                    "What is the parcel pickup code?",
                    "Which room is the meeting in?",
                    "How much is on the invoice?",
                )
                // One warm-up run, then 8 timed single-query runs.
                try {
                    runner.embedQuery(queries[0])
                } catch (_: Throwable) {
                }
                val lat = JSONArray()
                var failed = false
                for (i in 0 until 8) {
                    val t0 = System.nanoTime()
                    val v = try {
                        runner.embedQuery(queries[i % queries.size])
                    } catch (_: Throwable) {
                        null
                    }
                    val dt = (System.nanoTime() - t0) / 1_000_000
                    if (v == null) failed = true
                    lat.put(dt)
                }
                out.put("singleQueryLatencyMs", lat)
                val sorted = LongArray(8) { lat.optLong(it) }.sortedArray()
                out.put("singleMedianMs", sorted[3])
                out.put("singleP95Ms", sorted[7])
                // One batch of 8 synthetic documents.
                val t0 = System.nanoTime()
                val vecs = try {
                    runner.embedDocumentsBatch("Synthetic benchmark", docs)
                } catch (_: Throwable) {
                    emptyList()
                }
                val batchMs = (System.nanoTime() - t0) / 1_000_000
                val okVecs = vecs.count { it != null }
                if (okVecs != docs.size) failed = true
                out.put("batch8LatencyMs", batchMs)
                out.put(
                    "docsPerSecond",
                    if (batchMs > 0) docs.size * 1000.0 / batchMs else 0.0,
                )
                // Dims: active Matryoshka dim + norm check over the query vectors.
                var dim = 0
                var minNorm = Double.MAX_VALUE
                var maxNorm = 0.0
                for (q in queries) {
                    val v = try {
                        runner.embedQuery(q)
                    } catch (_: Throwable) {
                        null
                    } ?: continue
                    dim = v.size
                    var sum = 0.0
                    for (x in v) sum += x.toDouble() * x.toDouble()
                    val n = kotlin.math.sqrt(sum)
                    if (n < minNorm) minNorm = n
                    if (n > maxNorm) maxNorm = n
                }
                val dims = JSONObject()
                    .put("active", runner.outputDim)
                    .put("queryDim", dim)
                if (minNorm != Double.MAX_VALUE) {
                    dims.put("minNorm", minNorm).put("maxNorm", maxNorm)
                } else {
                    dims.put("minNorm", JSONObject.NULL).put("maxNorm", JSONObject.NULL)
                }
                out.put("dims", dims)
                if (failed) out.put("ready", false)
            }
            // Live vault index status (counts + embedding telemetry).
            val vs = JSONObject()
            if (isReadyLocked()) {
                try {
                    vs.put("counts", store!!.counts(handle))
                } catch (t: Throwable) {
                    Log.w(TAG, "bench counts failed: ${t.message}")
                    vs.put("counts", JSONObject())
                }
            } else {
                vs.put("counts", JSONObject())
            }
            vs.put("embedding", embeddingStatusLocked())
            out.put("vaultStatus", vs)
            return out.toString()
        }
    }
}
