// Browser transport for the on-device Splash engine plus the ask flow.
// Transport rules: fixed loopback target, strict app origin, redirects
// denied, credentials omitted, bounded request/response bodies, per-request
// time budget from the effort level (src/effort.ts). The worker (Rust) owns
// evidence selection and verification; this module only moves bytes between
// the page and the loopback runtime.
import { call } from "./client";
import { effortSpec, type Effort } from "./effort";
import { nativeHost, parseJson } from "./nativeHost";
import {
  CHAT_PATH,
  MAX_REQUEST_BYTES,
  MAX_RESPONSE_BYTES,
  MODEL_ID,
  REQUEST_TIMEOUT_MS,
  STATUS_PATH,
  STATUS_TIMEOUT_MS,
  splashHostAllowed,
  splashUrl,
} from "./splashPolicy";
import type { EnginePin, EngineStatus, SplashPrepared, SplashResult } from "./types";

export class SplashError extends Error {
  kind: "disabled" | "timeout" | "engine" | "cancelled";
  constructor(message: string, kind: "disabled" | "timeout" | "engine" | "cancelled") {
    super(message);
    this.kind = kind;
  }
}

async function readCapped(res: Response, maxBytes: number): Promise<string> {
  if (!res.body) {
    const t = await res.text();
    if (t.length > maxBytes) throw new SplashError("Engine response exceeded the size bound.", "engine");
    return t;
  }
  const reader = res.body.getReader();
  const chunks: Uint8Array[] = [];
  let total = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    if (value) {
      total += value.length;
      if (total > maxBytes) {
        await reader.cancel();
        throw new SplashError("Engine response exceeded the size bound.", "engine");
      }
      chunks.push(value);
    }
  }
  const out = new Uint8Array(total);
  let off = 0;
  for (const c of chunks) {
    out.set(c, off);
    off += c.length;
  }
  return new TextDecoder().decode(out);
}

/** One bounded, origin-checked, redirect-denied, credential-free request
 * to the fixed loopback Splash runtime. Returns the raw response after the
 * transport checks; the caller decides how to consume the bounded body. */
async function splashRequest(
  path: string,
  init: { method: "GET" | "POST"; body?: string },
  timeoutMs: number,
  signal?: AbortSignal,
): Promise<Response> {
  if (!splashHostAllowed(window.location.origin)) {
    throw new SplashError(
      "On-device engine is off: the app is not hosted on a loopback origin.",
      "disabled",
    );
  }
  const url = splashUrl(path); // fixed http://127.0.0.1:8000 target
  if (init.body !== undefined && new TextEncoder().encode(init.body).length > MAX_REQUEST_BYTES)
    throw new SplashError("Engine request exceeded the size bound.", "engine");
  const ac = new AbortController();
  const onAbort = () => ac.abort();
  if (signal) {
    if (signal.aborted) throw new SplashError("The request was cancelled.", "cancelled");
    signal.addEventListener("abort", onAbort, { once: true });
  }
  const timer = setTimeout(() => ac.abort(), timeoutMs);
  try {
    const res = await fetch(url, {
      method: init.method,
      headers: { "content-type": "application/json" },
      body: init.body,
      redirect: "error", // a redirect is never followed
      credentials: "omit", // no cookies or auth are ever sent
      mode: "cors",
      cache: "no-store",
      signal: ac.signal,
    });
    if (res.url !== url.toString())
      throw new SplashError("Engine redirected the request; refused.", "engine");
    if (!res.ok) {
      // Bounded read of the error body so a refusal (e.g. "streaming is not
      // supported") can be told apart from a transport failure.
      let detail = "";
      try {
        detail = (await readCapped(res, 4096)).trim().slice(0, 200);
      } catch {
        /* body unreadable; the status alone still fails closed */
      }
      throw new SplashError(
        "Engine returned HTTP " + res.status + (detail ? ": " + detail : "."),
        "engine",
      );
    }
    return res;
  } catch (e) {
    if (e instanceof SplashError) throw e;
    if (signal?.aborted || ac.signal.aborted) {
      if (signal?.aborted) throw new SplashError("The request was cancelled.", "cancelled");
      throw new SplashError("Engine request timed out.", "timeout");
    }
    throw new SplashError(
      "Engine request failed: " + (e instanceof Error ? e.message : String(e)),
      "engine",
    );
  } finally {
    clearTimeout(timer);
    if (signal) signal.removeEventListener("abort", onAbort);
  }
}

/** One bounded, origin-checked, redirect-denied, credential-free request
 * to the fixed loopback Splash runtime; returns the whole bounded body. */
export async function splashFetch(
  path: string,
  init: { method: "GET" | "POST"; body?: string },
  timeoutMs: number,
  signal?: AbortSignal,
): Promise<string> {
  const res = await splashRequest(path, init, timeoutMs, signal);
  return await readCapped(res, MAX_RESPONSE_BYTES);
}

/** Streaming variant of the same request: reads the bounded body
 * incrementally and reports each SSE `data:` payload through onEvent as it
 * arrives (real transport streaming), plus the arrival time of the first
 * event. Returns the full bounded body text. */
