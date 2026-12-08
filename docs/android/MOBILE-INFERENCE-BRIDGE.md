# Mobile inference bridge contract (Android) — product build ↔ model worker

Status: **committed contract for the initial Android debug build.** The product
Android build (this repo, `android/`) owns hosting and transport; the **model
worker** owns the on-device model runtime and model selection (see
[MODEL-PROGRAM.md](../MODEL-PROGRAM.md) and the on-device inference decision in
`docs/organization/principal-decisions/on-device-inference.md`). This document
is the narrow seam between the two. It changes only by a committed edit that
both sides review.

## What the initial Android build ships

- The unmodified web desk is served inside the app from APK assets on the
  fixed on-device loopback origin **`http://127.0.0.1:5173`**
  (`android/app/src/main/java/org/vestrum/desk/LoopbackServer.java`,
  `PORT = 5173`; the engine's `APP_ORIGIN` in `EngineServer.kt` is the same
  origin). That origin is already in `APP_ORIGINS` (`src/splashPolicy.ts`,
  alongside the desktop preview origin `http://127.0.0.1:4173`), so **no
  product-code policy change is needed** for mobile.
- **No model runtime is installed in the initial build.** Nothing listens on
  the engine address, so `engineStatus()` truthfully returns
  `state: "unavailable"` with the connection failure as detail, rendered as
  `unavailable · …` in Knowledge → Ask and the inference-settings sheet. The
  app never claims `ready`, never fabricates an answer, and deterministic
  sources/passages/requests plus original inspection keep working offline.

## The bridge (narrow, fixed)

The only inference transport on Android is the existing on-device loopback
runtime address, unchanged from the web product:

| Item | Contract |
|---|---|
| Address | `http://127.0.0.1:8000` on the device — loopback only, never a network address |
| Endpoints | `GET /v1/models` (status probe, 8 s timeout), `POST /v1/chat/completions` (one bounded completion, 60 s) |
| App origin allowed to call it | `http://127.0.0.1:5173` — the on-device app origin (`LoopbackServer.ORIGIN`, enforced by `splashHostAllowed`) |
| Model identity | exactly `unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL` (`MODEL_ID`), verified by Rust `Desk::splash_models`; any other id is rejected |
| Request/response bounds | 64 KiB request, 256 KiB response, `redirect: "error"`, `credentials: "omit"`, `cache: "no-store"` (all in `src/splash.ts`) |
| Evidence path | unchanged: Rust `splash_prepare`/`splash_commit` select, bound and verify; the page only transports bytes; citations resolve through `Desk::resolve` |
| CORS | the runtime allows exactly the app origin above and refuses others |
| Network posture | app blocks all non-loopback navigation; CSP `connect-src 'self' http://127.0.0.1:8000`; network security config permits cleartext to 127.0.0.1 only |

## Responsibilities

- **Model worker (owns model selection and the runtime):** provide an
  on-device runtime bound to `127.0.0.1:8000` inside (or alongside) the app
  process on Android — weights, server lifecycle, startup/shutdown, resource
  caps — implementing the two endpoints above with the pinned model id.
  Choose the checkpoint per MODEL-PROGRAM.md; that decision is not made here.
- **Product Android build (this side):** hosting at `http://127.0.0.1:5173`,
  the WebView lockdown, the file-chooser/vault bridge, the truthful status
  surface, CSP and navigation policy, and the emulator evidence packet.

## Acceptance when a runtime is later installed

1. Knowledge → Ask (and the inference-settings sheet) reports
   `ready · unsloth/Qwen4-35B-A3B-GGUF:UD-Q3_K_XL` only when `GET /v1/models`
   verifies; with no runtime installed it must keep reporting `unavailable`
   (verified in `artifacts/android/build-packet.md` for the initial build).
2. `npm run splash:accept` semantics carry over unchanged: loopback-only
   requests, no redirects, no credentials, verified citations, stopped-engine
   degradation to deterministic search.
3. Any request from the app to a non-loopback destination, or any runtime
   listening on a non-loopback interface, fails review.

## Explicitly out of scope

No external servers, no Mac relay, no cloud inference, no telemetry, no model
weights in this repository or in the APK, and no change to evidence ownership:
Rust/WASM remains in charge of eligibility, bounds and verification.
