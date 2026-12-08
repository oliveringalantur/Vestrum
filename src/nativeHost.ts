// Typed view of the narrow native host surface (`window.vestrumAndroid`)
// that the Android debug shell injects. Every member is optional: in a plain
// browser the object is absent and the app keeps its pure web behavior
// (see src/envelope.ts for the saveBytes hook and android/…/HostBridge.java).
//
// Inference-related members (the on-device engine: LiteRT-LM .litertlm or
// llama.cpp .gguf, behind one native host surface):
// - engineIdentity(): JSON `{"model": string, "sha256"?: string}` pinned by
//   the native host after it verified the model file against its provenance
//   manifest, or "" while no model is loaded. The model id carries the
//   runtime format and digest, e.g. `litertlm/<file>@sha256:<hex>` or
//   `llamacpp/<file>@sha256:<hex>`. The page forwards it to the Rust core
//   (splashSetEnginePin), which pins every engine check to it.
// - engineState(): JSON status of the native engine loader:
//   `{state: "none"|"loading"|"ready"|"error", file?, bytes?, sha256?, model?, backend?, load_ms?, error?}`
//   plus the active engine's capabilities `maxOutputCap`, `maxContextCap` and
//   `thinking` (read by src/effort.ts to disable unsupported effort levels).
// - listModels(): JSON array of staged model files:
//   `[{name, display?, size, pinned, active}]` from the user-granted staging
//   folder; `display` is the clean manifest name (raw file names and hashes
//   stay off the primary UI labels).
// - pickModelFolder(): opens the system folder picker (SAF tree grant) for
//   the staging folder, e.g. Download/Vestrum.
// - selectModel(name): starts a background load of that staged file
//   (copy to app-private storage → SHA-256 → manifest check → engine load);
//   returns JSON `{started: boolean, error?: string}`.
export type NativeModelEntry = {
  name: string;
  /** Clean display name from the pinned manifest (e.g. "LFM-3-1.7B-QAT"). */
  display?: string;
  size: number;
  pinned: boolean;
  active: boolean;
};
export type NativeEngineState = {
  state: "none" | "loading" | "ready" | "error";
  file?: string;
  bytes?: number;
  sha256?: string;
  model?: string;
  backend?: string;
  load_ms?: number;
  error?: string;
  // Capabilities of the ACTIVE on-device engine (LiteRtEngine.kt or
  // LlamaCppEngine.kt): the output-token cap and context-token cap for one
  // reply/context and whether the reasoning template is honored. The effort
  // control uses them to disable levels the engine cannot honor (see
  // src/effort.ts).
  maxOutputCap?: number;
  maxContextCap?: number;
  thinking?: boolean;
};
// Encrypted persistent vault for user-imported mail (Android only,
// VADR-002/005/013): the page mirrors every user-imported .eml into the
// on-device SQLCipher store through these six members; each returns a clean
// JSON envelope and never throws. Absent in a plain browser, where every
// vault* call is a no-op and the desk keeps its 100% web behavior.
// - vaultStatus(): JSON {ready, schemaVersion, counts, accounts} where
//   accounts maps each encrypted account id ("local-owner",
//   "bundled-clinton") to its live occurrence count.
// - vaultLoadPersisted(): JSON {ready, items: [{occurrence_id, external_id,
//   reviewed, raw_eml_base64}]} — all non-deleted persisted mail, ordered by
//   created_at. On boot, items.length > 0 restores the user's vault instead
//   of the bundled demo archive.
// - vaultSaveEml(externalId, rawEmlBase64, reviewed): persists one message;
//   returns {ok, occurrence_id?} or {ok:false, error}. externalId is the
//   exact Rust-assigned source id, so review/delete map 1:1.
// - vaultSetReviewed(externalId, reviewed): applies the exact review flag;
//   returns {ok} or {ok:false, error}.
// - vaultDeleteSource(externalId): deletes the persisted source; returns {ok}.
// - vaultClear(): wipes the whole encrypted local account (Clear session);
//   returns {ok, removed}.
// - vaultSearchHybrid(query, limit): hybrid (lexical + on-device semantic)
//   search over the encrypted vault of REVIEWED mail (ING-598 / VADR-018).
//   Returns JSON {ready, encoderId?, hits:
//   [{external_id, occurrence_id, start, end, text, rrf_score}]}, or
//   {ready:false, hits:[]} when unavailable. The hits' external_ids are the
//   exact Rust-assigned source ids and are only ever used as retrieval hints
//   to Rust prepare; Rust remains the sole authority for evidence and
//   citation verification.
// - vaultSeedBundled(itemsJson): seeds the bundled archive account
//   ("bundled-clinton") inside the encrypted vault with a JSON array of
//   {external_id, raw_eml_base64, reviewed}. Idempotent: already-present
//   external ids are skipped. Returns {ok, seeded, total} or {ok:false,
//   error}. The bundled account is never returned by vaultLoadPersisted and
//   never wiped by vaultClear (Clear session only clears user-imported mail).
// Device-only speech-to-text bridge (Android 13+ ON-DEVICE SpeechRecognizer
// only — never the network recognizer; audio never leaves the device through
// this app). startDictation begins a session and returns JSON {started,
// error?}; speechState is polled and returns
// {state: "none"|"listening"|"result"|"error", text?, error?};
// stopDictation stops and destroys the recognizer (idempotent).
export type NativeSpeechState = {
  state: "none" | "listening" | "result" | "error";
  text?: string;
  error?: string;
};
export type NativeHost = {
  vestrumAndroid?: {
    saveBytes?: (base64: string, name: string, mime: string) => void;
    log?: (message: string) => void;
    engineIdentity?: () => string;
    engineState?: () => string;
    listModels?: () => string;
    pickModelFolder?: () => void;
    selectModel?: (name: string) => string;
    startDictation?: (lang: string) => string;
    speechState?: () => string;
    stopDictation?: () => void;
    vaultStatus?: () => string;
    vaultLoadPersisted?: () => string;
    vaultSaveEml?: (externalId: string, rawEmlBase64: string, reviewed: boolean) => string;
    vaultSetReviewed?: (externalId: string, reviewed: boolean) => string;
    vaultDeleteSource?: (externalId: string) => string;
    vaultClear?: () => string;
    vaultSearchHybrid?: (query: string, limit: number) => string;
    vaultSeedBundled?: (itemsJson: string) => string;
  };
};
export function nativeHost(): NativeHost["vestrumAndroid"] {
  return (window as unknown as NativeHost).vestrumAndroid;
}
export function parseJson<T>(raw: string | undefined): T | null {
  if (!raw) return null;
  try {
    return JSON.parse(raw) as T;
  } catch {
    return null;
  }
}
