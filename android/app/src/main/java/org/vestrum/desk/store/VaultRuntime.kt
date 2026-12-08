package org.vestrum.desk.store

import android.content.Context
import android.util.Log
import org.json.JSONObject
import java.io.File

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
 * No JavaScript bridge methods are added here: this object is driven only by
 * the native activity lifecycle. All entry points are thread-safe
 * (synchronized on [lock]) and never throw.
 */
object VaultRuntime {
    private const val TAG = "vestrum-vaultruntime"
    private const val DB_FILE = "vault.db"

    private val lock = Any()
    private var activeActivities = 0
    @Volatile private var appContext: Context? = null
    @Volatile private var store: VaultStore? = null
    @Volatile private var handle: Long = 0
    @Volatile private var schemaVersion: String? = null
    @Volatile private var ready = false
    @Volatile private var initError: String? = null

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
    }
}
