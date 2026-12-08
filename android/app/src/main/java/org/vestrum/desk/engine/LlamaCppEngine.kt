package org.vestrum.desk.engine

import android.util.Log
import org.json.JSONObject

/**
 * Native llama.cpp engine (arm64-v8a JNI, libvestrumllama) for
 * manifest-verified official `.gguf` checkpoints such as the LFM3-1.7B QAD-Q4_0
 * GGUF. The file is loaded as a plain GGUF — never renamed or repackaged.
 *
 * Per request the prompt is rendered with the model's own chat template
 * (thinking honored per request via `chat_template_kwargs`, matching the
 * product's `enable_thinking` flag), sampled deterministically (temperature 0
 * + the request seed), capped at [MAX_OUTPUT_CAP] output tokens, and run in a
 * context that grows on demand up to [MAX_CONTEXT_CAP] (16K) — so the
 * "Think longer" effort (16K context, thinking on, 4096-token output budget)
 * works on the qualification handset with LFM-3-1.7B-QAT. The reply carries a
 * truthful finish_reason ("stop" on EOS, "length" on the cap). Unlike the
 * LiteRT-LM path this engine supports true token streaming:
 * [completeStreaming] delivers each detokenized piece as it is generated.
 */
class LlamaCppEngine(private val modelPath: String) : OnDeviceEngine {
    private var handle: Long = 0L

    override var backendName: String = "none"
        private set

    override val supportsStreaming: Boolean = true

    override val maxOutputCap: Int = MAX_OUTPUT_CAP

    /** 16K context: the largest context this engine will create on demand. */
    override val maxContextCap: Int = MAX_CONTEXT_CAP

    /** The reasoning template is honored per request ([thinking]). */
    override val thinkingSupported: Boolean = THINKING_SUPPORTED

    @Synchronized
    override fun load() {
        if (handle != 0L) return
        val h = nativeLoad(modelPath, MAX_TOKENS, THREADS)
        if (h == 0L) throw IllegalStateException("llama.cpp could not load $modelPath")
        handle = h
        backendName = nativeBackend(h)
        Log.i(TAG, "llama.cpp engine ready: backend=$backendName model=$modelPath")
    }

    @Synchronized
    override fun complete(
        system: String,
        user: String,
        maxTokens: Int,
        seed: Int,
        jsonObject: Boolean,
        thinking: Boolean,
    ): Completion {
        val raw = nativeComplete(requireHandle(), system, user, cap(maxTokens), seed, jsonObject, thinking, null)
        return parseCompletion(raw)
    }

    @Synchronized
    override fun completeStreaming(
        system: String,
        user: String,
        maxTokens: Int,
        seed: Int,
        jsonObject: Boolean,
        thinking: Boolean,
        onToken: (String) -> Unit,
    ): Completion {
        val sink = object : TokenSink {
            override fun onToken(piece: String) {
                onToken(piece)
            }
        }
        val raw = nativeComplete(requireHandle(), system, user, cap(maxTokens), seed, jsonObject, thinking, sink)
        return parseCompletion(raw)
    }

    @Synchronized
    override fun close() {
        if (handle != 0L) {
            try {
                nativeClose(handle)
            } catch (_: Throwable) {
            }
            handle = 0L
        }
    }

    private fun requireHandle(): Long =
        handle.takeIf { it != 0L } ?: throw IllegalStateException("engine not loaded")

    private fun cap(maxTokens: Int): Int = maxTokens.coerceIn(1, MAX_OUTPUT_CAP)

    private fun parseCompletion(raw: String): Completion {
        val o = JSONObject(raw)
        if (o.has("error")) throw IllegalStateException("llama.cpp: ${o.getString("error")}")
        return Completion(
            o.getString("content"),
            o.getString("finish_reason"),
            o.optInt("prompt_tokens", 0),
            o.optInt("completion_tokens", 0),
        )
    }

    /** Receives generated token pieces from native code while streaming. */
    interface TokenSink {
        fun onToken(piece: String)
    }

    // Native methods declared at class level so JNI binds
    // Java_org_vestrum_desk_engine_LlamaCppEngine_native* directly.
    /** Loads the GGUF and creates the context; 0 on failure. */
    private external fun nativeLoad(modelPath: String, nCtx: Int, nThreads: Int): Long

    /** Backend description actually in use (CPU variant, threads). */
    private external fun nativeBackend(handle: Long): String

    /**
     * One bounded completion. Returns a JSON string with content,
     * finish_reason, prompt_tokens, completion_tokens. When [sink] is not
     * null, each generated piece is also delivered to sink.onToken as soon
     * as it is produced (true token streaming). [thinking] enables the
     * model's reasoning template; the context grows on demand up to 16K.
     */
    private external fun nativeComplete(
        handle: Long,
        system: String,
        user: String,
        maxTokens: Int,
        seed: Int,
        jsonObject: Boolean,
        thinking: Boolean,
        sink: TokenSink?,
    ): String

    private external fun nativeClose(handle: Long)

    companion object {
        private const val TAG = "vestrum-llamacpp"
        /** Initial bounded context (tokens); grows on demand up to MAX_CONTEXT_CAP. */
        const val MAX_TOKENS = 4096
        /** Largest context this engine creates on demand (Think longer: 16K). */
        const val MAX_CONTEXT_CAP = 16384
        /** Output-token cap for one reply (Think longer's budget). */
        const val MAX_OUTPUT_CAP = 4096
        /** The reasoning template is honored per request. */
        const val THINKING_SUPPORTED = true
        /** Generation threads on the big cores of the qualification handset (prefill uses up to 8 cores in native). */
        private val THREADS = Runtime.getRuntime().availableProcessors().coerceIn(4, 6)

        init {
            System.loadLibrary("vestrumllama")
        }
    }
}