export async function splashFetchSSE(
  path: string,
  init: { method: "GET" | "POST"; body?: string },
  timeoutMs: number,
  opts: { signal?: AbortSignal; onEvent?: (payload: string) => void },
): Promise<{ text: string; firstEventMs: number | null }> {
  const res = await splashRequest(path, init, timeoutMs, opts.signal);
  const t0 = performance.now();
  let firstEventMs: number | null = null;
  if (!res.body) {
    const text = await readCapped(res, MAX_RESPONSE_BYTES);
    return { text, firstEventMs };
  }
  const reader = res.body.getReader();
  const decoder = new TextDecoder();
  let total = 0;
  let text = "";
  let pending = "";
  const emit = (payload: string) => {
    if (firstEventMs === null) firstEventMs = performance.now() - t0;
    opts.onEvent?.(payload);
  };
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    if (value) {
      total += value.length;
      if (total > MAX_RESPONSE_BYTES) {
        await reader.cancel();
        throw new SplashError("Engine response exceeded the size bound.", "engine");
      }
      text += decoder.decode(value, { stream: true });
      pending += decoder.decode(value, { stream: true });
      // SSE events are separated by a blank line; deliver each data payload.
      let idx: number;
      while ((idx = pending.indexOf("\n")) !== -1) {
        const line = pending.slice(0, idx).replace(/\r$/, "");
        pending = pending.slice(idx + 1);
        if (line.startsWith("data:")) emit(line.slice(5).trim());
      }
    }
  }
  text += decoder.decode();
  if (pending.startsWith("data:")) emit(pending.slice(5).trim());
  return { text, firstEventMs };
}

/** The model id the engine must report for this session. */
let activePin: EnginePin | null = null;

/** Forward the native host's pinned engine identity (Android: the verified
 * on-device LiteRT-LM model file) to the Rust core, which pins every
 * models/prepare/commit check to it. Without a native host this is a no-op
 * and Rust keeps its default pin. Re-run after the host loads another model. */
export async function syncEnginePin(): Promise<void> {
  const identity = nativeHost()?.engineIdentity?.();
  const pin = parseJson<EnginePin>(identity);
  if (!pin || typeof pin.model !== "string" || !pin.model) {
    activePin = null;
    return;
  }
  const clean: EnginePin = { model: pin.model };
  if (typeof pin.sha256 === "string" && pin.sha256) clean.sha256 = pin.sha256;
  await call("splashSetEnginePin", JSON.stringify(clean));
  activePin = clean;
}

/** The model id the engine must report for this session. */
export function pinnedModel(): string {
  return activePin?.model ?? MODEL_ID;
}

/** Engine status for the UI: ready (with verified model id), unavailable, or
 * disabled because the app itself is not hosted on loopback. */
export async function engineStatus(): Promise<EngineStatus> {
  if (!splashHostAllowed(window.location.origin))
    return {
      state: "disabled",
      detail: "App is not hosted on this device (loopback only); no inference runs.",
    };
  try {
    await syncEnginePin();
    const text = await splashFetch(STATUS_PATH, { method: "GET" }, STATUS_TIMEOUT_MS);
    const model = await call("splashModels", text); // Rust verifies the pinned id
    return { state: "ready", model };
  } catch (e) {
    return {
      state: "unavailable",
      detail: e instanceof Error ? e.message : String(e),
    };
  }
}

export type AskOutcome =
  | { result: SplashResult }
  | { error: string; kind: "disabled" | "timeout" | "engine" | "prepare" | "cancelled" };

/** Full buffered ask flow: Rust prepares (bounded, filtered, epoch-tagged,
 * effort-bounded), the browser POSTs to loopback Splash with `stream: false`,
 * Rust verifies and returns a typed result. `effort` selects the real
 * per-request budgets. Used by the Knowledge → Ask panel, which renders one
 * verified reply; the chat landing uses askEngineStream for progressive
 * transport. */
export async function askEngine(question: string, effort: Effort = "default"): Promise<AskOutcome> {
  const outcome = await askEngineStream(question, effort, { preferStream: false });
  return "result" in outcome ? { result: outcome.result } : outcome;
}

export type StreamOutcome =
  | {
      result: SplashResult;
      /** "stream" = real transport (SSE) streaming; "buffered" = one whole
       * reply, revealed only after Rust verification. */
      transport: "stream" | "buffered";
      /** Arrival time of the first transport event, ms from request start. */
      firstEventMs: number | null;
      /** Arrival time of the verified (Rust-validated) result, ms. */
      verifiedMs: number;
    }
  | { error: string; kind: "disabled" | "timeout" | "engine" | "prepare" | "cancelled" };

/** Ask flow with progressive transport: the engine is first asked for a
 * streaming reply; each SSE delta is surfaced through onChunk as it arrives
 * (unverified, render-only), and only the assembled reply is committed to
 * Rust `splashCommit`, whose typed result is the sole verified reveal.
 * Engines that refuse `stream: true` (the Android LiteRT adapter does) fall
 * back to one buffered request; the outcome reports which transport ran, so
 * the UI can distinguish real streaming from a verified reveal. */
