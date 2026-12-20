import { describe, expect, it, vi, beforeEach } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { Chat } from "./ChatCanvas";
import { ScopedSettings } from "./ScopedSettings";
import { useStore } from "../store";
import { api } from "../api/client";
import { renderWithStore } from "../test-utils/render";

describe("effort discovery in composer and settings", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(api, "getConfig").mockResolvedValue({ model: { alias: "ds", reasoning_effort: "medium" } });
    vi.spyOn(api, "listModels").mockResolvedValue([
      {
        alias: "ds",
        display_name: "DeepSeek Reasoner",
        efforts: ["off", "low", "high", "max"],
        supports_reasoning: true,
        floating: false,
        retired: false,
        current: true,
      },
      {
        alias: "o3",
        display_name: "o3-mini",
        efforts: ["off", "low", "medium", "high"],
        supports_reasoning: true,
        floating: false,
        retired: false,
        current: false,
      },
    ]);
    vi.spyOn(api, "getConfigSchema").mockResolvedValue({ sections: [], settings: [] });
    useStore.setState({
      souls: [{ id: "soul", name: "Mono", instructions: "", is_default: true }],
      activeSoulId: "soul",
      activePlace: "web:1",
      models: [
        {
          alias: "ds",
          display_name: "DeepSeek Reasoner",
          efforts: ["off", "low", "high", "max"],
          supports_reasoning: true,
          floating: false,
          retired: false,
          current: true,
        },
        {
          alias: "o3",
          display_name: "o3-mini",
          efforts: ["off", "low", "medium", "high"],
          supports_reasoning: true,
          floating: false,
          retired: false,
          current: false,
        },
      ],
      composerModel: "ds",
      composerEffort: "medium",
      composerEffortTouched: false,
    });
  });

  it("composer effort menu lists exact model efforts and clamps default effort to nearest supported level", async () => {
    renderWithStore(<Chat />);

    // Default "medium" is not in DeepSeek's ["off", "low", "high", "max"], so it clamps to "high".
    await waitFor(() => expect(useStore.getState().composerEffort).toBe("high"));

    const trigger = screen.getByRole("button", { name: /^Thinking depth:/i });
    expect(trigger).toHaveTextContent("High");
    fireEvent.click(trigger);

    const menu = await screen.findByRole("menu", { name: /Thinking depth/i });
    const items = within(menu).getAllByRole("menuitemradio");
    expect(items).toHaveLength(4);
    expect(items.map((el) => el.textContent)).toEqual([
      expect.stringContaining("Off"),
      expect.stringContaining("Low"),
      expect.stringContaining("High"),
      expect.stringContaining("Max"),
    ]);
    expect(within(menu).queryByText(/^Medium/)).toBeNull();
    expect(within(menu).getByRole("menuitemradio", { name: /^High/i })).toHaveAttribute("aria-checked", "true");
  });

  it("composer keeps configured default effort when it is in the model's supported list", async () => {
    useStore.setState({
      composerModel: "o3",
      composerEffort: "medium",
      composerEffortTouched: false,
    });
    renderWithStore(<Chat />);

    await waitFor(() => expect(useStore.getState().composerEffort).toBe("medium"));
    const trigger = screen.getByRole("button", { name: /^Thinking depth:/i });
    expect(trigger).toHaveTextContent("Medium");
    fireEvent.click(trigger);

    const menu = await screen.findByRole("menu", { name: /Thinking depth/i });
    expect(within(menu).getAllByRole("menuitemradio")).toHaveLength(4);
    expect(within(menu).getByRole("menuitemradio", { name: /^Medium/i })).toHaveAttribute("aria-checked", "true");
  });

  it("Settings -> AI Model does not render a Thinking depth control", async () => {
    useStore.setState({ settingsOpen: true, settingsScope: "global", settingsTab: "model" });
    renderWithStore(<ScopedSettings />);

    await screen.findByRole("radiogroup", { name: /Models/i });
    expect(screen.queryByTestId("settings-reasoning-effort")).toBeNull();
    expect(screen.queryByLabelText(/Thinking depth/i)).toBeNull();
  });
});
