package org.vestrum.desk.engine

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import java.util.concurrent.Executors

/**
 * Owns the on-device engine lifecycle for the debug shell: the loopback engine
 * endpoint (127.0.0.1:8000), the staged-model store with its SHA-256
 * provenance gate, and the pinned identity handed to the web app (and through
 * it to the Rust core) once a manifest-verified model is loaded.
 *
 * Two runtimes sit behind [OnDeviceEngine]: [LiteRtEngine] for manifest-
 * verified `.litertlm` LiteRT-LM packages and [LlamaCppEngine] for official
 * `.gguf` checkpoints (native llama.cpp). No model is ever bundled; nothing
 * loads unless its digest matches [PinnedManifest]. With no verified model
 * loaded, the endpoint answers 503 and the app truthfully reports the engine
 * as unavailable.
 */
object EngineHost {
    private const val TAG = "vestrum-enginehost"
    const val TREE_REQUEST = 4712

    private lateinit var appContext: Context
    private lateinit var store: ModelStore
    private lateinit var server: EngineServer
    private val executor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "vestrum-engine-loader").apply { isDaemon = true }
    }

    @Volatile private var engine: OnDeviceEngine? = null
    @Volatile private var state: String = "none" // none | loading | ready | error
    @Volatile private var stateFile: String? = null
    @Volatile private var stateBytes: Long = 0
    @Volatile private var stateSha: String? = null
    @Volatile private var stateModel: String? = null
    @Volatile private var stateBackend: String? = null
    @Volatile private var stateError: String? = null
    @Volatile private var stateLoadMs: Long = 0

    /** The engine surface the HTTP endpoint drives (single-flight via its lock). */
    private val api = object : EngineApi {
        override fun modelsJson(): String? = this@EngineHost.modelsJson()

        override fun streamingSupported(): Boolean = engine?.supportsStreaming == true

        override fun chat(req: ChatRequest): ChatReply {
            val e = engine ?: throw IllegalStateException("no model loaded")
            val c = e.complete(req.system, req.user, req.maxTokens, req.seed, req.jsonObject, req.thinking)
            return ChatReply(c.content, c.finishReason, c.promptTokens, c.completionTokens)
        }

        override fun chatStream(req: ChatRequest, emit: (String) -> Unit): ChatReply {
            val e = engine ?: throw IllegalStateException("no model loaded")
            if (!e.supportsStreaming) {
                throw UnsupportedOperationException("the active engine does not support token streaming")
            }
            val c = e.completeStreaming(req.system, req.user, req.maxTokens, req.seed, req.jsonObject, req.thinking, emit)
            return ChatReply(c.content, c.finishReason, c.promptTokens, c.completionTokens)
        }
    }

    @JvmStatic
    fun start(context: Context) {
        appContext = context.applicationContext
        store = ModelStore(appContext)
        server = EngineServer(api)
        server.start()
        // Re-verify and reload the previously imported active model, if any.
        val baseline = PinnedManifest.entries.first()
        val active = store.activeName() ?: baseline.name.takeIf { File(store.modelsDir, it).isFile }
        if (active != null) {
            executor.execute {
                try {
                    val entry = PinnedManifest.find(active)
                        ?: throw IllegalStateException("active model is no longer in the pinned manifest")
                    val sha = store.activeSha256()
                        ?: entry.sha256
                    if (sha != entry.sha256) throw IllegalStateException("stored digest does not match the manifest")
                    val file = File(store.modelsDir, active)
                    if (!file.isFile || file.length() != entry.bytes) {
                        throw IllegalStateException("imported model file is missing or has the wrong size")
                    }
                    // Re-hash the private copy before trusting it again.
                    val rehash = sha256Of(file)
                    if (rehash != entry.sha256) throw IllegalStateException("imported model file digest mismatch")
                    loadEngine(file, active, rehash)
                } catch (t: Throwable) {
                    Log.w(TAG, "auto-reload of active model failed: ${t.message}")
                    store.clearActive()
                    setState("error", active, 0, null, null, null, "auto-reload failed: ${t.message}")
                }
            }
        }
    }

    @JvmStatic
    fun stop() {
        try {
            server.stop()
        } catch (_: Throwable) {
        }
        try {
            engine?.close()
        } catch (_: Throwable) {
        }
        engine = null
        executor.shutdownNow()
    }

    // ---- bridge surface used by HostBridge (@JavascriptInterface) ----

    @JvmStatic
    fun engineStateJson(): String = JSONObject()
        .put("state", state)
        .apply {
            stateFile?.let { put("file", it) }
            if (stateBytes > 0) put("bytes", stateBytes)
            stateSha?.let { put("sha256", it) }
            stateModel?.let { put("model", it) }
            stateBackend?.let { put("backend", it) }
            if (stateLoadMs > 0) put("load_ms", stateLoadMs)
            // Capabilities of the ACTIVE engine (LiteRtEngine or
            // LlamaCppEngine) that the web layer's effort control reads
            // (src/effort.ts): the output-token cap, the context-token cap
            // and whether the reasoning template is honored. Think longer
            // (16K context + thinking) is explicitly unsupported where the
            // active engine caps context at 4096 with thinking off (the
            // LiteRT EKV4096 adapter), instead of being silently capped.
            engine?.let {
                put("maxOutputCap", it.maxOutputCap)
                put("maxContextCap", it.maxContextCap)
                put("thinking", it.thinkingSupported)
            }
            stateError?.let { put("error", it) }
        }
        .toString()

    @JvmStatic
    fun listModelsJson(): String = JSONArray().apply {
        for (m in store.listStaged()) {
            put(JSONObject()
                .put("name", m.name)
                .put("display", m.display)
                .put("size", m.size)
                .put("pinned", m.pinned)
                .put("active", m.active))
        }
    }.toString()

    /** Start loading a staged model in the background; returns immediately. */
    @JvmStatic
    fun selectModel(name: String): String {
        if (name.contains('/') || name.contains("..")) {
            return JSONObject().put("started", false).put("error", "invalid model name").toString()
        }
        if (state == "loading") {
            return JSONObject().put("started", false).put("error", "a model load is already running").toString()
        }
        executor.execute {
            try {
                setState("loading", name, 0, null, null, null, null)
                val entry = PinnedManifest.find(name)
                if (entry == null) {
                    throw IllegalStateException("not in the pinned manifest; refusing to load")
                }
                val (file, sha) = store.importToPrivate(name)
                if (file.length() != entry.bytes) {
                    throw IllegalStateException("size mismatch after copy: ${file.length()} != ${entry.bytes}")
                }
                if (sha != entry.sha256) {
                    throw IllegalStateException("sha256 mismatch: computed $sha, pinned ${entry.sha256}")
                }
                Log.i(TAG, "provenance verified for $name (sha256=$sha)")
                store.setActive(name, file.length(), sha)
                loadEngine(file, name, sha)
            } catch (t: Throwable) {
                Log.e(TAG, "model load failed: ${t.message}")
                setState("error", name, 0, null, null, null, t.message ?: "load failed")
            }
        }
        return JSONObject().put("started", true).toString()
    }

    /** The pinned identity for the Rust core, once a verified model is loaded. */
    @JvmStatic
    fun engineIdentityJson(): String {
        val model = stateModel ?: return ""
        val sha = stateSha ?: return ""
        return JSONObject().put("model", model).put("sha256", sha).toString()
    }

    /** Launch the system folder picker so the owner can grant the staging folder. */
    @JvmStatic
    fun pickModelFolder(activity: Activity) {
        val intent = Intent(Intent.ACTION_OPEN_DOCUMENT_TREE)
        intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        try {
            activity.startActivityForResult(intent, TREE_REQUEST)
        } catch (t: Throwable) {
            Log.w(TAG, "no folder picker available: ${t.message}")
        }
    }

    @JvmStatic
    fun onTreeResult(activity: Activity, resultCode: Int, data: Intent?) {
        val uri = data?.data
        if (resultCode != Activity.RESULT_OK || uri == null) return
        try {
            activity.contentResolver.takePersistableUriPermission(
                uri,
                Intent.FLAG_GRANT_READ_URI_PERMISSION,
            )
            store.treeUri = uri
            Log.i(TAG, "staging folder granted: $uri")
        } catch (t: Throwable) {
            Log.w(TAG, "could not persist folder grant: ${t.message}")
        }
    }

    // ---- internals ----

    /** Pick the runtime for a manifest-verified model file by its format. */
    private fun engineFor(file: File): OnDeviceEngine = when {
        file.name.endsWith(".litertlm") -> LiteRtEngine(file.absolutePath, store.cacheDir)
        file.name.endsWith(".gguf") -> LlamaCppEngine(file.absolutePath)
        else -> throw IllegalStateException("unsupported model format: ${file.name}")
    }

    private fun loadEngine(file: File, name: String, sha: String) {
        engine?.close()
        val e = engineFor(file)
        val t0 = System.nanoTime()
        e.load()
        val loadMs = (System.nanoTime() - t0) / 1_000_000
        engine = e
        val model = PinnedManifest.modelId(name, sha)
        setState("ready", name, file.length(), sha, model, e.backendName, null, loadMs)
        Log.i(TAG, "engine ready: model=$model backend=${e.backendName} loadMs=$loadMs")
    }

    private fun modelsJson(): String? {
        val model = stateModel
        val sha = stateSha
        return if (state == "ready" && model != null) {
            val format = stateFile?.let { PinnedManifest.formatOf(it) } ?: "litertlm"
            JSONObject()
                .put("object", "list")
                .put("data", JSONArray().put(JSONObject()
                    .put("id", model)
                    .put("object", "model")
                    .put("created", System.currentTimeMillis() / 1000)
                    .put("owned_by", "vestrum-android-$format")
                    .apply { if (sha != null) put("sha256", sha) }))
                .toString()
        } else {
            null
        }
    }

    private fun setState(
        s: String,
        file: String?,
        bytes: Long,
        sha: String?,
        model: String?,
        backend: String?,
        error: String?,
        loadMs: Long = 0,
    ) {
        state = s
        stateFile = file
        stateBytes = bytes
        stateSha = sha
        stateModel = model
        stateBackend = backend
        stateError = error
        stateLoadMs = loadMs
    }

    private fun sha256Of(file: File): String {
        val digest = java.security.MessageDigest.getInstance("SHA-256")
        file.inputStream().use { input ->
            val buf = ByteArray(1024 * 1024)
            while (true) {
                val n = input.read(buf)
                if (n < 0) break
                digest.update(buf, 0, n)
            }
        }
        return digest.digest().joinToString("") { "%02x".format(it) }
    }
}
