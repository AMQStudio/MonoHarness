/** Brings a message of the open conversation into view and gives it the focus. */
export function showInThread(id: string) {
  const at = document.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(id)}"]`);
  at?.scrollIntoView({ block: "center", behavior: window.matchMedia("(prefers-reduced-motion: reduce)").matches ? "auto" : "smooth" });
  at?.focus({ preventScroll: true });
}
