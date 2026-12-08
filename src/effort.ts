// Pure per-request effort policy — no DOM, no imports, unit-testable from
// Node (scripts/tests/effort-policy.test.mjs).
//
// The UI offers Instant / Default / Think longer. The Rust core bakes the
// *token* budget of each level into every prepared request (core/src/splash.rs,
// `Effort::max_tokens` / `Effort::thinking`, enforced by the engine through
// `max_tokens` and `chat_template_kwargs.enable_thinking`); this module owns
// the matching per-request *transport* time budget and the on-device
// capability check, so an effort level can never be a decorative label:
// unknown levels are refused by Rust before anything is prepared, and a
// level the active engine cannot honor is disabled explicitly at the
// control (see effortSupport).
//
// The visible UI shows ONLY the level names — token counts, context sizes
// and timeouts are internal plumbing and are never rendered.

export type Effort = "instant" | "default" | "think";

export type EffortSpec = {
  id: Effort;
  label: string;
  /** Short plain-English hint shown in the menu; never contains numbers. */
  hint: string;
  /** Completion-token budget baked into the prepared request by Rust. */
  maxTokens: number;
  /** On-device context (tokens) the level needs to run. */
  contextTokens: number;
  /** Transport time budget the host enforces for this one request. */
  timeoutMs: number;
  /** Whether the prepared request enables the model's reasoning template. */
  thinking: boolean;
};

export const EFFORTS: readonly EffortSpec[] = [
  {
    id: "instant",
    label: "Instant",
    hint: "Quick reply",
    maxTokens: 512,
    contextTokens: 4096,
    timeoutMs: 45_000,
    thinking: false,
  },
  {
    id: "default",
    label: "Default",
    hint: "Balanced reply",
    maxTokens: 2048,
    contextTokens: 4096,
    timeoutMs: 90_000,
    thinking: false,
  },
  {
    id: "think",
    label: "Think longer",
    hint: "Careful, step-by-step reply",
    maxTokens: 4096,
    contextTokens: 16384,
    timeoutMs: 180_000,
    thinking: true,
  },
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

// Capabilities reported by a native on-device adapter (the Android host
// reports the active engine's output cap, context cap and thinking switch
// through `vestrumAndroid.engineState()`). `null` means no native adapter:
// the loopback host enforces the prepared budgets as sent.
export type EngineCaps = {
  maxOutputCap?: number;
  maxContextCap?: number;
  thinking?: boolean;
};

export type EffortSupport = { ok: boolean; reason?: string };

// A level is unsupported when the active on-device engine cannot honor it:
// Think longer needs the large (16K) on-device context and the reasoning
// template, so it is explicitly disabled where the engine reports a small
// context or thinking off (e.g. the LiteRT-LM EKV4096 adapter), instead of
// being silently capped or silently re-labelled. The reason strings are
// shown in the UI and therefore never mention token counts or seconds.
export function effortSupport(effort: Effort, caps: EngineCaps | null): EffortSupport {
  if (!caps) return { ok: true };
  const spec = effortSpec(effort);
  const contextCap = caps.maxContextCap;
  if (contextCap !== undefined && spec.contextTokens > contextCap)
    return {
      ok: false,
      reason:
        spec.label +
        " needs a larger on-device context than this engine provides, so it is off here.",
    };
  if (spec.thinking && caps.thinking === false)
    return {
      ok: false,
      reason:
        spec.label + " turns on reasoning, which this on-device engine does not support, so it is off here.",
    };
  return { ok: true };
}
