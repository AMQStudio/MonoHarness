import { useLayoutEffect, useRef, type RefObject } from "react";

/**
 * Gives the focus back to what had it before a layer opened, once the layer closes or goes away.
 * Focus that has moved somewhere else in the meantime stays there.
 */
export function useFocusReturn(open: boolean, layer: RefObject<HTMLElement | null>): void {
  const frame = useRef(0);
  useLayoutEffect(() => {
    if (!open) return;
    cancelAnimationFrame(frame.current);
    const opener = document.activeElement;
    if (!(opener instanceof HTMLElement) || layer.current?.contains(opener)) return;
    return () => {
      const inside = layer.current;
      frame.current = requestAnimationFrame(() => {
        const at = document.activeElement;
        if (opener.isConnected && (at === null || at === document.body || inside?.contains(at))) opener.focus({ preventScroll: true });
      });
    };
  }, [open, layer]);
}
