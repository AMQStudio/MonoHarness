import type { Dictionary } from "../i18n";

export type ApprovalPreset = "never_ask" | "auto" | "request" | "strict";
type ValvePresetPatch = { mode: string; pending_approval: boolean; chain_brake: boolean };

/**
 * Presets of the `[valve]` section. A held action asks only while `pending_approval` is on; without
 * it a risky step that comes from untrusted content is refused, and every other step runs. With
 * `mode = "off"` nothing is checked at all.
 */
export const APPROVAL_PRESETS: Record<ApprovalPreset, ValvePresetPatch> = {
  never_ask: { mode: "off", pending_approval: false, chain_brake: false },
  auto: { mode: "partial", pending_approval: false, chain_brake: false },
  request: { mode: "enforcing", pending_approval: true, chain_brake: false },
  strict: { mode: "enforcing", pending_approval: true, chain_brake: true },
};

/** The modes a person chooses from. */
export const OFFERED_PRESETS = ["request", "auto", "never_ask"] as const;

/** Reads one valve value from live config (nested `valve{}` or flat dotted). */
export function valveValue(config: Record<string, unknown>, key: string): unknown {
  const nested = config.valve;
  if (nested && typeof nested === "object") {
    const v = (nested as Record<string, unknown>)[key];
    if (v !== undefined) return v;
  }
  return config[`valve.${key}`];
}

export function detectPreset(config: Record<string, unknown>): ApprovalPreset | null {
  const mode = valveValue(config, "mode");
  const pending = valveValue(config, "pending_approval");
  const chain = valveValue(config, "chain_brake");
  if (typeof mode !== "string") return null;
  for (const id of ["never_ask", "auto", "request", "strict"] as const) {
    const p = APPROVAL_PRESETS[id];
    if (mode === p.mode && pending === p.pending_approval && chain === p.chain_brake) return id;
  }
  return null;
}

/** The words for each preset; they must stay true to what the preset does. */
export function presetText(t: Dictionary): Record<ApprovalPreset, { label: string; short: string; hint: string }> {
  return {
    request: { label: t.permAsk, short: t.permAskShort, hint: t.permAskHint },
    auto: { label: t.permBlock, short: t.permBlockShort, hint: t.permBlockHint },
    never_ask: { label: t.permNever, short: t.permNeverShort, hint: t.permNeverHint },
    strict: { label: t.permStrict, short: t.permAskShort, hint: t.permStrictHint },
  };
}
