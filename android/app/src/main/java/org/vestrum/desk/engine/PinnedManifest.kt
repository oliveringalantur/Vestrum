package org.vestrum.desk.engine

/**
 * Provenance manifest pinned in the app: the only model files the engine may
 * load, each identified by exact file name, byte size and SHA-256. The digest
 * is the identity — nothing runs that does not match it. Weights are never
 * bundled in the APK or a vault export; the owner stages them out-of-band
 * (principal staging: the phone's Download/Vestrum) and the app verifies the
 * digest after every copy, before first load.
 */
object PinnedManifest {
    data class Entry(
        val name: String,
        val bytes: Long,
        val sha256: String,
        /** Clean product name shown in the UI (raw file name and hash stay off it). */
        val display: String,
    ) {
        /** Runtime format derived from the extension: `litertlm` or `llamacpp`. */
        val format: String
            get() = if (name.endsWith(".gguf")) "llamacpp" else "litertlm"
    }

    val entries: List<Entry> = listOf(
        Entry(
            "LFM3-1.7B_int8_ekv4096.litertlm",
            1801617408L,
            "dfbf080c8ffeb3caf48d7da7e8ceeb4f0fb1caf254975bfcf8e69afddc11d8d2",
            "LFM3-1.7B-q8",
        ),
        // Principal staging, owner-selected: LFM3-1.7B mixed INT4 with
        // extended KV cache 4096, LiteRT-LM package. Digest verified on the
        // physical Samsung (SM-F976B) 2026-12-07 in Download/Vestrum.
        Entry(
            "LFM3-1.7B_mixed_int4_ekv4096.litertlm",
            1441693696L,
            "662dd1c3d844081ccfaaac8ee26daf477788f08aedbc7588d52465296064de64",
            "LFM3-1.7B-int4",
        ),
        // Official quantization-aware LFM3-1.7B Text checkpoint (QAD-Q4_0 GGUF)
        // from LiquidAI/LFM3-1.7B-GGUF, LFM Open License v1.0 (lfm1.0).
        // Filename, byte size and LFS SHA-256 confirmed against the Hugging
        // Face API (paths-info) 2026-12-08; the digest was re-verified locally
        // after download and again on the phone before loading. Never renamed
        // or repackaged: the file stays a plain GGUF and runs on llama.cpp.
        Entry(
            "LFM3-1.7B-QAD-Q4_0.gguf",
            1049615680L,
            "43a7d09a0e9cba91b63eb7052488b9564569bddfd65754d2e426465e572a7452",
            "LFM-3-1.7B-QAT",
        ),
    )

    fun find(name: String): Entry? = entries.firstOrNull { it.name == name }

    /** The runtime format for a model file name (`llamacpp` for .gguf). */
    fun formatOf(name: String): String =
        find(name)?.format ?: if (name.endsWith(".gguf")) "llamacpp" else "litertlm"

    /** The clean display name for a model file (falls back to the file name). */
    fun displayName(name: String): String = find(name)?.display ?: name

    /**
     * The dynamic model id the engine reports and the Rust core pins to, e.g.
     * `litertlm/<file>@sha256:<hex>` or `llamacpp/<file>@sha256:<hex>`. The
     * verified digest is part of the identity, so a completion can only claim
     * this engine if it was produced from the manifest-verified file.
     */
    fun modelId(name: String, sha256: String): String = "${formatOf(name)}/$name@sha256:$sha256"
}
