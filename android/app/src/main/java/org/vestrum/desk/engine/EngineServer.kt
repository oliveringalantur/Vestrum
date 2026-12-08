package org.vestrum.desk.engine

import android.util.Log
import org.json.JSONArray
import org.json.JSONObject
import org.vestrum.desk.store.VaultRuntime
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.charset.StandardCharsets
import java.util.concurrent.locks.ReentrantLock

/** One parsed chat-completions request. */
data class ChatRequest(
    val model: String,
    val system: String,
    val user: String,
    val maxTokens: Int,
    val seed: Int,
    val jsonObject: Boolean,
    val stream: Boolean,
    /** Whether the prepared request enables the reasoning template
     * (`chat_template_kwargs.enable_thinking`, the "Think longer" effort). */
    val thinking: Boolean,
)

/** One engine reply with a truthful finish reason and usage counts. */
data class ChatReply(
    val content: String,
    val finishReason: String,
    val promptTokens: Int,
    val completionTokens: Int,
)

/**
 * The engine surface the HTTP endpoint drives. [EngineHost] backs it with the
 * currently loaded manifest-verified [OnDeviceEngine] (LiteRT-LM `.litertlm`
 * or llama.cpp `.gguf`).
 */
interface EngineApi {
    /** The /v1/models listing while a verified model is loaded, else null. */
    fun modelsJson(): String?

    /** Whether the active engine can stream tokens (SSE) at all. */
    fun streamingSupported(): Boolean

    /** One buffered completion (single-flight). */
    fun chat(req: ChatRequest): ChatReply

    /**
     * One completion with true token streaming: [emit] receives each
     * generated piece as soon as the engine produces it. Implementations must
     * refuse (throw) when the active engine cannot stream.
     */
    fun chatStream(req: ChatRequest, emit: (String) -> Unit): ChatReply
}

/**
 * The on-device engine endpoint, bound to 127.0.0.1:8000 only — the fixed
 * address the product transport policy already allows (src/splashPolicy.ts
 * SPLASH_BASE) and the app CSP already permits. It serves exactly
 * `GET /v1/models`, `GET /v1/bench/embedding` (loopback-only on-device
 * embedding benchmark; never exposed through HostBridge) and
 * `POST /v1/chat/completions`, CORS-limited to the app origins in APP_ORIGINS
 * (the Android shell serves the app on
 * http://127.0.0.1:5173), refuses foreign Host/Origin headers, caps
 * request bodies, and runs one completion at a time. Backed solely by the
 * manifest-verified on-device engine (LiteRT-LM or llama.cpp) that
 * [EngineApi] exposes.
 *
 * Request bodies are read as exactly the declared Content-Length bytes — never
 * until EOF, which would hang keep-alive clients such as WebView `fetch()`
 * that hold their side open while waiting for our response.
 */
