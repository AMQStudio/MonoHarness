export type ApprovalPreset = "yolo" | "auto" | "request" | "strict";
export type ValvePresetPatch = { mode: string; pending_approval: boolean; chain_brake: boolean };

/**
 * The four UI presets compiled to the server's real `[valve]` section
 * keys (`valve.mode` ∈ enforcing|partial|off, `valve.pending_approval`,
 * `valve.chain_brake`). The previous flat `approval_mode`/`hitl_r*` keys
 * do not exist server-side and every save 400'd. Sent nested via
 * `patchConfig` (dotted keys expand the same way for schema saves).
 */
export const APPROVAL_PRESETS: Record<ApprovalPreset, ValvePresetPatch> = {
  yolo: { mode: "off", pending_approval: false, chain_brake: false },
  auto: { mode: "partial", pending_approval: false, chain_brake: false },
  request: { mode: "enforcing", pending_approval: true, chain_brake: false },
  strict: { mode: "enforcing", pending_approval: true, chain_brake: true },
};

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
  for (const id of ["yolo", "auto", "request", "strict"] as const) {
    const p = APPROVAL_PRESETS[id];
    if (mode === p.mode && pending === p.pending_approval && chain === p.chain_brake) return id;
  }
  return null;
}
