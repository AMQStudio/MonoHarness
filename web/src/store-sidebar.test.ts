import { beforeEach, describe, expect, it, vi } from "vitest";

// Dynamic import is intentional: the store reads localStorage at module init, so each
// case re-imports a fresh module (after resetModules) to observe initialization.

describe("sidebar width and collapsed persistence", () => {
  beforeEach(() => {
    localStorage.clear();
    vi.resetModules();
  });

  it("defaults to 288 expanded and clamps+persist width", async () => {
    const { useStore } = await import("./store");
    expect(useStore.getState().sidebarWidth).toBe(288);
    expect(useStore.getState().sidebarCollapsed).toBe(false);

    useStore.getState().setSidebarWidth(100);
    expect(useStore.getState().sidebarWidth).toBe(220);
    expect(localStorage.getItem("mono_sidebar_width")).toBe("220");

    useStore.getState().setSidebarWidth(9999);
    expect(useStore.getState().sidebarWidth).toBe(420);
    expect(localStorage.getItem("mono_sidebar_width")).toBe("420");

    useStore.getState().setSidebarWidth(333);
    expect(useStore.getState().sidebarWidth).toBe(333);
    expect(localStorage.getItem("mono_sidebar_width")).toBe("333");
  });

  it("initializes width and collapsed from localStorage (clamped)", async () => {
    localStorage.setItem("mono_sidebar_width", "1000");
    localStorage.setItem("mono_sidebar_collapsed", "1");
    const { useStore } = await import("./store");
    expect(useStore.getState().sidebarWidth).toBe(420);
    expect(useStore.getState().sidebarCollapsed).toBe(true);
  });

  it("toggleSidebar persists collapsed state", async () => {
    const { useStore } = await import("./store");
    useStore.setState({ sidebarCollapsed: false });
    useStore.getState().toggleSidebar();
    expect(useStore.getState().sidebarCollapsed).toBe(true);
    expect(localStorage.getItem("mono_sidebar_collapsed")).toBe("1");
    useStore.getState().toggleSidebar();
    expect(useStore.getState().sidebarCollapsed).toBe(false);
    expect(localStorage.getItem("mono_sidebar_collapsed")).toBe("0");
  });
});
