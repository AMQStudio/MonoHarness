import { act } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { pushBackLayer, syncUrlState } from "./urlState";
import { useStore } from "../store";
import { chat, phoneMatchMedia } from "../test-utils/render";

const originalMatchMedia = window.matchMedia;

const pop = async () => {
  const done = new Promise<void>((resolve) => {
    window.addEventListener("popstate", () => resolve(), { once: true });
    window.history.back();
  });
  await done;
};

describe("phone url history and back order", () => {
  let stop = () => {};

  beforeEach(() => {
    window.matchMedia = phoneMatchMedia;
    localStorage.clear();
    sessionStorage.clear();
    window.history.replaceState(null, "", "/");
    useStore.setState({
      bootReady: true,
      initialLoading: false,
      souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }],
      conversations: [chat({ place: "web:soul", title: "Mono" }), chat({ place: "web:sushi", title: "Sushi", main: "sushi" })],
      activePlace: null,
      panel: null,
      scheduledPage: null,
      settingsOpen: false,
      settingsMenu: false,
      settingsSection: "general",
      settingsItem: null,
    });
    stop = syncUrlState();
  });

  afterEach(() => {
    stop();
    window.matchMedia = originalMatchMedia;
    vi.restoreAllMocks();
  });

  it("walks back through dialog, panel, chat, list, and the tab before", async () => {
    act(() => useStore.getState().openScheduled({}));
    expect(window.location.search).toBe("?page=scheduled");

    act(() => useStore.getState().closeChat());
    expect(window.location.search).toBe("");

    await act(() => useStore.getState().selectSession("web:soul"));
    expect(window.location.search).toBe("?place=web%3Asoul");

    act(() => useStore.getState().openPanel("tasks"));
    expect(window.location.search).toBe("?place=web%3Asoul&panel=tasks");

    const closeDialog = vi.fn();
    const release = pushBackLayer(closeDialog);

    await pop();
    expect(closeDialog).toHaveBeenCalledTimes(1);
    expect(useStore.getState().panel).toBe("tasks");
    release();

    await pop();
    expect(useStore.getState().panel).toBeNull();
    expect(useStore.getState().activePlace).toBe("web:soul");

    await pop();
    expect(useStore.getState().activePlace).toBeNull();
    expect(window.location.search).toBe("");

    await pop();
    expect(useStore.getState().scheduledPage).not.toBeNull();
    expect(window.location.search).toBe("?page=scheduled");
  });

  it("walks from a settings section back to the settings menu and then the tab before", async () => {
    act(() => useStore.getState().setSettings(true, "plugins"));
    expect(window.location.search).toBe("?settings=plugins");

    act(() => useStore.getState().openSettingsMenu());
    expect(window.location.search).toBe("?page=settings");

    act(() => useStore.getState().setSettings(true, "models"));
    expect(window.location.search).toBe("?settings=models");

    await pop();
    expect(useStore.getState().settingsOpen).toBe(true);
    expect(useStore.getState().settingsMenu).toBe(true);
    expect(window.location.search).toBe("?page=settings");

    await pop();
    expect(useStore.getState().settingsOpen).toBe(true);
    expect(useStore.getState().settingsMenu).toBe(false);
    expect(useStore.getState().settingsSection).toBe("plugins");
  });

  it("switching top-level phone tabs pushes history so Back returns to the tab before", async () => {
    act(() => useStore.getState().openScheduled({}));
    expect(window.location.search).toBe("?page=scheduled");

    act(() => useStore.getState().setSettings(true, "plugins"));
    expect(window.location.search).toBe("?settings=plugins");

    act(() => useStore.getState().closeChat());
    expect(window.location.search).toBe("");

    await pop();
    expect(useStore.getState().settingsOpen).toBe(true);
    expect(useStore.getState().settingsSection).toBe("plugins");

    await pop();
    expect(useStore.getState().scheduledPage).not.toBeNull();
  });

  it("closing a deep-linked chat replaces the address instead of leaving the app", () => {
    stop();
    window.history.replaceState(null, "", "/?place=web%3Asushi");
    useStore.setState({ activePlace: "web:sushi" });
    stop = syncUrlState();

    act(() => useStore.getState().closeChat());
    expect(useStore.getState().activePlace).toBeNull();
    expect(window.location.search).toBe("");
  });
});
