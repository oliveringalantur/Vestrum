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
    data class Entry(val name: String, val bytes: Long, val sha256: String)

    val entries: List<Entry> = listOf(
        Entry(
            "LFM3-1.7B_int8_ekv4096.litertlm",
            1801617408L,
            "dfbf080c8ffeb3caf48d7da7e8ceeb4f0fb1caf254975bfcf8e69afddc11d8d2",
        ),
        // Principal staging, owner-selected: LFM3-1.7B mixed INT4 with
        // extended KV cache 4096, LiteRT-LM package. Digest verified on the
        // physical Samsung (SM-F976B) 2026-12-07 in Download/Vestrum.
        Entry(
            "LFM3-1.7B_mixed_int4_ekv4096.litertlm",
            1441693696L,
            "662dd1c3d844081ccfaaac8ee26daf477788f08aedbc7588d52465296064de64",
        ),
    )

    fun find(name: String): Entry? = entries.firstOrNull { it.name == name }

    /**
     * The dynamic model id the engine reports and the Rust core pins to. The
     * verified digest is part of the identity, so a completion can only claim
     * this engine if it was produced from the manifest-verified file.
     */
    fun modelId(name: String, sha256: String): String = "litertlm/$name@sha256:$sha256"
}
