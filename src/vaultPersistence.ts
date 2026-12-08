// Encrypted on-device vault persistence for user-imported mail (Android
// WebView desk only, VADR-002 / VADR-005 / VADR-013).
//
// This module encapsulates ALL interaction with the native host's `vault*`
// members (`window.vestrumAndroid`, see src/nativeHost.ts and
// android/.../HostBridge.java). When those members are absent — a plain web
// browser — every function here is a no-op and the desk keeps its 100%
// unchanged web behavior: nothing is persisted, nothing is read.
//
// When present, the Android host mirrors user-imported `.eml` messages into
// its SQLCipher-encrypted `vault.db` (StrongBox/TEE-wrapped DEK) using the
// exact Rust-assigned source id as the external id, so review flags,
// deletions and `Clear session` persist encrypted at rest across app
// restarts. Bundled demo/sample sources are NEVER written to that local
// user account; on Android they are only mirrored into the separate
// "bundled-clinton" account via vaultSeedBundled (never returned by
// vaultLoadPersisted, never wiped by Clear session).
import { nativeHost, parseJson } from "./nativeHost";

export type PersistedEmlItem = {
  occurrence_id: string;
  external_id: string;
  reviewed: boolean;
  raw_eml_base64: string;
};
export type VaultLoadResult = { ready: boolean; items: PersistedEmlItem[] };
// One hybrid-search hit from the native vault (ING-598 / VADR-018):
// `external_id` is the exact Rust-assigned source id of a reviewed persisted
// message; start/end/text are the matched span in its decoded body.
export type HybridHit = {
  external_id: string;
  occurrence_id: string;
  start: number;
  end: number;
  text: string;
  rrf_score: number;
};
export type VaultStatus = {
  ready: boolean;
  schemaVersion?: string | null;
  counts?: Record<string, unknown>;
  /** Per-account live occurrence counts, e.g. {"local-owner":N, "bundled-clinton":M}. */
  accounts?: Record<string, number>;
  embedding?: Record<string, unknown>;
};

/** True when the native host exposes the full vault* persistence surface. */
export function vaultPersistenceActive(): boolean {
  const h = nativeHost();
  return Boolean(
    h?.vaultStatus &&
      h.vaultLoadPersisted &&
      h.vaultSaveEml &&
      h.vaultSetReviewed &&
      h.vaultDeleteSource &&
      h.vaultClear,
  );
}

/** Vault status (`{ready, …}`) or null when the host has no vault surface. */
export function vaultStatus(): VaultStatus | null {
  const h = nativeHost();
  if (!h?.vaultStatus) return null;
  try {
    return parseJson<VaultStatus>(h.vaultStatus());
  } catch {
    return null;
  }
}

/**
 * All persisted user-imported mail: `{ready, items}` or null when the host
 * has no vault surface. `ready: false` means the encrypted store is
 * unavailable (the desk then keeps its normal boot behavior).
 */
export function loadPersistedEmls(): VaultLoadResult | null {
  const h = nativeHost();
  if (!h?.vaultLoadPersisted) return null;
  try {
    const parsed = parseJson<VaultLoadResult>(h.vaultLoadPersisted());
    if (!parsed || typeof parsed.ready !== "boolean" || !Array.isArray(parsed.items))
      return null;
    return parsed;
  } catch {
    return null;
  }
}

// Whether persisted encrypted user sources are currently active (the boot
// restored them, or a user import was mirrored). Drives the truthful Vault
// summary line ("saved encrypted on this device" vs "in memory").
let persistedActive = false;
export function isPersistedActive(): boolean {
  return persistedActive;
}
export function markPersistedActive(): void {
  persistedActive = true;
}

/**
 * Mirror one user-imported message into the encrypted vault.
 * `externalId` is the exact Rust-assigned source id. Returns true when the
 * native side accepted it; a plain browser (or a failed call) returns false
 * and nothing happens.
 */
export function savePersistedEml(
  externalId: string,
  rawEmlBase64: string,
  reviewed: boolean,
): boolean {
  const h = nativeHost();
  if (!h?.vaultSaveEml) return false;
  try {
    const r = parseJson<{ ok: boolean }>(h.vaultSaveEml(externalId, rawEmlBase64, reviewed));
    if (r?.ok) persistedActive = true;
    return Boolean(r?.ok);
  } catch {
    return false;
  }
}

