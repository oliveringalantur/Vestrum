// Pure per-request effort policy — no DOM, no imports, unit-testable from
// Node (scripts/tests/effort-policy.test.mjs).
//
// The UI offers instant / default / think. The Rust core bakes the *token*
// budget of each level into every prepared request (core/src/splash.rs,
// `Effort::max_tokens` / `Effort::thinking`, enforced by the engine through
// `max_tokens` and `chat_template_kwargs.enable_thinking`); this module owns
// the matching per-request *transport* time budget and the on-device
// capability check, so an effort level can never be a decorative label:
// unknown levels are refused by Rust before anything is prepared, and a
// level the active engine cannot honor is disabled explicitly at the
// control (see effortSupport).

export type Effort = "instant" | "default" | "think";

export type EffortSpec = {
  id: Effort;
  label: string;
  /** Completion-token budget baked into the prepared request by Rust. */
  maxTokens: number;
  /** Transport time budget the host enforces for this one request. */
  timeoutMs: number;
  /** Whether the prepared request enables the model's reasoning template. */
  thinking: boolean;
};

export const EFFORTS: readonly EffortSpec[] = [
  { id: "instant", label: "Instant", maxTokens: 64, timeoutMs: 20_000, thinking: false },
  { id: "default", label: "Default", maxTokens: 256, timeoutMs: 60_000, thinking: false },
  { id: "think", label: "Think", maxTokens: 1024, timeoutMs: 120_000, thinking: true },
];

export const DEFAULT_EFFORT: Effort = "default";

export function parseEffort(value: string): Effort | null {
  return EFFORTS.some((e) => e.id === value) ? (value as Effort) : null;
}

export function effortSpec(effort: Effort): EffortSpec {
  const spec = EFFORTS.find((e) => e.id === effort);
  if (!spec) throw new Error("Unknown effort level: " + effort);
  return spec;
}

// Capabilities reported by a native on-device adapter (the Android debug
// shell's LiteRT-LM engine reports its output cap and thinking switch through
// `vestrumAndroid.engineState()`). `null` means no native adapter: the
// loopback Splash host enforces the prepared budgets as sent.
export type EngineCaps = { maxOutputCap?: number; thinking?: boolean };

export type EffortSupport = { ok: boolean; reason?: string };

// The Android adapter runs a 4,096-token context (EKV4096): system
// instructions + evidence + the current question (+ any permitted history)
// + the output reserve must fit inside it, and it caps one reply at
// MAX_OUTPUT_CAP with the reasoning template disabled (LiteRtEngine.kt).
// Think's 1,024-token reserve exceeds that cap and its thinking template is
// off, so Think is reported as explicitly unsupported there instead of being
// silently capped or silently re-labelled.
export function effortSupport(effort: Effort, caps: EngineCaps | null): EffortSupport {
  if (!caps) return { ok: true };
  const spec = effortSpec(effort);
  const cap = caps.maxOutputCap;
  if (cap !== undefined && spec.maxTokens > cap)
    return {
      ok: false,
      reason:
        spec.label +
        " needs a " +
        spec.maxTokens +
        "-token output budget; this on-device engine caps one reply at " +
        cap +
        " tokens, so the level is off here.",
    };
  if (spec.thinking && caps.thinking === false)
    return {
      ok: false,
      reason:
        spec.label + " enables thinking, which this on-device engine has disabled.",
    };
  return { ok: true };
}
