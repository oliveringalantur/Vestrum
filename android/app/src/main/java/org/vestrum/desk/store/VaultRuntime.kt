package org.vestrum.desk.store

import android.content.Context
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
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
 * [deleteByExternalIdJson], [clearAccountJson]) are exposed through
 * `HostBridge` as `window.vestrumAndroid.vault*`. All entry points are
 * thread-safe (synchronized on [lock]) and never throw — they return clean
 * JSON envelopes (`{"ready":…,"items":[…]}`, `{"ok":…,…}`) instead.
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
     * Clean status snapshot: `{ ready, schemaVersion, counts }` where `counts`
     * comes from the store's `counts` op when ready and is an empty object
     * otherwise. Never throws.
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
            return out.toString()
        }
    }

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
    }

    // --- user-imported mail persistence (web desk mirror) --------------------

    /** Rebuild the external_id -> occurrence_id map from the store. Caller
     *  must hold [lock]. Never throws. */
    private fun hydrateMapLocked() {
        externalToOccurrence.clear()
        val s = store ?: return
        if (handle == 0L) return
        try {
            val arr = s.listOccurrences(handle, LOCAL_ACCOUNT)
            for (i in 0 until arr.length()) {
                val o = arr.getJSONObject(i)
                if (!o.optBoolean("deleted", true))
                    externalToOccurrence[o.getString("external_id")] = o.getString("occurrence_id")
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
