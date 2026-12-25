import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { storedPaneWidths } from "../store-persist";
import { useStore } from "../store";
import { ResizeHandle } from "./ResizeHandle";

// jsdom has no PointerEvent; a mouse event carries the same fields.
if (typeof window.PointerEvent === "undefined") window.PointerEvent = class extends MouseEvent {} as unknown as typeof PointerEvent;

/** jsdom has no layout: the pane is `width` wide in a row of 1000. */
function setup(width: number, props: Partial<Parameters<typeof ResizeHandle>[0]> = {}) {
  const onResize = vi.fn();
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({ width } as DOMRect);
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(1000);
  HTMLElement.prototype.setPointerCapture = vi.fn();
  render(<div><aside><ResizeHandle label="Resize" edge="left" min={320} keep={400} onResize={onResize} {...props} /></aside></div>);
  return { handle: screen.getByRole("separator", { name: "Resize" }), onResize };
}

afterEach(() => vi.restoreAllMocks());

describe("ResizeHandle", () => {
  it("says its width and limits and moves with the keyboard", () => {
    const { handle, onResize } = setup(500);
    expect(handle).toHaveAttribute("aria-valuenow", "500");
    expect(handle).toHaveAttribute("aria-valuemin", "320");
    expect(handle).toHaveAttribute("aria-valuemax", "600");
    for (const key of ["ArrowLeft", "ArrowRight", "Home", "End"]) fireEvent.keyDown(handle, { key });
    expect(onResize.mock.calls).toEqual([[516], [484], [320], [600]]);
  });
  it("follows the pointer, leaves room for the chat, and saves on release", () => {
    const { handle, onResize } = setup(500);
    fireEvent.pointerDown(handle, { button: 0, clientX: 500, pointerId: 1 });
    expect(document.documentElement.dataset.resizing).toBe("");
    fireEvent.pointerMove(handle, { clientX: 100 });
    expect(handle.parentElement?.style.getPropertyValue("--pane-width")).toBe("600px");
    expect(onResize).not.toHaveBeenCalled();
    fireEvent.pointerUp(handle);
    expect(onResize).toHaveBeenCalledExactlyOnceWith(600);
    expect(document.documentElement.dataset.resizing).toBeUndefined();
  });
  it("returns to the usual width on a double click", () => {
    const { handle, onResize } = setup(500);
    fireEvent.doubleClick(handle);
    expect(onResize).toHaveBeenCalledExactlyOnceWith(null);
  });
  it("closes a pane dragged well below its smallest width, and keeps its width", () => {
    const onClose = vi.fn();
    const { handle, onResize } = setup(264, { edge: "right", min: 220, max: 420, keep: 0, onClose });
    fireEvent.pointerDown(handle, { button: 0, clientX: 264, pointerId: 1 });
    fireEvent.pointerMove(handle, { clientX: 160 });
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.pointerMove(handle, { clientX: 100 });
    expect(onClose).toHaveBeenCalledOnce();
    expect(onResize).not.toHaveBeenCalled();
    expect(handle.parentElement?.style.getPropertyValue("--pane-width")).toBe("264px");
  });
  it("is remembered in this browser, and damaged storage is ignored", () => {
    useStore.getState().setPaneWidth("panel", 700);
    expect(storedPaneWidths()).toEqual({ sidebar: null, panel: 700 });
    localStorage.setItem("mono_pane_widths", '{"panel":"wide","sidebar":-4}');
    expect(storedPaneWidths()).toEqual({ sidebar: null, panel: null });
  });
});