class EngineServer(
    private val api: EngineApi,
) : Runnable {
    private val lock = ReentrantLock()
    @Volatile private var running = false
    private var socket: ServerSocket? = null

    fun start(): Boolean {
        if (running) return true
        val s = try {
            ServerSocket(PORT, 8, InetAddress.getByName("127.0.0.1"))
        } catch (t: Throwable) {
            Log.e(TAG, "cannot bind 127.0.0.1:$PORT: ${t.message}")
            return false
        }
        socket = s
        running = true
        Thread(this, "vestrum-engine-http").start()
        Log.i(TAG, "engine endpoint on http://127.0.0.1:$PORT (loopback only)")
        return true
    }

    fun stop() {
        running = false
        try {
            socket?.close()
        } catch (_: Throwable) {
        }
    }

    override fun run() {
        while (running) {
            val client = try {
                socket?.accept()
            } catch (_: Throwable) {
                null
            } ?: continue
            Thread({ try { handle(client) } catch (t: Throwable) { Log.w(TAG, "conn error: ${t.message}") } finally { try { client.close() } catch (_: Throwable) {} } }, "vestrum-engine-conn").start()
        }
    }

    private fun handle(client: Socket) {
        client.soTimeout = SOCKET_TIMEOUT_MS
        val input = client.getInputStream()
        val out = client.getOutputStream()
        val requestLine = readLine(input) ?: return
        val parts = requestLine.split(" ")
        if (parts.size < 2) return respond(out, null, 400, "text/plain; charset=utf-8", "bad request".toByteArray())
        val method = parts[0]
        val target = parts[1]
        val headers = HashMap<String, String>()
        var line: String? = readLine(input)
        while (line != null && line != "") {
            val l = line!!
            val colon = l.indexOf(':')
            if (colon > 0) headers[l.substring(0, colon).trim().lowercase()] = l.substring(colon + 1).trim()
            line = readLine(input)
        }
        // Loopback-only posture, enforced at the socket layer too.
        val host = headers["host"]
        if (host != null && !host.equals("127.0.0.1:$PORT", ignoreCase = true) && !host.equals("localhost:$PORT", ignoreCase = true)) {
            return respond(out, null, 403, "text/plain; charset=utf-8", "foreign host refused".toByteArray())
        }
        val origin = headers["origin"]
        // The same app origins the product policy allows (src/splashPolicy.ts
        // APP_ORIGINS): the Android shell serves the app on 127.0.0.1:5173 and
        // the web preview/dev on 127.0.0.1:4173/5173.
        val cors = origin != null && APP_ORIGINS.contains(origin)
        if (origin != null && !cors) {
            return respond(out, null, 403, "text/plain; charset=utf-8", "foreign origin refused".toByteArray())
        }
        val path = target.substringBefore('?')
        if (method == "OPTIONS") {
            return respond(out, if (cors) corsHeaders(origin) else null, 204, "text/plain; charset=utf-8", ByteArray(0))
        }
        if (method == "GET" || method == "HEAD") {
            if (path == "/v1/models") {
                val listing = api.modelsJson()
                if (listing == null) {
                    return respond(out, if (cors) corsHeaders(origin) else null, 503, "application/json", errorJson("no verified on-device model loaded").toByteArray())
                }
                return respond(out, if (cors) corsHeaders(origin) else null, 200, "application/json", listing.toByteArray(StandardCharsets.UTF_8), head = method == "HEAD")
            }
            // Loopback-only on-device embedding benchmark (diagnostics for the
            // physical Fold via `adb shell curl http://127.0.0.1:8000/v1/bench/embedding`).
            // This server binds 127.0.0.1 only, so the endpoint is unreachable
            // from any other interface; it is deliberately NOT exposed through
            // HostBridge / window.vestrumAndroid.
            if (path == "/v1/bench/embedding") {
                val body = try {
                    VaultRuntime.benchmarkEmbeddingJson()
                } catch (t: Throwable) {
                    Log.w(TAG, "embedding bench failed: ${t.message}")
                    errorJson("embedding bench failed: ${t.message}")
                }
                return respond(out, if (cors) corsHeaders(origin) else null, 200, "application/json", body.toByteArray(StandardCharsets.UTF_8), head = method == "HEAD")
            }
            return respond(out, if (cors) corsHeaders(origin) else null, 404, "application/json", errorJson("not found").toByteArray())
        }
        if (method == "POST" && path == "/v1/chat/completions") {
            if (headers["transfer-encoding"] != null) {
                return respond(out, if (cors) corsHeaders(origin) else null, 400, "application/json", errorJson("chunked transfer-encoding is not supported; send content-length").toByteArray())
            }
            val declared = headers["content-length"]?.toLongOrNull()
            if (declared == null || declared < 0) {
                return respond(out, if (cors) corsHeaders(origin) else null, 411, "application/json", errorJson("content-length required").toByteArray())
            }
            if (declared > MAX_REQUEST_BYTES) {
                return respond(out, if (cors) corsHeaders(origin) else null, 413, "application/json", errorJson("request too large").toByteArray())
            }
            // Exactly Content-Length bytes — never until EOF (that hangs
            // keep-alive POSTs such as WebView fetch()) and never more (a
            // pipelined request would be consumed). Null means the peer
            // closed before sending the declared body.
            val body = readBody(input, declared)
            if (body == null) {
                return respond(out, if (cors) corsHeaders(origin) else null, 400, "application/json", errorJson("request body ended before content-length").toByteArray())
            }
            val req = try {
                parseRequest(body)
            } catch (t: ModelNotFound) {
                // Mirror the Splash runtime: a wrong model id is a 404.
                return respond(out, if (cors) corsHeaders(origin) else null, 404, "application/json", errorJson(t.message ?: "model_not_found").toByteArray())
            } catch (t: Throwable) {
                return respond(out, if (cors) corsHeaders(origin) else null, 400, "application/json", errorJson(t.message ?: "bad request").toByteArray())
            }
            if (req.stream) {
                // Refuse cleanly (before any SSE bytes) when the active engine
                // cannot stream; the reply must stay truthful about that.
                if (!api.streamingSupported()) {
                    return respond(out, if (cors) corsHeaders(origin) else null, 400, "application/json", errorJson("streaming is not supported by the active engine").toByteArray())
                }
                return handleStream(out, cors, origin, req)
            }
            val reply = try {
                // One completion at a time; the transport is single-flight by design.
                lock.lock()
                try {
                    api.chat(req)
                } finally {
                    lock.unlock()
                }
            } catch (t: Throwable) {
                Log.w(TAG, "chat failed: ${t.message}")
                return respond(out, if (cors) corsHeaders(origin) else null, 500, "application/json", errorJson("engine error: ${t.message}").toByteArray())
            }
            return respond(out, if (cors) corsHeaders(origin) else null, 200, "application/json", completionJson(req.model, reply).toByteArray(StandardCharsets.UTF_8))
        }
        respond(out, if (cors) corsHeaders(origin) else null, 404, "application/json", errorJson("not found").toByteArray())
    }

    private fun parseRequest(body: ByteArray): ChatRequest {
        val req = try {
            JSONObject(String(body, StandardCharsets.UTF_8))
        } catch (t: Throwable) {
            throw IllegalArgumentException("request is not JSON")
        }
        val model = req.optString("model")
        val activeModel = api.modelsJson()?.let {
            JSONObject(it).getJSONArray("data").getJSONObject(0).getString("id")
        } ?: throw IllegalStateException("no model loaded")
        if (model != activeModel) {
            throw ModelNotFound(model)
        }
        val messages = req.getJSONArray("messages")
        var system = ""
        var user = ""
        for (i in 0 until messages.length()) {
            val m = messages.getJSONObject(i)
            when (m.getString("role")) {
                "system" -> if (system.isEmpty()) system = m.getString("content")
                "user" -> if (user.isEmpty()) user = m.getString("content")
            }
        }
        if (user.isEmpty()) throw IllegalArgumentException("no user message")
        val maxTokens = req.optInt("max_tokens", LlamaCppEngine.MAX_OUTPUT_CAP)
        val seed = req.optInt("seed", 42)
        val jsonObject = req.optJSONObject("response_format")?.optString("type") == "json_object"
        val stream = req.optBoolean("stream", false)
        // The reasoning switch travels in chat_template_kwargs, exactly as
        // the Rust-prepared request carries it ("Think longer" => true).
        val thinking = req.optJSONObject("chat_template_kwargs")
            ?.optBoolean("enable_thinking", false) == true
        return ChatRequest(model, system, user, maxTokens, seed, jsonObject, stream, thinking)
    }

    private fun completionJson(model: String, reply: ChatReply): String {
        // finish_reason is the engine's own report, never fabricated: "stop" on
        // EOS/EOT and "length" on the output cap from LlamaCppEngine; LiteRT-LM
        // (litertlm-android 0.20.1) exposes no finish-reason metadata, so its
        // "stop" records "the SDK returned a complete response object" —
        // completeness is still enforced downstream, where Rust splashCommit
        // requires the content to parse as the strict JSON reply object and a
        // "length"/missing stop is rejected there.
        return JSONObject()
            .put("id", "chatcmpl-vestrum-${System.currentTimeMillis()}")
            .put("object", "chat.completion")
            .put("created", System.currentTimeMillis() / 1000)
            .put("model", model)
            .put("choices", JSONArray().put(JSONObject()
                .put("index", 0)
                .put("message", JSONObject().put("role", "assistant").put("content", reply.content))
                .put("finish_reason", reply.finishReason)))
            .put("usage", JSONObject()
                .put("prompt_tokens", reply.promptTokens)
                .put("completion_tokens", reply.completionTokens)
                .put("total_tokens", reply.promptTokens + reply.completionTokens))
            .toString()
    }

    /**
     * SSE (`stream: true`) reply: one `data:` chunk per generated token while
     * the engine streams, then a final chunk with the truthful finish_reason
     * ("stop"/"length") and usage, then `data: [DONE]`. Every chunk carries
     * `"model"` = the active pinned model id (validated against /v1/models in
     * parseRequest), so src/splashStream.ts records only the server-reported
     * model and Rust `splashCommit` fails closed on a mismatch. Only engines
     * that actually stream ([OnDeviceEngine.supportsStreaming]) get here;
     * otherwise a clear 400 before any SSE bytes.
     */
    private fun handleStream(out: OutputStream, cors: Boolean, origin: String?, req: ChatRequest) {
        lock.lock()
        val sseHead = StringBuilder("HTTP/1.1 200 OK\r\n")
            .append("Content-Type: text/event-stream; charset=utf-8\r\n")
            .append("Cache-Control: no-store\r\n")
            .append("Connection: close\r\n")
        if (cors) corsHeaders(origin).forEach { (k, v) -> sseHead.append("$k: $v\r\n") }
        sseHead.append("\r\n")
        out.write(sseHead.toString().toByteArray(StandardCharsets.US_ASCII))
        try {
            val id = "chatcmpl-vestrum-${System.currentTimeMillis()}"
            val created = System.currentTimeMillis() / 1000
            fun chunk(obj: JSONObject) {
                out.write("data: ${obj.toString()}\n\n".toByteArray(StandardCharsets.UTF_8))
                out.flush()
            }
            fun deltaChunk(content: String?, finish: String?): JSONObject = JSONObject()
                .put("id", id)
                .put("object", "chat.completion.chunk")
                .put("created", created)
                .put("model", req.model)
                .put("choices", JSONArray().put(JSONObject()
                    .put("index", 0)
                    .put("delta", JSONObject().apply {
                        if (content != null) put("content", content)
                        if (finish == null && content == null) put("role", "assistant")
                    })
                    .put("finish_reason", finish ?: JSONObject.NULL)))
            chunk(deltaChunk(null, null))
            val reply = api.chatStream(req) { piece -> chunk(deltaChunk(piece, null)) }
            val finalChunk = deltaChunk(null, reply.finishReason)
            finalChunk.put("usage", JSONObject()
                .put("prompt_tokens", reply.promptTokens)
                .put("completion_tokens", reply.completionTokens)
                .put("total_tokens", reply.promptTokens + reply.completionTokens))
            chunk(finalChunk)
            out.write("data: [DONE]\n\n".toByteArray(StandardCharsets.UTF_8))
            out.flush()
        } catch (t: Throwable) {
            Log.w(TAG, "stream failed: ${t.message}")
            try {
                out.write("data: ${errorJson("engine error: ${t.message}").replace("\n", "")}\n\n".toByteArray(StandardCharsets.UTF_8))
                out.flush()
            } catch (_: Throwable) {
            }
        } finally {
            lock.unlock()
        }
    }

    private fun corsHeaders(origin: String? = null): Map<String, String> = mapOf(
        "Access-Control-Allow-Origin" to (origin ?: APP_ORIGIN),
        "Access-Control-Allow-Headers" to "content-type",
        "Access-Control-Allow-Methods" to "GET, HEAD, POST, OPTIONS",
        "Vary" to "Origin",
    )

    private fun respond(out: OutputStream, extra: Map<String, String>?, code: Int, mime: String, body: ByteArray, head: Boolean = false) {
        val reason = when (code) {
            200 -> "OK"; 204 -> "No Content"; 400 -> "Bad Request"; 403 -> "Forbidden"
            404 -> "Not Found"; 411 -> "Length Required"; 413 -> "Payload Too Large"; 500 -> "Internal Server Error"; else -> "Error"
        }
        val sb = StringBuilder("HTTP/1.1 $code $reason\r\n")
            .append("Content-Type: $mime\r\n")
            .append("Content-Length: ${body.size}\r\n")
            .append("Cache-Control: no-store\r\n")
            .append("Connection: close\r\n")
        extra?.forEach { (k, v) -> sb.append("$k: $v\r\n") }
        sb.append("\r\n")
        out.write(sb.toString().toByteArray(StandardCharsets.US_ASCII))
        if (!head) out.write(body)
        out.flush()
    }

    private fun errorJson(message: String): String =
        JSONObject().put("error", JSONObject().put("message", message)).toString()

    /** Read EXACTLY [declared] bytes (pre-validated: 0 <= declared <=
     * MAX_REQUEST_BYTES). Partial reads are looped; premature EOF (fewer
     * bytes than declared) returns null. Never reads past the declared
     * length and never reads to EOF — a keep-alive HTTP/1.1 client (the
     * Android WebView's fetch) waits for our response while holding its
     * write side open, so reading to EOF would hang the POST until the
     * socket timeout — and a pipelined next request is not consumed. */
    private fun readBody(input: InputStream, declared: Long): ByteArray? {
        val buf = ByteArrayOutputStream(declared.toInt())
        val chunk = ByteArray(65536)
        var remaining = declared
        while (remaining > 0) {
            val want = minOf(chunk.size.toLong(), remaining).toInt()
            val n = input.read(chunk, 0, want)
            if (n < 0) return null // premature EOF: client sent less than declared
            buf.write(chunk, 0, n)
            remaining -= n
        }
        return buf.toByteArray()
    }

    private fun readLine(input: InputStream): String? {
        val buf = ByteArrayOutputStream()
        var c = input.read()
        var any = false
        while (c != -1) {
            any = true
            if (c == '\n'.code) break
            if (c != '\r'.code) buf.write(c)
            if (buf.size() > 16384) return null
            c = input.read()
        }
        if (!any && c == -1) return null
        return buf.toString(StandardCharsets.UTF_8)
    }

    private class ModelNotFound(model: String) : RuntimeException("model_not_found: $model")

    companion object {
        private const val TAG = "vestrum-engine-http"
        const val PORT = 8000
        /** The only app origins allowed to call the engine (WebView origins). */
        const val APP_ORIGIN = "http://127.0.0.1:5173"
        val APP_ORIGINS: List<String> = listOf("http://127.0.0.1:4173", "http://127.0.0.1:5173")
        const val MAX_REQUEST_BYTES = 64 * 1024
        const val SOCKET_TIMEOUT_MS = 180_000
    }
}
