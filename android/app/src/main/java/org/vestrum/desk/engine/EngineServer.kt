package org.vestrum.desk.engine

import android.util.Log
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.io.InputStream
import java.io.OutputStream
import java.net.InetAddress
import java.net.ServerSocket
import java.net.Socket
import java.nio.charset.StandardCharsets
import java.util.concurrent.locks.ReentrantLock

/**
 * The on-device engine endpoint, bound to 127.0.0.1:8000 only — the fixed
 * address the product transport policy already allows (src/splashPolicy.ts
 * SPLASH_BASE) and the app CSP already permits. It serves exactly
 * `GET /v1/models` and `POST /v1/chat/completions`, CORS-limited to the app
 * origin http://127.0.0.1:5173, refuses foreign Host/Origin headers, caps
 * request bodies, and runs one completion at a time. Backed solely by the
 * LiteRT-LM engine loaded from a manifest-verified .litertlm file.
 */
class EngineServer(
    private val modelsJson: () -> String?,
    private val chat: (system: String, user: String, maxTokens: Int, seed: Int, jsonObject: Boolean) -> String,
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
        val cors = origin != null && origin == APP_ORIGIN
        if (origin != null && !cors) {
            return respond(out, null, 403, "text/plain; charset=utf-8", "foreign origin refused".toByteArray())
        }
        val path = target.substringBefore('?')
        if (method == "OPTIONS") {
            return respond(out, if (cors) corsHeaders() else null, 204, "text/plain; charset=utf-8", ByteArray(0))
        }
        if (method == "GET" || method == "HEAD") {
            if (path == "/v1/models") {
                val listing = modelsJson()
                if (listing == null) {
                    return respond(out, if (cors) corsHeaders() else null, 503, "application/json", errorJson("no verified on-device model loaded").toByteArray())
                }
                return respond(out, if (cors) corsHeaders() else null, 200, "application/json", listing.toByteArray(StandardCharsets.UTF_8), head = method == "HEAD")
            }
            return respond(out, if (cors) corsHeaders() else null, 404, "application/json", errorJson("not found").toByteArray())
        }
        if (method == "POST" && path == "/v1/chat/completions") {
            // HTTP/1.1 clients (the Android WebView's fetch) keep the socket
            // open while waiting for the response, so a body read to EOF
            // would hang the POST until the socket timeout. The body MUST be
            // framed by Content-Length: require a valid non-negative length,
            // then read exactly that many bytes.
            val declared = headers["content-length"]?.toLongOrNull()
            if (declared == null || declared < 0) {
                return respond(out, if (cors) corsHeaders() else null, 411, "application/json", errorJson("content-length required").toByteArray())
            }
            if (declared > MAX_REQUEST_BYTES) {
                return respond(out, if (cors) corsHeaders() else null, 413, "application/json", errorJson("request too large").toByteArray())
            }
            val body = readBody(input, declared)
            if (body == null) {
                return respond(out, if (cors) corsHeaders() else null, 400, "application/json", errorJson("truncated request body").toByteArray())
            }
            val reply = try {
                handleChat(body)
            } catch (t: ModelNotFound) {
                // Mirror the Splash runtime: a wrong model id is a 404.
                return respond(out, if (cors) corsHeaders() else null, 404, "application/json", errorJson(t.message ?: "model_not_found").toByteArray())
            } catch (t: Throwable) {
                Log.w(TAG, "chat failed: ${t.message}")
                return respond(out, if (cors) corsHeaders() else null, 500, "application/json", errorJson("engine error: ${t.message}").toByteArray())
            }
            return respond(out, if (cors) corsHeaders() else null, 200, "application/json", reply.toByteArray(StandardCharsets.UTF_8))
        }
        respond(out, if (cors) corsHeaders() else null, 404, "application/json", errorJson("not found").toByteArray())
    }

    private fun handleChat(body: ByteArray): String {
        val req = try {
            JSONObject(String(body, StandardCharsets.UTF_8))
        } catch (t: Throwable) {
            throw IllegalArgumentException("request is not JSON")
        }
        val model = req.optString("model")
        val activeModel = modelsJson()?.let {
            JSONObject(it).getJSONArray("data").getJSONObject(0).getString("id")
        } ?: throw IllegalStateException("no model loaded")
        if (model != activeModel) {
            throw ModelNotFound(model)
        }
        if (req.optBoolean("stream", false)) throw IllegalArgumentException("streaming is not supported")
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
        val maxTokens = req.optInt("max_tokens", LiteRtEngine.MAX_OUTPUT_CAP)
        val seed = req.optInt("seed", 42)
        val jsonObject = req.optJSONObject("response_format")?.optString("type") == "json_object"
        // One completion at a time; the transport is single-flight by design.
        lock.lock()
        val content = try {
            chat(system, user, maxTokens, seed, jsonObject)
        } finally {
            lock.unlock()
        }
        val completion = JSONObject()
            .put("id", "chatcmpl-vestrum-${System.currentTimeMillis()}")
            .put("object", "chat.completion")
            .put("created", System.currentTimeMillis() / 1000)
            .put("model", activeModel)
            .put("choices", org.json.JSONArray().put(JSONObject()
                .put("index", 0)
                .put("message", JSONObject().put("role", "assistant").put("content", content))
                // SDK limitation: LiteRT-LM (litertlm-android 0.20.1)
                // Conversation.sendMessage returns only the reply text — it
                // exposes no finish-reason or truncation metadata — so "stop"
                // here records "the SDK returned a complete response object",
                // not a server-observed stop. Completeness is still enforced
                // downstream: Rust splashCommit requires the content to parse
                // as the strict JSON reply object, so a reply truncated by
                // maxOutputToken fails that parse and is rejected there.
                .put("finish_reason", "stop")))
            .put("usage", JSONObject().put("prompt_tokens", 0).put("completion_tokens", 0).put("total_tokens", 0))
        return completion.toString()
    }

    private fun corsHeaders(): Map<String, String> = mapOf(
        "Access-Control-Allow-Origin" to APP_ORIGIN,
        "Access-Control-Allow-Headers" to "content-type",
        "Access-Control-Allow-Methods" to "GET, HEAD, POST, OPTIONS",
        "Vary" to "Origin",
    )

    private fun respond(out: OutputStream, extra: Map<String, String>?, code: Int, mime: String, body: ByteArray, head: Boolean = false) {
        val reason = when (code) {
            200 -> "OK"; 204 -> "No Content"; 400 -> "Bad Request"; 403 -> "Forbidden"
            404 -> "Not Found"; 411 -> "Length Required"; 413 -> "Payload Too Large"
            500 -> "Internal Server Error"; else -> "Error"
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
     * length and never reads to EOF, so a keep-alive HTTP/1.1 client is not
     * left hanging on an open socket. */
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
        /** The only app origin allowed to call the engine (WebView origin). */
        const val APP_ORIGIN = "http://127.0.0.1:5173"
        const val MAX_REQUEST_BYTES = 64 * 1024
        const val SOCKET_TIMEOUT_MS = 180_000
    }
}
