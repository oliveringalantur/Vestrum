// Shared privacy guard for e2e specs. The app may only ever talk to
// loopback: its own origin (GET) and the fixed on-device Splash engine at
// http://127.0.0.1:8000. Anything else — any external host, any non-loopback
// scheme, any non-GET request to the app origin — fails the test, as does any
// HTTP response >= 400.
import type { BrowserContext } from "@playwright/test";

export const APP_ORIGIN = "http://127.0.0.1:4173";
export const SPLASH_ORIGIN = "http://127.0.0.1:8000";

export function watchLoopback(context: BrowserContext): string[] {
  const bad: string[] = [];
  context.on("request", (r) => {
    const url = r.url();
    const loopback =
      url.startsWith("http://127.0.0.1:") ||
      url.startsWith("http://[::1]:") ||
      url.startsWith("http://localhost:");
    const appOk = url.startsWith(APP_ORIGIN + "/") && r.method() === "GET";
    const splashOk = url.startsWith(SPLASH_ORIGIN + "/");
    if (!loopback || (!appOk && !splashOk)) bad.push(r.method() + " " + url);
  });
  context.on("response", (r) => {
    if (r.status() >= 400) bad.push(r.status() + " " + r.url());
  });
  return bad;
}
