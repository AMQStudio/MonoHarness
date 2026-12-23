import type { AliasModel } from "../api/types";
import type { State } from "../store-types";
import { nearestSupportedEffort } from "./utils";

type ModelState = Pick<State, "models" | "souls" | "activeSoulId" | "composerModel" | "composerEffort" | "deploymentMode">;

/**
 * The model of the next message: the one chosen here, else the assistant's, else the general one.
 * Hosted accounts only get a model they may use; elsewhere a retired one stays visible as chosen.
 */
export function modelInUse(s: ModelState): { alias: string; model?: AliasModel } {
  const managed = s.deploymentMode === "managed";
  const usable = managed ? s.models.filter((m) => !m.retired) : s.models;
  const wanted = [s.composerModel, s.souls.find((x) => x.id === s.activeSoulId)?.model, s.models.find((m) => m.current)?.alias].filter((x): x is string => Boolean(x));
  const known = wanted.find((alias) => usable.some((m) => m.alias === alias));
  const alias = managed ? known ?? usable[0]?.alias ?? "" : wanted[0] ?? "";
  return { alias, model: s.models.find((m) => m.alias === alias) };
}

/** Thinking level of the next message; none when the model declares no levels. */
export function effortInUse(s: ModelState): string | undefined {
  const levels = modelInUse(s).model?.efforts ?? [];
  if (levels.length === 0) return undefined;
  return levels.includes(s.composerEffort) ? s.composerEffort : nearestSupportedEffort(s.composerEffort, levels);
}
