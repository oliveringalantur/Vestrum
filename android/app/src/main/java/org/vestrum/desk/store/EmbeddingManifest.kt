package org.vestrum.desk.store

import java.io.File

/**
 * Pinned provenance manifest for the on-device EmbeddingGemma 2 embedding
 * runtime (ING-598 / VADR-018). The only model files the embedding engine may
 * load, each identified by exact file name, byte size and SHA-256 — the
 * digest is the identity, nothing runs that does not match it
 * ([EmbeddingRunner.verifyAndLoad] verifies size + streaming digest before the
 * engine opens the file). Weights are never bundled in the APK; the owner
 * stages them out-of-band and the app verifies after every copy.
 *
 * Digests, byte sizes, license (Apache-2.0, ungated) and prompts verified
 * 2026-12-08 against the HuggingFace API for `google/embeddinggemma-2`:
 *   - embeddinggemma-2-text-270m.litertlm
 *       164626432 bytes, sha256 2d079ee2f6f066b1f368e8d7c819f55214eaef1d0513b312321901f30ab286fb
 *   - embeddinggemma-2-text-270m_Qualcomm_SM8850.litertlm
 *       202293248 bytes, sha256 72992b649c812ae9e30ffa9ad88fc662e649f7b643500d28051fbd457ad0d22a
 *   - embeddinggemma-2-text-vision-440m.litertlm
 *       387710976 bytes, sha256 92dcbea108899e5d6e30d919b0744f90d9967e80c67a4ab5503ac16d54f62eb0
 *   - embeddinggemma-2-text-vision-440m_Qualcomm_SM8850.litertlm
 *       462536704 bytes, sha256 661369235aa9fc23cf04a213d4e445c4634073832279f5a261ed22650a8ebc5b
 */
object EmbeddingManifest {

    /** Default Matryoshka output dimension (configurable up to [MAX_DIM]). */
    const val DEFAULT_DIM = 256

    /** Maximum Matryoshka output dimension of the EmbeddingGemma 2 family. */
    const val MAX_DIM = 768

    /** Input modality a manifest entry serves. */
    enum class Modality { TEXT, TEXT_VISION }

    /**
     * One pinned model file. [npuTarget] is the Qualcomm SoC tag for the
     * NPU-specialized build (`"SM8850"`), or null for the generic build that
     * only runs on GPU/CPU.
     */
    data class Entry(
        val fileName: String,
        val bytes: Long,
        val sha256: String,
        /** Clean product name shown in the UI (raw file name and hash stay off it). */
        val displayName: String,
        val modality: Modality,
        val npuTarget: String?,
    ) {
        /** Model base name used in [encoderId] (file name without extension). */
        val modelName: String
            get() = fileName.removeSuffix(".litertlm")
    }

    val entries: List<Entry> = listOf(
        Entry(
            "embeddinggemma-2-text-270m.litertlm",
            164626432L,
            "2d079ee2f6f066b1f368e8d7c819f55214eaef1d0513b312321901f30ab286fb",
            "EmbeddingGemma 2 270M (text)",
            Modality.TEXT,
            null,
        ),
        Entry(
            "embeddinggemma-2-text-270m_Qualcomm_SM8850.litertlm",
            202293248L,
            "72992b649c812ae9e30ffa9ad88fc662e649f7b643500d28051fbd457ad0d22a",
            "EmbeddingGemma 2 270M (text, SM8850 NPU)",
            Modality.TEXT,
            "SM8850",
        ),
        Entry(
            "embeddinggemma-2-text-vision-440m.litertlm",
            387710976L,
            "92dcbea108899e5d6e30d919b0744f90d9967e80c67a4ab5503ac16d54f62eb0",
            "EmbeddingGemma 2 440M (text+vision)",
            Modality.TEXT_VISION,
            null,
        ),
        Entry(
            "embeddinggemma-2-text-vision-440m_Qualcomm_SM8850.litertlm",
            462536704L,
            "661369235aa9fc23cf04a213d4e445c4634073832279f5a261ed22650a8ebc5b",
            "EmbeddingGemma 2 440M (text+vision, SM8850 NPU)",
            Modality.TEXT_VISION,
            "SM8850",
        ),
    )

    /** Find a manifest entry by exact file name. */
    fun findByFileName(fileName: String): Entry? = entries.firstOrNull { it.fileName == fileName }

