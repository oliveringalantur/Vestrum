// Browser transport for the on-device Splash engine plus the ask flow.
// Transport rules: fixed loopback target, strict app origin, redirects
// denied, credentials omitted, bounded request/response bodies, timeout.
// The worker (Rust) owns evidence selection and verification; this module
// only moves bytes between the page and the loopback runtime.
import { call } from "./client";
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
  kind: "disabled" | "timeout" | "engine";
  constructor(message: string, kind: "disabled" | "timeout" | "engine") {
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
 * to the fixed loopback Splash runtime. */
export async function splashFetch(
  path: string,
  init: { method: "GET" | "POST"; body?: string },
  timeoutMs: number,
): Promise<string> {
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
    if (!res.ok) throw new SplashError("Engine returned HTTP " + res.status + ".", "engine");
    return await readCapped(res, MAX_RESPONSE_BYTES);
  } catch (e) {
    if (e instanceof SplashError) throw e;
    if (ac.signal.aborted) throw new SplashError("Engine request timed out.", "timeout");
    throw new SplashError(
      "Engine request failed: " + (e instanceof Error ? e.message : String(e)),
      "engine",
    );
  } finally {
    clearTimeout(timer);
  }
}

/** The engine identity pinned by the native host for this session, if any.
 * Browsers keep the compile-time default (MODEL_ID) inside the Rust core. */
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
  | { error: string; kind: "disabled" | "timeout" | "engine" | "prepare" };

/** Full ask flow: Rust prepares (bounded, filtered, epoch-tagged), the
 * browser POSTs to loopback Splash, Rust verifies and returns a typed result. */
export async function askEngine(question: string): Promise<AskOutcome> {
  if (!splashHostAllowed(window.location.origin))
    return {
      error: "On-device engine is off: the app is not hosted on a loopback origin.",
      kind: "disabled",
    };
  let prepared: string;
  try {
    await syncEnginePin();
    prepared = await call("splashPrepare", question);
  } catch (e) {
    return { error: e instanceof Error ? e.message : String(e), kind: "prepare" };
  }
  const p = JSON.parse(prepared) as SplashPrepared;
  if (p.model !== pinnedModel())
    return { error: "Prepared request named an unexpected model.", kind: "engine" };
  let raw: string;
  try {
    raw = await splashFetch(
      CHAT_PATH,
      {
        method: "POST",
        body: JSON.stringify({ model: p.model, messages: p.messages, ...p.params }),
      },
      REQUEST_TIMEOUT_MS,
    );
  } catch (e) {
    if (e instanceof SplashError)
      return { error: e.message, kind: e.kind };
    return { error: String(e), kind: "engine" };
  }
  try {
    const result = await call("splashCommit", prepared, raw);
    return { result };
  } catch (e) {
    return { error: e instanceof Error ? e.message : String(e), kind: "engine" };
  }
}
