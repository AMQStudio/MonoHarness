import type { AliasModel } from "../api/types";
import type { State } from "../store-types";
import type { Dictionary } from "../i18n";
import { nearestSupportedEffort } from "./utils";

type ModelState = Pick<State, "models" | "souls" | "activeSoulId" | "deploymentMode">;

/**
 * The model of the next message: the assistant's own, else the general one.
 * Hosted accounts only get a model they may use; elsewhere a retired one stays visible as chosen.
 */
export function modelInUse(s: ModelState): { alias: string; model?: AliasModel } {
  const managed = s.deploymentMode === "managed";
  const usable = managed ? s.models.filter((m) => !m.retired) : s.models;
  const wanted = [s.souls.find((x) => x.id === s.activeSoulId)?.model, s.models.find((m) => m.current)?.alias].filter((x): x is string => Boolean(x));
  const known = wanted.find((alias) => usable.some((m) => m.alias === alias));
  const alias = managed ? known ?? usable[0]?.alias ?? "" : wanted[0] ?? "";
  return { alias, model: s.models.find((m) => m.alias === alias) };
}

/** `effort` as this model knows it; none when it declares no levels. */
export function effortOf(model: AliasModel | undefined, effort: string | undefined): string | undefined {
  const levels = model?.efforts ?? [];
  if (levels.length === 0 || !effort) return undefined;
  return levels.includes(effort) ? effort : nearestSupportedEffort(effort, levels);
}

export function effortLabel(level: string, t: Dictionary): string {
  const labels: Record<string, string> = {
    off: t.effortOff, none: t.effortOff, minimal: t.effortMinimal, low: t.effortLow, medium: t.effortMedium,
    high: t.effortHigh, xhigh: t.effortXHigh, max: t.effortMax,
  };
  return labels[level] ?? level;
}
