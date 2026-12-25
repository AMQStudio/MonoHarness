import { beforeEach, describe, expect, it, vi } from "vitest";

// The store reads localStorage when the module loads, so each case imports a fresh one.
describe("hidden chat list", () => {
  beforeEach(() => {
    localStorage.clear();
    vi.resetModules();
  });

  it("is shown by default and remembers being hidden", async () => {
    const first = (await import("./store")).useStore;
    expect(first.getState().sidebarCollapsed).toBe(false);
    first.getState().toggleSidebar();
    vi.resetModules();
    const second = (await import("./store")).useStore;
    expect(second.getState().sidebarCollapsed).toBe(true);
    second.getState().toggleSidebar();
    expect(localStorage.getItem("mono_sidebar_collapsed")).toBe("0");
  });
});