    /**
     * Canonical encoder id recorded in the store's `embedding_jobs` /
     * `occurrence_embeddings` rows for one manifest entry at one Matryoshka
     * output dimension, e.g. `embeddinggemma-2-text-270m@256d`. The id is what
     * ties stored vectors to the exact pinned model + dimension, so vectors
     * from different models or dims never mix in one search.
     */
    fun encoderId(entry: Entry, dim: Int = DEFAULT_DIM): String = "${entry.modelName}@${dim}d"

    /**
     * Official asymmetric retrieval query prompt for EmbeddingGemma 2
     * (`google/embeddinggemma-2` `config_sentence_transformers.json`):
     * `"task: search result | query: " + query`.
     */
    fun formatQuery(query: String): String = "task: search result | query: " + query

    /**
     * Official asymmetric retrieval document prompt for EmbeddingGemma 2:
     * `"title: " + (subject.ifBlank { "none" }) + " | text: " + chunkText`.
     */
    fun formatDocument(subject: String, text: String): String =
        "title: " + (if (subject.isBlank()) "none" else subject) + " | text: " + text

    /**
     * Whether Qualcomm NPU dispatch is actually available at runtime: the
     * NPU-specialized `.litertlm` builds need the QNN dispatch native library
     * (`libLiteRtDispatch_Qualcomm.so`) inside the app's native library dir.
     * Our APK does not bundle it, so when it is absent the NPU-specialized
     * file cannot load and the generic GPU/CPU build must be preferred
     * instead (measured on the physical Fold: generic loads cleanly on the
     * Adreno GPU while the NPU-only file fails).
     */
    fun npuDispatchAvailable(nativeLibraryDir: String?): Boolean =
        nativeLibraryDir != null &&
            File(nativeLibraryDir, "libLiteRtDispatch_Qualcomm.so").isFile

    /**
     * Priority rank of one entry under [preferNpu]: 0 = the preferred build
     * (NPU-specialized text when [preferNpu], generic text otherwise), 1 =
     * the other text build, 2 = anything else (vision variants). Stable for
     * equal ranks via the manifest declaration order in [entries].
     */
    private fun priorityOf(entry: Entry, preferNpu: Boolean): Int = when {
        entry.modality == Modality.TEXT &&
            (if (preferNpu) entry.npuTarget != null else entry.npuTarget == null) -> 0
        entry.modality == Modality.TEXT -> 1
        else -> 2
    }

    /** Order [list] into load-priority order (see [priorityOf]). */
    fun orderEntries(list: List<Entry>, preferNpu: Boolean): List<Entry> = list.sortedWith(
        compareBy({ priorityOf(it, preferNpu) }, { entries.indexOf(it) }),
    )

    /**
     * ALL staged manifest files in [dir] (present with the exact pinned byte
     * size) in load-priority order — the multi-candidate fallback chain. When
     * [preferNpu] is true the NPU-specialized text build comes first, then
     * the generic text build, then anything else; otherwise the generic
     * build comes first (it is the one that actually loads when the QNN
     * dispatch library is not bundled in the APK). Returns an empty list when
     * nothing pinned is staged. The digest itself is verified later, before
     * load, by [EmbeddingRunner.verifyAndLoad].
     */
    fun orderedStaged(dir: File, preferNpu: Boolean): List<Entry> {
        val present = entries.filter { entry ->
            val f = File(dir, entry.fileName)
            f.isFile && f.length() == entry.bytes
        }
        return orderEntries(present, preferNpu)
    }

    /**
     * Pick the best staged manifest entry in [dir]: the first element of
     * [orderedStaged] under the actual NPU dispatch availability
     * ([npuDispatchAvailable]) — an NPU-specialized entry only when the QNN
     * dispatch library is really present, otherwise the generic text-only
     * entry. Files that are absent or not exactly the pinned byte size are
     * skipped (the digest itself is verified later, before load, by
     * [EmbeddingRunner.verifyAndLoad]). Returns null when nothing pinned is
     * staged — the runtime then stays unavailable and never loads anything.
     */
    fun pickStaged(dir: File, nativeLibraryDir: String?): Entry? =
        orderedStaged(dir, npuDispatchAvailable(nativeLibraryDir)).firstOrNull()
}
