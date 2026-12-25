import { useStore } from "../store";
import type { UiMessage } from "../api/types";

/** Brings a message of the open chat into view and gives it the focus. Reads the older pages of the chat until it is there. */
export async function showInThread(wanted: (m: UiMessage) => boolean) {
  const place = useStore.getState().activePlace;
  let found = useStore.getState().messages.find(wanted);
  while (!found && place && (await useStore.getState().loadOlder(place)) && useStore.getState().activePlace === place) {
    found = useStore.getState().messages.find(wanted);
  }
  if (!found) return;
  const { id } = found;
  requestAnimationFrame(() => {
    const at = document.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(id)}"]`);
    at?.scrollIntoView({ block: "center", behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
    at?.focus({ preventScroll: true });
  });
}
