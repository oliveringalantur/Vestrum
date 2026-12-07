// Pure Splash policy: no imports, no DOM — unit-testable from Node.
// Every product model call stays on this physical device: the Splash
// runtime is reachable only over loopback at a fixed address, and the app
// itself must be hosted on a loopback origin, otherwise no inference runs.

/** Fixed Splash runtime address (loopback only, http, no credentials). */
export const SPLASH_BASE = "http://127.0.0.1:8000";
/** The only app origins allowed to talk to the engine (preview + dev). */
export const APP_ORIGINS: readonly string[] = [
  "http://127.0.0.1:4173",
  "http://127.0.0.1:5173",
];
/** The exact resident model; any other id is rejected. */
export const MODEL_ID = "unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL";
export const STATUS_PATH = "/v1/models";
export const CHAT_PATH = "/v1/chat/completions";
/** Engine status probe timeout (short; the ask itself gets more). */
export const STATUS_TIMEOUT_MS = 8000;
/** Bounded transport: one completion call must finish within this. */
export const REQUEST_TIMEOUT_MS = 60000;
/** Request body bound (bounded context: never a mailbox dump). */
export const MAX_REQUEST_BYTES = 64 * 1024;
/** Response body bound read from the engine. */
export const MAX_RESPONSE_BYTES = 256 * 1024;

/** May the app at `origin` use the on-device engine at all? */
export function splashHostAllowed(origin: string): boolean {
  return APP_ORIGINS.includes(origin);
}

/** Is `url` an http(s)-loopback URL (127.0.0.1, [::1] or localhost)? */
export function isLoopbackHttpUrl(url: string): boolean {
  try {
    const u = new URL(url);
    return (
      u.protocol === "http:" &&
      (u.hostname === "127.0.0.1" ||
        u.hostname === "[::1]" ||
        u.hostname === "localhost")
    );
  } catch {
    return false;
  }
}

/** Build the Splash URL for `path`; throws unless it is exactly the fixed
 * loopback target (http, 127.0.0.1, port 8000, no userinfo). */
export function splashUrl(path: string): URL {
  if (!path.startsWith("/") || path.includes("..")) {
    throw new Error("Invalid Splash path.");
  }
  const u = new URL(path, SPLASH_BASE);
  if (
    u.protocol !== "http:" ||
    u.hostname !== "127.0.0.1" ||
    u.port !== "8000" ||
    u.username !== "" ||
    u.password !== ""
  ) {
    throw new Error("Splash must be the fixed loopback http://127.0.0.1:8000.");
  }
  return u;
}
