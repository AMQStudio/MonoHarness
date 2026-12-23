import { describe, expect, it, vi, beforeEach } from "vitest";
import { screen } from "@testing-library/react";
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

  it("Settings -> AI Model does not render a Thinking depth control", async () => {
    useStore.setState({ settingsOpen: true, settingsScope: "global", settingsTab: "model" });
    renderWithStore(<ScopedSettings />);

    await screen.findByRole("radiogroup", { name: /Models/i });
    expect(screen.queryByTestId("settings-reasoning-effort")).toBeNull();
    expect(screen.queryByLabelText(/Thinking depth/i)).toBeNull();
  });
});
