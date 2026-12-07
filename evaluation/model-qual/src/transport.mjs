// Fixed loopback transport for the model qualification suite.
//
// Privacy invariant: every model call goes to a loopback address only.
// `assertLoopback` is re-checked on every request, not only at construction,
// so a reconfigured base URL can never silently turn into off-device traffic.
// The shared Splash server is used read-only (GET /v1/models, POST
// /v1/chat/completions); this suite never stops, restarts or reconfigures it.
export const TRANSPORT_VERSION = "model-qual-transport/1.0";
export const DEFAULT_BASE_URL = "http://127.0.0.1:8000";

const LOOPBACK_HOSTS = new Set(["127.0.0.1", "[::1]", "::1", "localhost"]);

export class LoopbackError extends Error {
  constructor(message, code = "non_loopback") {
    super(message);
    this.name = "LoopbackError";
    this.code = code;
  }
}

export function assertLoopback(urlString) {
  let url;
  try {
    url = new URL(urlString);
  } catch {
    throw new LoopbackError(`unparseable URL: ${urlString}`, "non_loopback");
  }
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    throw new LoopbackError(`refusing non-http(s) scheme: ${url.protocol}`, "non_loopback");
  }
  if (url.username || url.password) {
    throw new LoopbackError("refusing URL with embedded credentials", "non_loopback");
  }
  if (!LOOPBACK_HOSTS.has(url.hostname)) {
    throw new LoopbackError(
      `refusing non-loopback host "${url.hostname}" — privacy invariant: model traffic stays on the device`,
      "non_loopback",
    );
  }
  return true;
}

export class LoopbackTransport {
  constructor(baseUrl = DEFAULT_BASE_URL) {
    assertLoopback(baseUrl);
    this.baseUrl = baseUrl.replace(/\/+$/, "");
    this.transportVersion = TRANSPORT_VERSION;
  }

  // Returns { ok, status, json, ms } or { ok:false, error, ms }.
  // error is one of: non_loopback | unavailable | timeout | http_error | bad_json
  async request(path, { method = "GET", body = undefined, timeoutMs = 30000 } = {}) {
    assertLoopback(this.baseUrl); // re-checked per call
    const url = `${this.baseUrl}${path}`;
    const started = performance.now();
    const finish = (payload) => ({ ...payload, ms: Math.round((performance.now() - started) * 1000) / 1000 });
    const controller = new AbortController();
    const timer = setTimeout(() => controller.abort(new Error("timeout")), timeoutMs);
    try {
      const res = await fetch(url, {
        method,
        signal: controller.signal,
        headers: body === undefined ? undefined : { "Content-Type": "application/json" },
        body: body === undefined ? undefined : JSON.stringify(body),
      });
      const text = await res.text();
      let json = null;
      try {
        json = JSON.parse(text);
      } catch {
        return finish({ ok: false, error: "bad_json", status: res.status, raw: text.slice(0, 400) });
      }
      if (!res.ok) {
        return finish({ ok: false, error: `http_${res.status}`, status: res.status, json });
      }
      return finish({ ok: true, status: res.status, json });
    } catch (err) {
      const isTimeout = controller.signal.aborted && err?.name === "AbortError" || /timeout/i.test(String(err?.message ?? ""));
      return finish({ ok: false, error: isTimeout ? "timeout" : "unavailable", message: String(err?.message ?? err) });
    } finally {
      clearTimeout(timer);
    }
  }
}
