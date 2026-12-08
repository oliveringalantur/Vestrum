package org.vestrum.desk.engine

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import android.util.Log
import org.json.JSONObject
import org.vestrum.desk.store.EmbeddingManifest
import java.io.File
import java.security.MessageDigest

data class StagedModel(
    val name: String,
    /** Clean product name from the pinned manifest. */
    val display: String,
    val size: Long,
    val pinned: Boolean,
    val active: Boolean,
)

/**
 * Staging folder access for the model picker. Zero storage permissions: the
 * owner grants the staging folder once through the system folder picker (SAF
 * ACTION_OPEN_DOCUMENT_TREE, persisted), e.g. the phone's Download/Vestrum.
 * A direct-path probe of that well-known directory is also attempted (some
 * builds still allow it); scoped storage normally refuses it and SAF is used.
 *
 * Every import copies into app-private storage and hashes while copying; the
 * digest is checked against [PinnedManifest] before anything loads. Both
 * `.litertlm` (LiteRT-LM) and `.gguf` (llama.cpp) staged files are listed —
 * except pinned embedding models (EmbeddingGemma 2), which are retrieval
 * infrastructure and never appear in the chat LLM picker (ING-598 / VADR-018;
 * see [findOrStageEmbeddingModel]).
 */
class ModelStore(private val context: Context) {
    private val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
    val modelsDir = File(context.filesDir, "models").apply { mkdirs() }
    val cacheDir = File(context.cacheDir, "litertlm").apply { mkdirs() }

    var treeUri: Uri?
        get() = prefs.getString("tree_uri", null)?.let { Uri.parse(it) }
        set(value) = prefs.edit().putString("tree_uri", value?.toString()).apply()

    fun activeName(): String? = prefs.getString("active_name", null)
    fun activeSha256(): String? = prefs.getString("active_sha256", null)

    fun setActive(name: String, bytes: Long, sha256: String) {
        prefs.edit()
            .putString("active_name", name)
            .putString("active_bytes", bytes.toString())
            .putString("active_sha256", sha256)
            .apply()
        JSONObject()
            .put("name", name)
            .put("bytes", bytes)
            .put("sha256", sha256)
            .put("model", PinnedManifest.modelId(name, sha256))
            .put("imported_at", System.currentTimeMillis())
            .let { File(modelsDir, "active.json").writeText(it.toString()) }
    }

    fun clearActive() {
        prefs.edit()
            .remove("active_name")
            .remove("active_bytes")
            .remove("active_sha256")
            .apply()
    }

    fun listStaged(): List<StagedModel> {
        val out = LinkedHashMap<String, StagedModel>()
        treeUri?.let { tree ->
            try {
                val children = DocumentsContract.buildChildDocumentsUriUsingTree(
                    tree,
                    DocumentsContract.getTreeDocumentId(tree),
                )
                context.contentResolver.query(
                    children,
                    arrayOf(
                        DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                        DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                        DocumentsContract.Document.COLUMN_SIZE,
                    ),
                    null, null, null,
                )?.use { c ->
                    while (c.moveToNext()) {
                        val name = c.getString(1) ?: continue
                        if (!isChatModelFile(name)) continue
                        val size = c.getLong(2)
                        val pinned = PinnedManifest.find(name)?.let { it.bytes == size } == true
                        out[name] = StagedModel(name, PinnedManifest.displayName(name), size, pinned, name == activeName())
                    }
                }
            } catch (t: Throwable) {
                Log.w(TAG, "SAF listing failed: ${t.message}")
            }
        }
        try {
            File(STAGING_DIR).listFiles()
                ?.filter { it.isFile && isChatModelFile(it.name) }
                ?.forEach { f ->
                    if (!out.containsKey(f.name)) {
                        val pinned = PinnedManifest.find(f.name)?.let { it.bytes == f.length() } == true
                        out[f.name] = StagedModel(f.name, PinnedManifest.displayName(f.name), f.length(), pinned, f.name == activeName())
                    }
                }
        } catch (t: Throwable) {
            Log.i(TAG, "direct staging path refused (scoped storage, expected): ${t.message}")
        }
        try {
            modelsDir.listFiles()
                ?.filter { it.isFile && isChatModelFile(it.name) }
                ?.forEach { f ->
                    if (!out.containsKey(f.name)) {
                        val pinned = PinnedManifest.find(f.name)?.let { it.bytes == f.length() } == true
                        out[f.name] = StagedModel(f.name, PinnedManifest.displayName(f.name), f.length(), pinned, f.name == activeName())
                    }
                }
        } catch (t: Throwable) {
            Log.w(TAG, "private models listing failed: ${t.message}")
        }
        return out.values.toList()
    }