export async function askEngineStream(
  question: string,
  effort: Effort,
  opts: { signal?: AbortSignal; onChunk?: (accumulated: string) => void; preferStream?: boolean },
): Promise<StreamOutcome> {
  if (!splashHostAllowed(window.location.origin))
    return {
      error: "On-device engine is off: the app is not hosted on a loopback origin.",
      kind: "disabled",
    };
  const spec = effortSpec(effort);
  const t0 = performance.now();
  let prepared: string;
  try {
    await syncEnginePin();
    prepared = await call("splashPrepare", question, effort);
  } catch (e) {
    return { error: e instanceof Error ? e.message : String(e), kind: "prepare" };
  }
  const p = JSON.parse(prepared) as SplashPrepared;
  if (p.model !== pinnedModel())
    return { error: "Prepared request named an unexpected model.", kind: "engine" };
  const base = { model: p.model, messages: p.messages, ...p.params };
  const commit = async (
    raw: string,
    transport: "stream" | "buffered",
    firstEventMs: number | null,
  ): Promise<StreamOutcome> => {
    try {
      const result = await call("splashCommit", prepared, raw);
      return { result, transport, firstEventMs, verifiedMs: performance.now() - t0 };
    } catch (e) {
      return { error: e instanceof Error ? e.message : String(e), kind: "engine" };
    }
  };
  // 1) real transport streaming, if the engine supports it (the chat
  // landing; skipped when preferStream is false, e.g. the buffered Ask panel)
  if (opts.preferStream !== false)
  try {
    let acc = "";
    let finish: string | null = null;
    const { text, firstEventMs } = await splashFetchSSE(
      CHAT_PATH,
      { method: "POST", body: JSON.stringify({ ...base, stream: true }) },
      spec.timeoutMs,
      {
        signal: opts.signal,
        onEvent: (payload) => {
          if (payload === "[DONE]") return;
          let ev: unknown;
          try {
            ev = JSON.parse(payload);
          } catch {
            return;
          }
          const choice = (ev as { choices?: { delta?: { content?: string }; finish_reason?: string }[] })
            ?.choices?.[0];
          const delta = choice?.delta?.content;
          if (typeof delta === "string" && delta) {
            acc += delta;
            opts.onChunk?.(acc);
          }
          if (typeof choice?.finish_reason === "string") finish = choice.finish_reason;
        },
      },
    );
    if (opts.signal?.aborted)
      return { error: "The request was cancelled.", kind: "cancelled" };
    // Assemble the canonical completion object from the stream (or use the
    // body verbatim when the engine answered with plain JSON despite
    // stream:true), then let Rust verify exactly as for a buffered reply.
    let raw: string;
    if (text.trimStart().startsWith("data:")) {
      raw = JSON.stringify({
        id: "chatcmpl-stream",
        object: "chat.completion",
        created: Math.floor(t0 / 1000),
        model: p.model,
        choices: [
          {
            index: 0,
            message: { role: "assistant", content: acc },
            finish_reason: finish ?? "stop",
          },
        ],
        usage: { prompt_tokens: 0, completion_tokens: 0, total_tokens: 0 },
      });
    } else {
      raw = text;
    }
    return await commit(raw, "stream", firstEventMs);
  } catch (e) {
    if (opts.signal?.aborted)
      return { error: "The request was cancelled.", kind: "cancelled" };
    // 2) the engine does not transport-stream: one buffered verified reply.
    if (e instanceof SplashError && e.kind === "engine" && /stream/i.test(e.message)) {
      try {
        const raw = await splashFetch(
          CHAT_PATH,
          { method: "POST", body: JSON.stringify({ ...base, stream: false }) },
          spec.timeoutMs,
          opts.signal,
        );
        if (opts.signal?.aborted)
          return { error: "The request was cancelled.", kind: "cancelled" };
        return await commit(raw, "buffered", null);
      } catch (e2) {
        if (opts.signal?.aborted)
          return { error: "The request was cancelled.", kind: "cancelled" };
        if (e2 instanceof SplashError) return { error: e2.message, kind: e2.kind };
        return { error: String(e2), kind: "engine" };
      }
    }
    if (e instanceof SplashError) return { error: e.message, kind: e.kind };
    return { error: e instanceof Error ? e.message : String(e), kind: "engine" };
  }
  // preferStream === false: one buffered request, verified reveal only.
  try {
    const raw = await splashFetch(
      CHAT_PATH,
      { method: "POST", body: JSON.stringify({ ...base, stream: false }) },
      spec.timeoutMs,
      opts.signal,
    );
    if (opts.signal?.aborted)
      return { error: "The request was cancelled.", kind: "cancelled" };
    return await commit(raw, "buffered", null);
  } catch (e) {
    if (opts.signal?.aborted)
      return { error: "The request was cancelled.", kind: "cancelled" };
    if (e instanceof SplashError) return { error: e.message, kind: e.kind };
    return { error: e instanceof Error ? e.message : String(e), kind: "engine" };
  }
}

// REQUEST_TIMEOUT_MS stays the default bound for callers that do not pick an
// effort level (status probes and legacy single-shot asks).
export { REQUEST_TIMEOUT_MS };
