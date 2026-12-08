package org.vestrum.desk.engine

import android.util.Log
import com.google.ai.edge.litertlm.Backend
import com.google.ai.edge.litertlm.Content
import com.google.ai.edge.litertlm.Conversation
import com.google.ai.edge.litertlm.ConversationConfig
import com.google.ai.edge.litertlm.Contents
import com.google.ai.edge.litertlm.Engine
import com.google.ai.edge.litertlm.EngineConfig
import com.google.ai.edge.litertlm.ResponseFormat
import com.google.ai.edge.litertlm.SamplerConfig
import com.google.ai.edge.litertlm.ThinkingConfig
import java.io.File

/**
 * Thin wrapper over the pinned official LiteRT-LM Android Kotlin API
 * (com.google.ai.edge.litertlm:litertlm-android:0.20.1). One Engine per loaded
 * .litertlm file; one fresh Conversation per request, so requests stay
 * independent and no recurrent state carries over between asks. There is no
 * GGUF path in this app — only the LiteRT-LM package format.
 */
class LiteRtEngine(
    private val modelPath: String,
    cacheDir: File,
) : AutoCloseable {
    private val cacheDirPath = cacheDir.absolutePath
    private var engine: Engine? = null

    /** Which LiteRT-LM backend actually loaded (recorded for evidence). */
    var backendName: String = "none"
        private set

    @Synchronized
    fun load() {
        // GPU first (Adreno via litert-gpu); CPU keeps the same .litertlm
        // engine — never a different runtime or model format.
        val backends = listOf<Backend>(Backend.GPU(), Backend.CPU(threadCount = 4))
        var last: Throwable? = null
        for (b in backends) {
            try {
                val cfg = EngineConfig(
                    modelPath = modelPath,
                    backend = b,
                    maxNumTokens = MAX_TOKENS,
                    cacheDir = cacheDirPath,
                )
                val e = Engine(cfg)
                e.initialize()
                engine = e
                backendName = b.name
                Log.i(TAG, "LiteRT-LM engine ready: backend=${b.name} model=$modelPath")
                return
            } catch (t: Throwable) {
                last = t
                Log.w(TAG, "LiteRT-LM backend ${b.name} failed: ${t.message}")
            }
        }
        throw last ?: IllegalStateException("LiteRT-LM engine init failed")
    }

    /**
     * One bounded chat completion. Deterministic sampler (temperature 0,
     * fixed seed from the request), thinking disabled, optional JSON-object
     * response format. Returns the assistant text.
     */
    @Synchronized
    fun complete(
        system: String,
        user: String,
        maxTokens: Int,
        seed: Int,
        jsonObject: Boolean,
    ): String {
        val e = engine ?: throw IllegalStateException("engine not loaded")
        val sampler = SamplerConfig(topK = 1, topP = 1.0, temperature = 0.0, seed = seed)
        fun newConversation(withFormat: Boolean): Conversation = e.createConversation(
            ConversationConfig(
                systemInstruction = Contents.of(system),
                samplerConfig = sampler,
                maxOutputToken = maxTokens.coerceAtMost(MAX_OUTPUT_CAP),
                thinkingConfig = ThinkingConfig(enableThinking = false, thinkingTokenBudget = 0),
                enableResponseFormat = withFormat,
            ),
        )
        var conv = newConversation(jsonObject)
        try {
            return try {
                send(conv, user, jsonObject)
            } catch (t: Throwable) {
                if (jsonObject) {
                    Log.w(TAG, "response-format attempt failed (${t.message}); retrying without it")
                    conv.close()
                    conv = newConversation(false)
                    send(conv, user, false)
                } else {
                    throw t
                }
            }
        } finally {
            try {
                conv.close()
            } catch (_: Throwable) {
            }
        }
    }

    private fun send(conv: Conversation, user: String, jsonObject: Boolean): String {
        // "{}" is the JSON Schema for "any object" — plain json_object mode.
        val rf = if (jsonObject) ResponseFormat.json("{}") else null
        val reply = conv.sendMessage(user, responseFormat = rf)
        return reply.contents.contents
            .filterIsInstance<Content.Text>()
            .joinToString("") { it.text }
    }

    @Synchronized
    override fun close() {
        try {
            engine?.close()
        } catch (_: Throwable) {
        }
        engine = null
    }

    companion object {
        private const val TAG = "vestrum-litert"
        /** EKV4096: the staged package carries an extended KV cache of 4096.
         * The 4,096-token context holds system instructions + evidence +
         * the current question (+ any permitted history) + the output
         * reserve; Think's 1,024-token reserve does not fit the cap below,
         * which is why the web layer disables that level on this adapter. */
        const val MAX_TOKENS = 4096
        /** The product bound for one reply (src/splashPolicy.ts max_tokens). */
        const val MAX_OUTPUT_CAP = 256
        /** The reasoning template is off in this adapter; requests asking
         * for thinking are not honored (the UI disables that effort level). */
        const val THINKING_SUPPORTED = false
    }
}
