import { useSyncExternalStore } from "react";

/** Phones: the chat list and the side panel are full-screen layers. */
export const PHONE = "(max-width: 767px)";
/** Wide enough for the side panel to sit beside the chat. */
export const WIDE = "(min-width: 1200px)";

export function useMedia(query: string): boolean {
  return useSyncExternalStore(
    (onChange) => {
      const mq = window.matchMedia(query);
      mq.addEventListener("change", onChange);
      return () => mq.removeEventListener("change", onChange);
    },
    () => window.matchMedia(query).matches,
  );
}