    private fun documentUriFor(name: String): Uri? {
        treeUri?.let { tree ->
            val children = DocumentsContract.buildChildDocumentsUriUsingTree(
                tree,
                DocumentsContract.getTreeDocumentId(tree),
            )
            context.contentResolver.query(
                children,
                arrayOf(
                    DocumentsContract.Document.COLUMN_DOCUMENT_ID,
                    DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                ),
                null, null, null,
            )?.use { c ->
                while (c.moveToNext()) {
                    if (c.getString(1) == name) {
                        return DocumentsContract.buildDocumentUriUsingTree(tree, c.getString(0))
                    }
                }
            }
        }
        val direct = File("$STAGING_DIR/$name")
        if (direct.isFile) return Uri.fromFile(direct)
        return null
    }

    /**
     * Copy a staged file into app-private storage, hashing while copying, then
     * atomically promote it. Returns the promoted file and its SHA-256.
     */
    fun importToPrivate(name: String): Pair<File, String> {
        val existing = File(modelsDir, name)
        val pinned = PinnedManifest.find(name)
        if (existing.isFile && pinned != null && existing.length() == pinned.bytes) {
            val digest = MessageDigest.getInstance("SHA-256")
            existing.inputStream().use { input ->
                val buf = ByteArray(1024 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n < 0) break
                    digest.update(buf, 0, n)
                }
            }
            val sha = digest.digest().joinToString("") { "%02x".format(it) }
            if (sha == pinned.sha256) {
                Log.i(TAG, "verified private copy $name (${existing.length()} bytes) sha256=$sha")
                return existing to sha
            }
        }
        val src = documentUriFor(name)
            ?: throw IllegalStateException("model file is not in the granted folder")
        val part = File(modelsDir, "$name.part")
        val digest = MessageDigest.getInstance("SHA-256")
        context.contentResolver.openInputStream(src).use { input ->
            checkNotNull(input) { "cannot open $name" }
            part.outputStream().use { output ->
                val buf = ByteArray(1024 * 1024)
                while (true) {
                    val n = input.read(buf)
                    if (n < 0) break
                    digest.update(buf, 0, n)
                    output.write(buf, 0, n)
                }
            }
        }
        val final = File(modelsDir, name)
        if (final.exists()) final.delete()
        if (!part.renameTo(final)) throw IllegalStateException("could not promote $name")
        val sha = digest.digest().joinToString("") { "%02x".format(it) }
        Log.i(TAG, "imported $name (${final.length()} bytes) sha256=$sha")
        return final to sha
    }

    /**
     * Locate ALL pinned EmbeddingGemma 2 embedding model candidates for the
     * on-device vector index (ING-598 / VADR-018), staged into app-private
     * storage in load-priority order, so the runtime can fall back from an
     * NPU-specialized build to the generic build (see
     * [findOrStageEmbeddingModels]). Never requests new permissions and never
     * downloads anything:
     *
     * 1. `modelsDir` (`filesDir/models`) is checked first via
     *    [EmbeddingManifest.orderedStaged]; every already-private candidate is
     *    returned as-is (its digest is re-verified by
     *    [org.vestrum.desk.store.EmbeddingRunner.verifyAndLoad] before load).
     * 2. Otherwise the already-granted SAF `treeUri` (and the direct
     *    `Download/Vestrum` fallback, same as [listStaged]) is probed for
     *    EVERY file whose exact name AND byte size match an
     *    [EmbeddingManifest.Entry]. Each is copied atomically (`*.tmp` ->
     *    rename) into `modelsDir` while streaming SHA-256; a digest mismatch
     *    deletes the partial copy and skips that candidate (fail closed).
     *
     * Priority order follows [EmbeddingManifest.orderEntries] with
     * `preferNpu = EmbeddingManifest.npuDispatchAvailable(nativeLibraryDir)`:
     * when the QNN dispatch library (`libLiteRtDispatch_Qualcomm.so`) is NOT
     * bundled in the APK, the generic `embeddinggemma-2-text-270m.litertlm`
     * comes FIRST so it loads immediately on the Adreno GPU instead of
     * wasting time failing on an NPU-only `.litertlm`.
     *
     * Returns the verified staged `File`s in priority order (possibly empty,
     * possibly more than one); never throws.
     */
    fun findOrStageEmbeddingModels(): List<File> {
        try {
            val nativeLibDir = context.applicationInfo?.nativeLibraryDir
            val preferNpu = EmbeddingManifest.npuDispatchAvailable(nativeLibDir)
            // 1) already private: every staged candidate in priority order
            val privateOrdered = EmbeddingManifest.orderedStaged(modelsDir, preferNpu)
            if (privateOrdered.isNotEmpty()) {
                val out = privateOrdered.map { File(modelsDir, it.fileName) }.filter { it.isFile }
                if (out.isNotEmpty()) {
                    Log.i(TAG, "embedding models already private: ${out.map { it.name }}")
                    return out
                }
            }
            // 2) discover ALL staged candidates in the granted folder / direct path
            val found = LinkedHashMap<String, EmbeddingManifest.Entry>()
            treeUri?.let { tree ->
                try {
                    val children = DocumentsContract.buildChildDocumentsUriUsingTree(
                        tree,
                        DocumentsContract.getTreeDocumentId(tree),
                    )
                    context.contentResolver.query(
                        children,
                        arrayOf(
                            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
                            DocumentsContract.Document.COLUMN_SIZE,
                        ),
                        null, null, null,
                    )?.use { c ->
                        while (c.moveToNext()) {
                            val name = c.getString(0) ?: continue
                            val entry = EmbeddingManifest.findByFileName(name) ?: continue
                            if (c.getLong(1) == entry.bytes) found.putIfAbsent(name, entry)
                        }
                    }
                } catch (t: Throwable) {
                    Log.w(TAG, "SAF embedding probe failed: ${t.message}")
                }
            }
            try {
                File(STAGING_DIR).listFiles()?.forEach { f ->
                    if (f.isFile) {
                        val entry = EmbeddingManifest.findByFileName(f.name) ?: return@forEach
                        if (f.length() == entry.bytes) found.putIfAbsent(f.name, entry)
                    }
                }
            } catch (t: Throwable) {
                Log.i(TAG, "direct staging embedding probe refused (scoped storage, expected): ${t.message}")
            }
            if (found.isEmpty()) return emptyList()
            val ordered = EmbeddingManifest.orderEntries(found.values.toList(), preferNpu)
            val out = mutableListOf<File>()
            for (entry in ordered) {
                val src = documentUriFor(entry.fileName)
                if (src == null) {
                    Log.w(TAG, "embedding model ${entry.fileName} vanished from the staging folder")
                    continue
                }
                // Copy atomically while hashing; reject and delete on digest mismatch.
                val part = File(modelsDir, entry.fileName + ".tmp")
                val digest = MessageDigest.getInstance("SHA-256")
                try {
                    context.contentResolver.openInputStream(src).use { input ->
                        checkNotNull(input) { "cannot open ${entry.fileName}" }
                        part.outputStream().use { output ->
                            val buf = ByteArray(1024 * 1024)
                            while (true) {
                                val n = input.read(buf)
                                if (n < 0) break
                                digest.update(buf, 0, n)
                                output.write(buf, 0, n)
                            }
                        }
                    }
                } catch (t: Throwable) {
                    part.delete()
                    Log.w(TAG, "embedding staging copy failed for ${entry.fileName}: ${t.message}")
                    continue
                }
                val sha = digest.digest().joinToString("") { "%02x".format(it) }
                if (!sha.equals(entry.sha256, ignoreCase = true)) {
                    part.delete()
                    Log.w(TAG, "embedding sha256 mismatch for ${entry.fileName}: $sha")
                    continue
                }
                val final = File(modelsDir, entry.fileName)
                if (final.exists()) final.delete()
                if (!part.renameTo(final)) {
                    part.delete()
                    Log.w(TAG, "could not promote ${entry.fileName}")
                    continue
                }
                Log.i(TAG, "staged embedding model ${entry.fileName} (${final.length()} bytes) sha256=$sha")
                out.add(final)
            }
            return out
        } catch (t: Throwable) {
            Log.w(TAG, "findOrStageEmbeddingModels failed fail-safe: ${t.message}")
            return emptyList()
        }
    }

    /**
     * Locate a pinned EmbeddingGemma 2 embedding model for the on-device
     * vector index (ING-598 / VADR-018) and stage it into app-private
     * storage. Compatibility wrapper over [findOrStageEmbeddingModels]:
     * returns the first (highest-priority) verified staged candidate, or
     * null cleanly when no pinned embedding model is staged. Never throws.
     */
    fun findOrStageEmbeddingModel(): File? = findOrStageEmbeddingModels().firstOrNull()

    companion object {
        private const val TAG = "vestrum-modelstore"
        private const val PREFS = "vestrum_engine"
        /** Principal staging location on the phone. */
        const val STAGING_DIR = "/storage/emulated/0/Download/Vestrum"

        /** Staged model files: LiteRT-LM packages and official GGUF checkpoints. */
        fun isModelFile(name: String): Boolean =
            name.endsWith(".litertlm") || name.endsWith(".gguf")

        /**
         * Staged files that may appear in the chat LLM picker: every staged
         * model file EXCEPT pinned embedding models (EmbeddingGemma 2
         * `.litertlm`), which are retrieval infrastructure, never selectable
         * chat LLMs (ING-598 / VADR-018).
         */
        fun isChatModelFile(name: String): Boolean =
            isModelFile(name) && EmbeddingManifest.findByFileName(name) == null
    }
}
