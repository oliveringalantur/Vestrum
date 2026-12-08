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
     * Locate a pinned EmbeddingGemma 2 embedding model for the on-device
     * vector index (ING-598 / VADR-018) and stage it into app-private
     * storage. Never requests new permissions and never downloads anything:
     *
     * 1. `modelsDir` (`filesDir/models`) is checked first via
     *    [EmbeddingManifest.pickStaged]; an already-private copy is returned
     *    as-is (its digest is re-verified by
     *    [org.vestrum.desk.store.EmbeddingRunner.verifyAndLoad] before load).
     * 2. Otherwise the already-granted SAF `treeUri` (and the direct
     *    `Download/Vestrum` fallback, same as [listStaged]) is probed for a
     *    file whose exact name AND byte size match an [EmbeddingManifest.Entry]
     *    (an NPU-specialized entry is preferred when a native library dir is
     *    available). The file is copied atomically (`*.tmp` -> rename) into
     *    `modelsDir` while streaming SHA-256; a digest mismatch deletes the
     *    partial copy and fails closed.
     *
     * Returns the verified `File`, or null cleanly when no pinned embedding
     * model is staged. Never throws.
     */
    fun findOrStageEmbeddingModel(): File? {
        try {
            val nativeLibDir = context.applicationInfo?.nativeLibraryDir
            // 1) already private
            EmbeddingManifest.pickStaged(modelsDir, nativeLibDir)?.let { entry ->
                val f = File(modelsDir, entry.fileName)
                if (f.isFile) {
                    Log.i(TAG, "embedding model already private: ${entry.fileName}")
                    return f
                }
            }
            // 2) discover staged candidates in the granted folder / direct path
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
            if (found.isEmpty()) return null
            // Prefer the NPU build when a native library dir is available,
            // mirroring EmbeddingManifest.pickStaged.
            val entry = if (nativeLibDir != null) {
                found.values.firstOrNull { it.npuTarget != null && it.modality == EmbeddingManifest.Modality.TEXT }
                    ?: found.values.firstOrNull { it.modality == EmbeddingManifest.Modality.TEXT }
                    ?: found.values.first()
            } else {
                found.values.firstOrNull { it.npuTarget == null && it.modality == EmbeddingManifest.Modality.TEXT }
                    ?: found.values.firstOrNull { it.modality == EmbeddingManifest.Modality.TEXT }
                    ?: found.values.first()
            }
            val src = documentUriFor(entry.fileName)
            if (src == null) {
                Log.w(TAG, "embedding model ${entry.fileName} vanished from the staging folder")
                return null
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
                Log.w(TAG, "embedding staging copy failed: ${t.message}")
                return null
            }
            val sha = digest.digest().joinToString("") { "%02x".format(it) }
            if (!sha.equals(entry.sha256, ignoreCase = true)) {
                part.delete()
                Log.w(TAG, "embedding sha256 mismatch for ${entry.fileName}: $sha")
                return null
            }
            val final = File(modelsDir, entry.fileName)
            if (final.exists()) final.delete()
            if (!part.renameTo(final)) {
                part.delete()
                Log.w(TAG, "could not promote ${entry.fileName}")
                return null
            }
            Log.i(TAG, "staged embedding model ${entry.fileName} (${final.length()} bytes) sha256=$sha")
            return final
        } catch (t: Throwable) {
            Log.w(TAG, "findOrStageEmbeddingModel failed fail-safe: ${t.message}")
            return null
        }
    }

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
