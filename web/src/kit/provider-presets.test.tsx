import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ScopedSettings } from "./ScopedSettings";
import type { ProviderInfo, ProviderPreset } from "../api/types";
import { defaultApiClient } from "./client";
import { useStore } from "../store";
import { renderWithStore } from "../test-utils/render";
import { mockApi } from "../test-utils/mockApi";

const providersFixture: ProviderInfo[] = [
  { id: "openrouter", name: "openrouter", dialect: "openai_chat", keyless: false, configured: true, key_source: "env", current: true, enabled: true },
  { id: "deepseek", name: "deepseek", dialect: "openai_chat", keyless: false, configured: false, current: false, enabled: false },
];

const presetsFixture: ProviderPreset[] = [
  { id: "openrouter", display_name: "OpenRouter", dialect: "openai_chat", keyless: false, added: true },
  { id: "openai", display_name: "OpenAI", dialect: "openai_chat", keyless: false, added: false },
  { id: "anthropic", display_name: "Anthropic", dialect: "messages_api", keyless: false, added: false },
  { id: "ollama", display_name: "Ollama", dialect: "openai_chat", keyless: true, added: false },
];

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    providers: [],
    toasts: [],
    settingsOpen: true,
    settingsScope: "global",
    settingsTab: "providers",
    resolvedLocale: "en",
    localeSetting: "en",
  });
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe("AI Providers: presets and toggle", () => {
  it("Add provider lists presets not yet added and saves with the entered key", async () => {
    mockApi({ listProviders: providersFixture, listProviderPresets: presetsFixture });
    const addSpy = vi.spyOn(defaultApiClient, "addProviderFromPreset").mockResolvedValue();
    useStore.setState({ providers: providersFixture });

    renderWithStore(<ScopedSettings />);
    fireEvent.click(await screen.findByRole("button", { name: "Add provider" }));

    const list = await screen.findByTestId("provider-presets");
    expect(within(list).queryByTestId("preset-row-openrouter")).not.toBeInTheDocument();
    const row = within(list).getByTestId("preset-row-openai");
    expect(row).toHaveTextContent("OpenAI");
    expect(within(list).getByTestId("preset-row-anthropic")).toBeInTheDocument();

    fireEvent.change(within(row).getByLabelText(/Enter API key/i), { target: { value: "sk-test" } });
    fireEvent.click(within(row).getByRole("button", { name: "Add provider" }));
    await waitFor(() => expect(addSpy).toHaveBeenCalledWith("openai", "sk-test"));

    // Grouped as Cloud vs Local; the keyless local preset needs no key field.
    expect(within(list).getByText("Cloud")).toBeInTheDocument();
    expect(within(list).getByText("Local")).toBeInTheDocument();
    const ollama = within(list).getByTestId("preset-row-ollama");
    expect(ollama).toHaveTextContent("Ollama");
    expect(within(ollama).queryByLabelText(/Enter API key/i)).not.toBeInTheDocument();

    // Search narrows the list by name.
    fireEvent.change(screen.getByTestId("preset-search"), { target: { value: "oll" } });
    expect(screen.queryByTestId("preset-row-openai")).not.toBeInTheDocument();
    expect(screen.getByTestId("preset-row-ollama")).toBeInTheDocument();
  });

  it("custom provider form submits the slug form with default flags unchecked", async () => {
    mockApi({ listProviders: providersFixture, listProviderPresets: presetsFixture });
    const customSpy = vi.spyOn(defaultApiClient, "addProviderCustom").mockResolvedValue();
    useStore.setState({ providers: providersFixture });

    renderWithStore(<ScopedSettings />);
    fireEvent.click(await screen.findByRole("button", { name: "Add provider" }));
    fireEvent.click(await screen.findByRole("button", { name: "Custom provider" }));

    const form = await screen.findByTestId("custom-provider-form");
    fireEvent.change(within(form).getByLabelText(/Provider ID/i), { target: { value: "my-box" } });
    fireEvent.change(within(form).getByLabelText(/Base URL/i), { target: { value: "https://my.example/v1" } });
    fireEvent.click(within(form).getByRole("button", { name: "Save" }));

    await waitFor(() =>
      expect(customSpy).toHaveBeenCalledWith(
        expect.objectContaining({
          id: "my-box",
          base_url: "https://my.example/v1",
          dialect: "openai_chat",
          nested_reasoning: false,
          response_format: false,
          named_tool_choice: false,
          parallel_tool_calls: false,
        }),
      ),
    );
  });

  it("provider switch reflects enabled state and toggles it", async () => {
    mockApi({ listProviders: providersFixture });
    const toggleSpy = vi.spyOn(defaultApiClient, "setProviderEnabled")
      .mockResolvedValueOnce(true)
      .mockResolvedValue(false);
    useStore.setState({ providers: providersFixture });

    renderWithStore(<ScopedSettings />);
    const on = await screen.findByTestId("provider-toggle-openrouter");
    expect(on).toHaveAttribute("aria-checked", "true");
    const off = await screen.findByTestId("provider-toggle-deepseek");
    expect(off).toHaveAttribute("aria-checked", "false");

    fireEvent.click(off);
    await waitFor(() => expect(toggleSpy).toHaveBeenCalledWith("deepseek", true));
    await waitFor(() =>
      expect(
        useStore.getState().toasts.some((x) => x.kind === "info" && x.text.includes("no enabled provider")),
      ).toBe(true),
    );
    fireEvent.click(on);
    await waitFor(() => expect(toggleSpy).toHaveBeenCalledWith("openrouter", false));
  });

  it("expands a provider folder, lists discovered models, and toggles a model on", async () => {
    mockApi({ listProviders: providersFixture });
    const listModelsSpy = vi.spyOn(defaultApiClient, "listProviderModels").mockResolvedValue([
      {
        id: "deepseek-reasoner",
        display_name: "DeepSeek Reasoner",
        alias: null,
        enabled: false,
        efforts: ["off", "low", "high", "max"],
        supports_reasoning: true,
        default_max_output_tokens: 12000,
      },
      {
        id: "deepseek-chat",
        display_name: "DeepSeek Chat",
        alias: "deepseek.deepseek-chat",
        enabled: true,
      },
    ]);
    const setModelSpy = vi
      .spyOn(defaultApiClient, "setProviderModelEnabled")
      .mockResolvedValue({ alias: "deepseek.deepseek-reasoner", enabled: true, created: true });
    useStore.setState({ providers: providersFixture });

    renderWithStore(<ScopedSettings />);
    const folderBtn = await screen.findByTestId("provider-folder-deepseek");
    expect(folderBtn).toHaveAttribute("aria-expanded", "false");

    fireEvent.click(folderBtn);
    await waitFor(() => expect(folderBtn).toHaveAttribute("aria-expanded", "true"));
    await waitFor(() => expect(listModelsSpy).toHaveBeenCalledWith("deepseek"));

    const row = await screen.findByTestId("provider-model-row-deepseek-deepseek-reasoner");
    expect(row).toHaveTextContent("DeepSeek Reasoner");
    expect(row).toHaveTextContent("off · low · high · max");
    expect(row).toHaveTextContent("12,000");

    const toggle = screen.getByTestId("provider-model-toggle-deepseek-deepseek-reasoner");
    expect(toggle).toHaveAttribute("aria-checked", "false");
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(setModelSpy).toHaveBeenCalledWith("deepseek", "deepseek-reasoner", true),
    );
  });
});
