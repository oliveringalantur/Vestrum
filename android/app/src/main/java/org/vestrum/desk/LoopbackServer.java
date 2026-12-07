package org.vestrum.desk;

import android.content.res.AssetManager;
import android.util.Log;

import java.io.ByteArrayOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.net.InetAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.URLDecoder;
import java.nio.charset.StandardCharsets;
import java.util.HashMap;
import java.util.Locale;
import java.util.Map;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.ExecutorService;
import java.util.concurrent.Executors;

/**
 * Serves the bundled web build (android/app/src/main/assets/www, synced from
 * dist/) on a fixed on-device loopback origin, http://127.0.0.1:5173, so the
 * APK runs the exact app that the web preview verifies: same origin, same
 * CSP, same service worker, same module worker and WASM path.
 *
 * The socket binds to 127.0.0.1 only. No external interface is ever opened,
 * and requests with a foreign Host header are refused.
 */
public final class LoopbackServer {
    public static final int PORT = 5173;
    public static final String ORIGIN = "http://127.0.0.1:" + PORT;
    private static final String TAG = "vestrum-loopback";
    private static final String ASSET_ROOT = "www";

    private final AssetManager assets;
    private final ExecutorService pool = Executors.newCachedThreadPool();
    private final CountDownLatch started = new CountDownLatch(1);
    private volatile ServerSocket socket;

    public LoopbackServer(AssetManager assets) {
        this.assets = assets;
    }

    /** Binds the loopback listener; returns false if the port is taken. */
    public boolean start() {
        try {
            socket = new ServerSocket(PORT, 64, InetAddress.getByName("127.0.0.1"));
        } catch (IOException e) {
            Log.e(TAG, "cannot bind 127.0.0.1:" + PORT, e);
            return false;
        }
        started.countDown();
        pool.execute(() -> {
            while (!socket.isClosed()) {
                try {
                    Socket s = socket.accept();
                    pool.execute(() -> handle(s));
                } catch (IOException e) {
                    if (!socket.isClosed()) Log.e(TAG, "accept failed", e);
                }
            }
        });
        Log.i(TAG, "serving assets on " + ORIGIN);
        return true;
    }

    public void stop() {
        try {
            if (socket != null) socket.close();
        } catch (IOException ignored) {
        }
        pool.shutdownNow();
    }

    private static final Map<String, String> MIME = new HashMap<>();
    static {
        MIME.put("html", "text/html; charset=utf-8");
        MIME.put("js", "application/javascript; charset=utf-8");
        MIME.put("mjs", "application/javascript; charset=utf-8");
        MIME.put("css", "text/css; charset=utf-8");
        MIME.put("json", "application/json; charset=utf-8");
        MIME.put("wasm", "application/wasm");
        MIME.put("svg", "image/svg+xml");
        MIME.put("webp", "image/webp");
        MIME.put("png", "image/png");
        MIME.put("woff", "font/woff");
        MIME.put("woff2", "font/woff2");
        MIME.put("ico", "image/x-icon");
    }

    private static String mimeFor(String path) {
        int dot = path.lastIndexOf('.');
        if (dot < 0) return "application/octet-stream";
        String ext = path.substring(dot + 1).toLowerCase(Locale.ROOT);
        return MIME.getOrDefault(ext, "application/octet-stream");
    }

    private void handle(Socket s) {
        try (Socket conn = s) {
            conn.setSoTimeout(15000);
            InputStream in = conn.getInputStream();
            OutputStream out = conn.getOutputStream();
            String requestLine = readLine(in);
            if (requestLine == null) return;
            String[] parts = requestLine.split(" ");
            if (parts.length < 2) return;
            String method = parts[0];
            String target = parts[1];
            String host = null;
            String line;
            while ((line = readLine(in)) != null && !line.isEmpty()) {
                int colon = line.indexOf(':');
                if (colon > 0 && line.substring(0, colon).trim().equalsIgnoreCase("host"))
                    host = line.substring(colon + 1).trim();
            }
            if (host != null && !host.equalsIgnoreCase("127.0.0.1:" + PORT)
                    && !host.equalsIgnoreCase("localhost:" + PORT)) {
                respond(out, method, 403, "text/plain; charset=utf-8", "foreign host refused".getBytes(StandardCharsets.UTF_8));
                return;
            }
            if (!method.equals("GET") && !method.equals("HEAD")) {
                respond(out, method, 405, "text/plain; charset=utf-8", "method refused".getBytes(StandardCharsets.UTF_8));
                return;
            }
            String path = target.split("\\?", 2)[0];
            if (path.equals("/")) path = "/index.html";
            path = URLDecoder.decode(path, StandardCharsets.UTF_8);
            if (path.contains("..") || path.contains("\0")) {
                respond(out, method, 400, "text/plain; charset=utf-8", "bad path".getBytes(StandardCharsets.UTF_8));
                return;
            }
            byte[] body = readAsset(ASSET_ROOT + path);
            if (body == null) {
                respond(out, method, 404, "text/plain; charset=utf-8", "not found".getBytes(StandardCharsets.UTF_8));
                return;
            }
            respond(out, method, 200, mimeFor(path), body);
        } catch (IOException e) {
            Log.w(TAG, "connection error: " + e.getMessage());
        }
    }

    private byte[] readAsset(String name) {
        try (InputStream in = assets.open(name, AssetManager.ACCESS_STREAMING)) {
            ByteArrayOutputStream buf = new ByteArrayOutputStream();
            byte[] chunk = new byte[65536];
            int n;
            while ((n = in.read(chunk)) > 0) buf.write(chunk, 0, n);
            return buf.toByteArray();
        } catch (IOException e) {
            return null;
        }
    }

    private void respond(OutputStream out, String method, int code, String mime, byte[] body) throws IOException {
        String reason = code == 200 ? "OK" : code == 400 ? "Bad Request" : code == 403 ? "Forbidden"
                : code == 404 ? "Not Found" : "Method Not Allowed";
        String head = "HTTP/1.1 " + code + " " + reason + "\r\n"
                + "Content-Type: " + mime + "\r\n"
                + "Content-Length: " + body.length + "\r\n"
                + "Cache-Control: no-store\r\n"
                + "Connection: close\r\n"
                + "\r\n";
        out.write(head.getBytes(StandardCharsets.US_ASCII));
        if (!method.equals("HEAD")) out.write(body);
        out.flush();
    }

    private static String readLine(InputStream in) throws IOException {
        ByteArrayOutputStream buf = new ByteArrayOutputStream();
        int c;
        boolean any = false;
        while ((c = in.read()) != -1) {
            any = true;
            if (c == '\n') break;
            if (c != '\r') buf.write(c);
            if (buf.size() > 16384) return null;
        }
        if (!any && c == -1) return null;
        return buf.toString(StandardCharsets.UTF_8);
    }
}
