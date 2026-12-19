import { DICTS } from "../i18n";
import { useStore } from "../store";

/** The dictionary of the current UI locale. */
export function useT() {
  return DICTS[useStore((s) => s.resolvedLocale)];
}
