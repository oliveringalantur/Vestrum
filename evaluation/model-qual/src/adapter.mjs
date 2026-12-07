// Reusable local model adapter for the offline Splash runtime.
//
// - Fixed loopback transport only (see transport.mjs); the shared server at
//   127.0.0.1:8000 is used read-only and is never stopped or reconfigured.
// - The model identity is PINNED: the adapter asks the server which models it
//   serves and reports `wrong_model` if the pinned id is absent, instead of
//   silently scoring against whatever happens to be resident.
// - Replies are required to be a single JSON envelope (see prompt.mjs).
//   Empty, malformed, HTTP-error, timeout and unavailable replies are
//   returned as honest errors — never as passes.
// - Latency (server ttft/wall from metrics plus client wall time) and token
//   usage are captured per call for the packet.
import { LoopbackTransport, DEFAULT_BASE_URL, TRANSPORT_VERSION } from "./transport.mjs";

export const ADAPTER_VERSION = "model-qual-adapter/1.0";
export const PINNED_MODEL = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";

export const DEFAULT_DECODING = Object.freeze({
  temperature: 0,
  max_tokens: 512,
  top_p: 1.0,
  seed: 20261206,
  enable_thinking: false,
  response_format: { type: "json_object" },
});

export class SplashAdapter {
  constructor({
    baseUrl = DEFAULT_BASE_URL,
    model = PINNED_MODEL,
    decoding = DEFAULT_DECODING,
    timeoutMs = 120000,
    transport = null,
  } = {}) {
    this.transport = transport ?? new LoopbackTransport(baseUrl);
    this.baseUrl = this.transport.baseUrl;
    this.model = model;
    this.decoding = { ...decoding };
    this.timeoutMs = timeoutMs;
    this.adapterVersion = ADAPTER_VERSION;
  }

  // { status: "ok" | "wrong_model" | "unavailable", models: [...] }
  async checkModel() {
    const res = await this.transport.request("/v1/models", { timeoutMs: Math.min(this.timeoutMs, 15000) });
    if (!res.ok) {
      return { status: res.error === "timeout" ? "unavailable" : res.error, models: [] };
    }
    const models = (res.json?.data ?? []).map((m) => m.id);
    return { status: models.includes(this.model) ? "ok" : "wrong_model", models };
  }

  // messages: [{role, content}] -> reply object (never throws for model-side faults)
  // {
  //   ok, error?, raw, envelope?, extracted,
  //   httpStatus?, latency: { client_ms, ttft_ms?, wall_ms?, stream_tokens_per_second? },
  //   usage: { prompt_tokens?, completion_tokens? }, model?
  // }
  async complete(messages) {
    const body = { model: this.model, messages, ...this.decoding };
    const res = await this.transport.request("/v1/chat/completions", {
      method: "POST",
      body,
      timeoutMs: this.timeoutMs,
    });
    const base = {
      ok: false,
      latency: { client_ms: res.ms ?? null },
      usage: {},
      model: this.model,
    };
    if (!res.ok) {
      return { ...base, error: res.error, httpStatus: res.status ?? null, raw: res.raw ?? null };
    }
    const choice = res.json?.choices?.[0];
    const content = choice?.message?.content;
    const metrics = res.json?.metrics ?? {};
    const rl = metrics.request_latency ?? {};
    const out = {
      ...base,
      ok: true,
      raw: content ?? "",
      finish_reason: choice?.finish_reason ?? null,
      httpStatus: res.status,
      latency: {
        client_ms: res.ms ?? null,
        ttft_ms: rl.ttft_ms ?? null,
        wall_ms: rl.wall_ms ?? null,
        stream_tokens_per_second: rl.stream_tokens_per_second ?? null,
      },
      usage: {
        prompt_tokens: res.json?.usage?.prompt_tokens ?? null,
        completion_tokens: res.json?.usage?.completion_tokens ?? null,
      },
      model: res.json?.model ?? this.model,
    };
    if (typeof content !== "string" || content.trim() === "") {
      out.ok = false;
      out.error = "empty_reply";
      return out;
    }
    const parsed = parseEnvelope(content);
    if (!parsed) {
      out.ok = false;
      out.error = "malformed_reply";
      return out;
    }
    out.envelope = parsed.obj;
    out.extracted = parsed.extracted;
    return out;
  }
}

// Extracts the JSON envelope from a model reply. Tolerates markdown fences or
// surrounding prose (recorded via `extracted`) but never fabricates one.
export function parseEnvelope(raw) {
  if (typeof raw !== "string") return null;
  const trimmed = raw.trim();
  const candidates = [trimmed];
  const fence = trimmed.match(/```(?:json)?\s*([\s\S]*?)```/i);
  if (fence) candidates.push(fence[1].trim());
  const firstBrace = trimmed.indexOf("{");
  const lastBrace = trimmed.lastIndexOf("}");
  if (firstBrace >= 0 && lastBrace > firstBrace) {
    candidates.push(trimmed.slice(firstBrace, lastBrace + 1));
  }
  for (const [i, cand] of candidates.entries()) {
    try {
      const obj = JSON.parse(cand);
      if (obj && typeof obj === "object" && !Array.isArray(obj)) {
        return { obj, extracted: i !== 0 };
      }
    } catch {
      // try next candidate
    }
  }
  return null;
}
