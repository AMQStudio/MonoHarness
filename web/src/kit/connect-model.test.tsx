import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { ApiRequestError, api } from "../api/client";
import type { ConnectModelRequest, DetectedAccess } from "../api/types";
import { DICTS } from "../i18n";
import { useStore } from "../store";
import { AuthGate } from "./AuthGate";
import { ConnectModel, connectFailureText } from "./ConnectModel";
import { MonoClientProvider } from "./MonoClientProvider";

const PRESETS = [
  { id: "openai", display_name: "OpenAI", keyless: false, added: false, key_url: "https://platform.openai.com/api-keys" },
  { id: "ollama", display_name: "Ollama", keyless: true, added: false },
];

function setup(detected: DetectedAccess[], connect: (body: ConnectModelRequest) => Promise<void>) {
  const connectModel = vi.fn(connect);
  const client = { ...api, detectAccess: async () => detected, listProviderPresets: async () => PRESETS, connectModel };
  const onConnected = vi.fn();
  const onSkip = vi.fn();
  render(
    <MonoClientProvider client={client}>
      <ConnectModel onConnected={onConnected} onSkip={onSkip} />
    </MonoClientProvider>,
  );
  return { connectModel, onConnected, onSkip };
}

const refused = (code: string, data: Record<string, unknown> = {}) => async () => {
  throw new ApiRequestError("raw provider text", 422, code, { code, ...data });
};

beforeEach(() => {
  localStorage.clear();
  useStore.setState({ resolvedLocale: "en", auth: { registered: true, authenticated: true } });
});

describe("connect a model", () => {
  it("connects access found on this computer with one click and no key", async () => {
    const { connectModel, onConnected } = setup([{ id: "ollama", display_name: "Ollama", source: "local" }], async () => undefined);
    expect(await screen.findByRole("heading", { name: "You’re almost ready" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: /Ollama Running on this computer/ }));
    await waitFor(() => expect(onConnected).toHaveBeenCalled());
    expect(connectModel).toHaveBeenCalledWith({ provider_id: "ollama" });
  });

  it("says what is wrong with a broken model file", async () => {
    const client = { ...api, detectAccess: async () => [], listProviderPresets: async () => PRESETS,
      getSetupStatus: async () => ({ needs_setup: true, registry_error: "/home/me/models.toml: missing field `dialect`" }) };
    render(<MonoClientProvider client={client}><ConnectModel onConnected={() => undefined} /></MonoClientProvider>);
    expect(await screen.findByRole("alert")).toHaveTextContent(/has a mistake.*models\.toml: missing field `dialect`/);
  });

  it("explains a rejected key next to the focused field and stays on the screen", async () => {
    const { onConnected } = setup([], refused("key_rejected"));
    fireEvent.click(await screen.findByRole("button", { name: "OpenAI" }));
    const field = screen.getByLabelText("OpenAI key");
    expect(field).toHaveAttribute("type", "password");
    expect(screen.getByRole("link", { name: "Get a key from OpenAI" })).toHaveAttribute("href", PRESETS[0].key_url);
    fireEvent.change(field, { target: { value: "sk-wrong" } });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("OpenAI didn’t accept this key.");
    expect(field).toHaveAttribute("aria-invalid", "true");
    await waitFor(() => expect(field).toHaveFocus());
    expect(field).toHaveValue("sk-wrong");
    expect(onConnected).not.toHaveBeenCalled();
  });

  it("offers the listed models when none of the tried ones answered", async () => {
    let calls = 0;
    const { connectModel, onConnected } = setup([], async () => {
      calls += 1;
      if (calls === 1) await refused("no_models", { models: ["alpha", "beta"] })();
    });
    fireEvent.click(await screen.findByRole("button", { name: "OpenAI" }));
    fireEvent.change(screen.getByLabelText("OpenAI key"), { target: { value: "sk-1" } });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    fireEvent.change(await screen.findByLabelText("Model"), { target: { value: "beta" } });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(onConnected).toHaveBeenCalled());
    expect(connectModel).toHaveBeenLastCalledWith({ provider_id: "openai", api_key: "sk-1", model_id: "beta" });
  });

  it("connects another server by its address and can be skipped", async () => {
    const { connectModel, onSkip } = setup([], async () => undefined);
    fireEvent.click(await screen.findByRole("button", { name: "More…" }));
    fireEvent.click(screen.getByRole("button", { name: "Other server" }));
    expect(screen.getByRole("button", { name: "Connect" })).toBeDisabled();
    fireEvent.change(screen.getByLabelText(/Server address/), { target: { value: "http://127.0.0.1:9000/v1" } });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    await waitFor(() => expect(connectModel).toHaveBeenCalledWith({ base_url: "http://127.0.0.1:9000/v1", api_key: undefined, model_id: undefined }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Skip for now" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Skip for now" }));
    expect(onSkip).toHaveBeenCalled();
  });

  it("offers a found provider again only for another key", async () => {
    setup([{ id: "openai", display_name: "OpenAI", source: "env" }, { id: "ollama", display_name: "Ollama", source: "local" }], async () => undefined);
    await screen.findByRole("button", { name: /OpenAI Your key/ });
    expect(screen.queryByRole("button", { name: "OpenAI" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "More…" }));
    expect(screen.queryByRole("button", { name: "Ollama" })).not.toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Another OpenAI key" }));
    expect(screen.getByLabelText("Another OpenAI key", { selector: "input" })).toBeInTheDocument();
  });

  it("names another server in the current language, also after a language change", async () => {
    setup([], refused("key_rejected"));
    fireEvent.click(await screen.findByRole("button", { name: "More…" }));
    fireEvent.click(screen.getByRole("button", { name: "Other server" }));
    fireEvent.change(screen.getByLabelText(/Server address/), { target: { value: "http://127.0.0.1:9000/v1" } });
    fireEvent.click(screen.getByRole("button", { name: "Connect" }));
    expect(await screen.findByRole("alert")).toHaveTextContent(/^This server didn’t accept/);
    act(() => useStore.setState({ resolvedLocale: "id" }));
    expect(screen.getByRole("alert")).toHaveTextContent(/^Server ini tidak menerima/);
  });

  it("has a different message for every reason in both languages", () => {
    const codes = ["key_missing", "key_rejected", "no_credit", "rate_limited", "unreachable", "timeout", "no_models", "other"];
    for (const t of Object.values(DICTS)) {
      const texts = codes.map((c) => connectFailureText(c, "Acme", t));
      expect(new Set(texts).size).toBe(codes.length);
      const all = [...texts, ...codes.map((c) => connectFailureText(c, null, t))].join(" ");
      expect(all).not.toContain("{name}");
      expect(all).not.toMatch(/this this|your this|server ini ini/i);
    }
  });
});

describe("account screen", () => {
  it("tells a browser without the terminal link to open it instead of showing a form", () => {
    useStore.setState({ auth: { registered: false, authenticated: false, can_register: false } });
    render(<AuthGate />);
    expect(screen.getByRole("heading", { name: "Open MonoHarness from your terminal" })).toBeInTheDocument();
    expect(screen.queryByTestId("auth-password")).not.toBeInTheDocument();
  });

  it("asks for the password once and can show it", () => {
    useStore.setState({ auth: { registered: false, authenticated: false, can_register: true } });
    render(<AuthGate />);
    const field = screen.getByLabelText("Password");
    expect(field).toHaveAttribute("type", "password");
    fireEvent.click(screen.getByRole("button", { name: "Show password" }));
    expect(field).toHaveAttribute("type", "text");
    expect(screen.queryByLabelText(/Confirm/)).not.toBeInTheDocument();
  });
});