/** Apply the exact review flag of one persisted source (no-op on the web). */
export function setPersistedReviewed(externalId: string, reviewed: boolean): void {
  const h = nativeHost();
  if (!h?.vaultSetReviewed) return;
  try {
    h.vaultSetReviewed(externalId, reviewed);
  } catch {
    // Persistence is best-effort; the in-RAM desk is already updated.
  }
}

/** Delete one persisted source (no-op on the web). */
export function deletePersistedSource(externalId: string): void {
  const h = nativeHost();
  if (!h?.vaultDeleteSource) return;
  try {
    h.vaultDeleteSource(externalId);
  } catch {
    // Best-effort mirror; the in-RAM desk removal already happened.
  }
}

/** Wipe the encrypted vault (Clear session; no-op on the web). */
export function clearPersistedVault(): void {
  const h = nativeHost();
  if (!h?.vaultClear) return;
  try {
    h.vaultClear();
  } catch {
    // Best-effort; the in-RAM clear already happened.
  }
  persistedActive = false;
}

/**
 * Hybrid (lexical + on-device semantic) search over the encrypted vault of
 * reviewed user-imported mail (Android only, ING-598 / VADR-018), through
 * `window.vestrumAndroid.vaultSearchHybrid`. Returns the ranked hits'
 * `external_id`s + spans, or `[]` when the bridge is absent or the runtime
 * reports `ready: false` — in a plain browser this is a zero-overhead no-op
 * and the desk keeps its 100% web behavior. The hits are only ever used as
 * retrieval hints for Rust `prepare`; Rust alone decides what becomes
 * evidence and verifies every citation.
 */
export function searchPersistedHybrid(query: string, limit = 4): HybridHit[] {
  const h = nativeHost();
  if (!h?.vaultSearchHybrid) return [];
  try {
    const parsed = parseJson<{ ready?: boolean; hits?: HybridHit[] }>(
      h.vaultSearchHybrid(query, limit),
    );
    if (!parsed || parsed.ready !== true || !Array.isArray(parsed.hits)) return [];
    return parsed.hits.filter(
      (hit) => hit && typeof hit.external_id === "string" && hit.external_id.length > 0,
    );
  } catch {
    return [];
  }
}

/** Decode a base64 string to exact bytes (for re-importing a persisted .eml). */
export function decodeBase64(b64: string): Uint8Array {
  const bin = atob(b64);
  const out = new Uint8Array(bin.length);
  for (let i = 0; i < bin.length; i++) out[i] = bin.charCodeAt(i);
  return out;
}

// --- bundled archive seeding (Android only, ING-598 / VADR-018) -----------
//
// When the default boot loaded the bundled archive (vaultKind "clinton") and
// the native host exposes vaultSeedBundled, the desk mirrors the booted
// archive sources' exact raw .eml bytes into the native "bundled-clinton"
// account of the encrypted vault (in bounded batches, once). That account is
// never returned by vaultLoadPersisted and never wiped by Clear session, so
// user-import semantics are untouched; the on-device hybrid search then
// covers the bundled archive too. In a plain browser every function here is
// a no-op and behavior is 100% unchanged.

export type BundledSeedItem = {
  external_id: string;
  raw_eml_base64: string;
  reviewed: boolean;
};
export type BundledSeedResult = { ok: boolean; seeded: number; total: number };

/** True when the native host can seed the bundled archive account. */
export function bundledSeedingAvailable(): boolean {
  return Boolean(nativeHost()?.vaultSeedBundled);
}

/** Live occurrence count of the bundled account from vaultStatus, or null
 *  when the host does not report per-account counts. */
export function bundledAccountCount(): number | null {
  const st = vaultStatus();
  const n = st?.accounts?.["bundled-clinton"];
  return typeof n === "number" ? n : null;
}

/**
 * Seed one bounded batch of bundled archive items into the encrypted
 * "bundled-clinton" account via `vaultSeedBundled`. Returns the parsed
 * `{ok, seeded, total}` envelope, or null when the bridge is absent or the
 * call failed (a plain browser is a zero-overhead no-op).
 */
export function seedBundledBatch(items: BundledSeedItem[]): BundledSeedResult | null {
  const h = nativeHost();
  if (!h?.vaultSeedBundled || items.length === 0) return null;
  try {
    const r = parseJson<BundledSeedResult>(h.vaultSeedBundled(JSON.stringify(items)));
    if (r && typeof r.ok === "boolean") return r;
    return null;
  } catch {
    return null;
  }
}
