package org.vestrum.desk.engine

/** One bounded on-device completion result. */
data class Completion(
    val content: String,
    /** Truthful stop reason: "stop" (EOS) or "length" (output cap hit). */
    val finishReason: String,
    val promptTokens: Int,
    val completionTokens: Int,
)

/**
 * A manifest-verified on-device model runtime. Two implementations exist:
 * [LiteRtEngine] for `.litertlm` LiteRT-LM packages and [LlamaCppEngine] for
 * official `.gguf` checkpoints (native llama.cpp). Both load only after the
 * model file's SHA-256 matched [PinnedManifest], and both report the backend
 * they actually ran on.
 */
interface OnDeviceEngine : AutoCloseable {
    /** Human-readable backend actually in use (recorded for evidence). */
    val backendName: String

    /** True when the engine can emit tokens as they are generated. */
    val supportsStreaming: Boolean

    /** Output-token cap for one reply; reported to the web effort control. */
    val maxOutputCap: Int

    /** Whether this engine honors the reasoning (thinking) template. */
    val thinking: Boolean

    /** Load the verified model file; throws on failure. */
    fun load()

    /** One bounded, deterministic completion (buffered reply). */
    fun complete(
        system: String,
        user: String,
        maxTokens: Int,
        seed: Int,
        jsonObject: Boolean,
    ): Completion

    /**
     * The same completion with true token streaming: [onToken] is invoked with
     * each detokenized piece as soon as it is generated. Only called when
     * [supportsStreaming] is true; otherwise throws.
     */
    fun completeStreaming(
        system: String,
        user: String,
        maxTokens: Int,
        seed: Int,
        jsonObject: Boolean,
        onToken: (String) -> Unit,
    ): Completion {
        throw UnsupportedOperationException("streaming not supported by this engine")
    }

    override fun close()
}
