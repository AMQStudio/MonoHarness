import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "../../api/client";
import { ApiRequestError } from "../../api/http";
import type { PersonAbilities, PluginInfo, ProviderInfo } from "../../api/types";
import { DICTS } from "../../i18n";
import { SETTINGS_SECTIONS, useStore } from "../../store";
import { mockConfigSchema } from "../../api/mock";
import { mockApi } from "../../test-utils/mockApi";
import { chatStoreState, renderWithStore } from "../../test-utils/render";
import { isOneField, matchScore, schemaRows } from "./SchemaForm";
import { Settings } from "./Settings";

const openai: ProviderInfo = { id: "openai", name: "OpenAI", keyless: false, configured: true, current: true, enabled: true, last_call: { ok: true } };
const local: ProviderInfo = { id: "127-0-0-1-11434", name: "127.0.0.1:11434", keyless: true, configured: true, current: false, enabled: true, address: "http://127.0.0.1:11434/v1" };
const shared: PluginInfo = {
  id: "notes", name: "notes", display_name: "Notes", status: "stopped", enabled: false, assistant_scope: "all_assistants", assistants: [], needs: ["secret:NOTES_KEY"],
  config_schema: [{ key: "NOTES_KEY", type: "secret", label: { en: "Notes key", id: "Kunci Notes" } }, { key: "limit", type: "number", label: { en: "Limit" } }],
};
const own: PluginInfo = { id: "phone", name: "phone", display_name: "Phone", status: "stopped", enabled: false, assistant_scope: "per_assistant", assistants: ["work"], needs_pairing: true };

it("pages of the host stand below the sections", () => {
  const onOpen = vi.fn();
  renderWithStore(<Settings links={[{ label: "Usage", icon: null, onOpen }]} />, chatStoreState([]));
  act(() => useStore.getState().setSettings(true, "general"));
  fireEvent.click(within(screen.getByTestId("settings-links")).getByRole("button", { name: "Usage" }));
  expect(onOpen).toHaveBeenCalledOnce();
});

function open(section: (typeof SETTINGS_SECTIONS)[number], item?: string, managed = false) {
  const base = chatStoreState([]);
  const view = renderWithStore(<Settings />, {
    ...base,
    souls: [...(base.souls ?? []), { id: "work", name: "Work", instructions: "", is_default: false }],
    providers: [openai, local], deploymentMode: managed ? "managed" : "local",
    loadProviders: async () => undefined, loadModels: async () => undefined, loadContributions: async () => undefined,
  });
  act(() => useStore.getState().setSettings(true, section, item));
  return view;
}

beforeEach(() => { mockApi({ getConfig: { valve: { mode: "partial", pending_approval: false, chain_brake: false, quiet_hours: false }, model: { reasoning_effort: "medium" } } }); });
afterEach(() => { vi.restoreAllMocks(); useStore.setState({ settingsOpen: false, deploymentMode: "local" }); });

describe("sections", () => {
  it("opens each section, and none of the first five shows an exact key or id", async () => {
    mockApi({ listPlugins: [shared, own], listMarketplace: [], getPeople: [{ id: "per_x", name: "Sari", places: [] }], listProviderModels: [] });
    open("general");
    for (const id of SETTINGS_SECTIONS) {
      fireEvent.click(screen.getByTestId(`settings-${id}`));
      expect(await screen.findByRole("heading", { level: 1 })).toBeInTheDocument();
      if (id === "advanced") continue;
      await waitFor(() => expect(screen.queryByText(DICTS.en.loading)).not.toBeInTheDocument());
      expect(screen.getByRole("main")).not.toHaveTextContent(/[a-z]+_[a-z]+|\b(model|valve|agent|secret)[.:][a-z]|\.toml|JSON/);
    }
  });

  it("a hosted workspace has no accounts, permission mode, Git install or Advanced", async () => {
    mockApi({ listPlugins: [{ ...shared, needs: [] }], listMarketplace: [], getPeople: [] });
    open("advanced", undefined, true);
    expect(screen.queryByTestId("settings-advanced")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("settings-models"));
    expect(await screen.findByTestId("default-model")).toBeInTheDocument();
    expect(screen.queryByTestId("accounts")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("settings-permissions"));
    expect(await screen.findByTestId("quiet-hours")).toBeInTheDocument();
    expect(screen.queryByRole("radiogroup")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("settings-plugins"));
    fireEvent.click(await screen.findByRole("button", { name: "Manage Notes" }));
    expect(await screen.findByTestId("plugin-enabled")).toBeInTheDocument();
    for (const name of ["Start", "Restart", "Remove", "Install"]) expect(screen.queryByRole("button", { name })).not.toBeInTheDocument();
  });

  it("Escape leaves settings", () => {
    open("general");
    fireEvent.keyDown(window, { key: "Escape" });
    expect(useStore.getState().settingsOpen).toBe(false);
  });

  it("renders a floating dialog on desktop with backdrop dismissal, X button, and bilingual search", async () => {
    open("general");
    const dialog = screen.getByRole("dialog");
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toHaveAttribute("data-testid", "settings-page");

    const search = screen.getByTestId("settings-search");
    fireEvent.change(search, { target: { value: "bahasa" } });
    expect(screen.getByTestId("settings-general")).toBeInTheDocument();
    expect(screen.queryByTestId("settings-advanced")).not.toBeInTheDocument();

    // First Escape clears a non-empty search without dismissing the dialog.
    fireEvent.keyDown(search, { key: "Escape" });
    expect(search).toHaveValue("");
    expect(useStore.getState().settingsOpen).toBe(true);

    // Search matches installed plugin metadata and generic keywords, jumping to the matching section.
    fireEvent.change(search, { target: { value: "aplikasi" } });
    expect(screen.getByTestId("settings-plugins")).toBeInTheDocument();
    expect(screen.queryByTestId("settings-general")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("settings-plugins"));
    expect(useStore.getState().settingsSection).toBe("plugins");

    // Non-matching query shows empty hint.
    fireEvent.change(search, { target: { value: "zzzz-no-match" } });
    expect(screen.getByTestId("settings-search-empty")).toBeInTheDocument();

    // Clicking inside the dialog does not close it; clicking the dimmed backdrop does.
    fireEvent.mouseDown(dialog);
    fireEvent.click(dialog);
    expect(useStore.getState().settingsOpen).toBe(true);
    const backdrop = screen.getByTestId("settings-backdrop");
    fireEvent.mouseDown(backdrop);
    fireEvent.click(backdrop);
    expect(useStore.getState().settingsOpen).toBe(false);

    // Re-open and dismiss with top-right Close button.
    act(() => useStore.getState().setSettings(true, "general"));
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: "Close" }));
    expect(useStore.getState().settingsOpen).toBe(false);
  });

  it("matches the exact same Settings sections for every (id, en) keyword pair", async () => {
    const { SECTION_KEYWORD_PAIRS } = await import("./Settings");
    const sections = Object.keys(SECTION_KEYWORD_PAIRS) as (keyof typeof SECTION_KEYWORD_PAIRS)[];
    const matching = (word: string) => {
      const tok = word.toLowerCase();
      return sections.filter((sec) => SECTION_KEYWORD_PAIRS[sec].some(([id, en]) => id.toLowerCase().includes(tok) || en.toLowerCase().includes(tok)));
    };
    for (const sec of sections) {
      for (const [idWord, enWord] of SECTION_KEYWORD_PAIRS[sec]) {
        expect(matching(idWord), `pair [${idWord}, ${enWord}] in ${sec}`).toEqual(matching(enWord));
      }
    }
    expect(matching("token")).toEqual(expect.arrayContaining(["models", "advanced"]));
    expect(matching("backup")).toEqual(expect.arrayContaining(["models", "advanced"]));
    expect(matching("limit")).toEqual(matching("batas"));
  });

  it("shows a labelled Back pill on phone sub-pages", () => {
    const origMatchMedia = window.matchMedia;
    window.matchMedia = vi.fn((query: string) => ({
      matches: query.includes("767px"),
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }));
    try {
      open("general");
      const backBtn = screen.getByRole("button", { name: "Back to settings" });
      expect(backBtn).toHaveTextContent("Back");
      fireEvent.click(backBtn);
      expect(useStore.getState().settingsMenu).toBe(true);
    } finally {
      window.matchMedia = origMatchMedia;
    }
  });
});

it("the message director of all channels is chosen under Models", async () => {
  const api = mockApi({ getConfig: { channels: { director: "off" } }, patchConfig: undefined });
  open("models");
  const director = await screen.findByTestId("default-director");
  await waitFor(() => expect(director).toHaveValue("off"));
  fireEvent.change(director, { target: { value: "auto" } });
  expect(api.patchConfig).toHaveBeenCalledWith({ channels: { director: "auto" } }, undefined);
});

describe("a failed save", () => {
  it("puts a switch back and says why", async () => {
    mockApi({ getPeople: [] });
    vi.spyOn(api, "patchConfig").mockRejectedValue(new ApiRequestError("The disk is full", 500));
    open("permissions");
    const quiet = await screen.findByTestId("quiet-hours");
    fireEvent.click(quiet);
    expect(quiet).toHaveAttribute("aria-checked", "true");
    expect(await screen.findByRole("alert")).toHaveTextContent("Not saved: The disk is full");
    expect(quiet).toHaveAttribute("aria-checked", "false");
  });

  it("puts a choice back and says why", async () => {
    mockApi({ getPeople: [] });
    vi.spyOn(api, "patchConfig").mockRejectedValue(new Error("offline"));
    open("permissions");
    await waitFor(() => expect(screen.getByTestId("approval-mode-auto")).toHaveAttribute("aria-checked", "true"));
    fireEvent.click(screen.getByTestId("approval-mode-request"));
    expect(await screen.findByRole("alert")).toHaveTextContent("Not saved: offline");
    expect(screen.getByTestId("approval-mode-auto")).toHaveAttribute("aria-checked", "true");
  });

  it("keeps what was typed in a form and says why", async () => {
    mockApi({ getConfigSchema: mockConfigSchema });
    vi.spyOn(api, "patchConfig").mockRejectedValue(new Error("out of range"));
    open("advanced", "model.max_output_tokens");
    const field = await screen.findByLabelText("model.max_output_tokens", { selector: "input" });
    fireEvent.change(field, { target: { value: "9000" } });
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Not saved: out of range");
    expect(field).toHaveValue(9000);
  });
});

describe("Models", () => {
  it("an account says how its last call ended and leads to a new key", async () => {
    mockApi({ listProviderModels: [] });
    open("models");
    expect(await screen.findByTestId("account-openai-row")).toHaveTextContent("Working");
    expect(screen.getByTestId("account-127-0-0-1-11434-row")).toHaveTextContent("127.0.0.1:11434");
    act(() => useStore.setState({ providers: [{ ...openai, last_call: { ok: false, reason: "key_rejected" } }] }));
    const row = screen.getByTestId("account-openai-row");
    expect(row).toHaveTextContent("The key is no longer accepted");
    fireEvent.click(within(row).getByRole("button", { name: "Update key" }));
    expect(useStore.getState().connectModelOpen).toBe("openai");
  });

  it("switches one model of an account", async () => {
    mockApi({ listProviderModels: [{ id: "gpt-6", alias: "gpt-6", display_name: "GPT-6", enabled: false, efforts: [] }] });
    const set = vi.spyOn(api, "setProviderModelEnabled").mockResolvedValue(undefined as never);
    open("models", "openai");
    fireEvent.click(await screen.findByTestId("model-gpt-6"));
    await waitFor(() => expect(set).toHaveBeenCalledWith("openai", "gpt-6", true));
  });
});

describe("Assistants", () => {
  it("clearing memory names what is lost and confirms it to the server", async () => {
    const reset = vi.spyOn(api, "resetSoul").mockResolvedValue();
    open("assistants");
    fireEvent.click(screen.getByRole("button", { name: "Clear…" }));
    const dialog = await screen.findByRole("dialog");
    expect(dialog).toHaveTextContent("all your assistants");
    fireEvent.click(within(dialog).getByRole("radio", { name: /Everything, from everyone/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Clear memory" }));
    await waitFor(() => expect(reset).toHaveBeenCalledWith("soul", "hard"));
  });

  it("switches a shared plugin off for one assistant only", async () => {
    mockApi({ listPlugins: [{ ...shared, needs: [], enabled: true }] });
    const action = vi.spyOn(api, "pluginAction").mockResolvedValue();
    open("assistants", "work");
    fireEvent.click(await screen.findByTestId("assistant-plugin-notes"));
    await waitFor(() => expect(action).toHaveBeenCalledWith("notes", "disable", "work"));
  });
});

describe("Plugins", () => {
  it("a plugin that cannot start yet stays off and says what it needs", async () => {
    const list = vi.spyOn(api, "listPlugins").mockResolvedValue([{ ...shared, needs: [], enabled: false }]);
    vi.spyOn(api, "listMarketplace").mockResolvedValue([]);
    vi.spyOn(api, "pluginAction").mockRejectedValue(new Error("cannot enable 'notes': needs NOTES_KEY"));
    open("plugins");
    const toggle = await screen.findByTestId("plugin-notes");
    list.mockResolvedValue([{ ...shared, needs: ["secret:NOTES_KEY"], enabled: false }]);
    fireEvent.click(toggle);
    const row = screen.getByTestId("plugin-notes-row");
    await waitFor(() => expect(row).toHaveTextContent("Needs:"));
    expect(row).not.toHaveTextContent("cannot enable");
    expect(toggle).toHaveAttribute("aria-checked", "false");
  });

  it("describes an app of the catalog in the language of the screen", async () => {
    mockApi({ listPlugins: [], listMarketplace: [{ id: "chat", name: "Chat", description: "Talk there.", summary: { en: "Talk there.", id: "Ngobrol di sana." } }] });
    open("plugins");
    expect(await screen.findByTestId("available-chat")).toHaveTextContent("Talk there.");
    act(() => useStore.setState({ resolvedLocale: "id" }));
    expect(screen.getByTestId("available-chat")).toHaveTextContent("Ngobrol di sana.");
    act(() => useStore.setState({ resolvedLocale: "en" }));
  });
});

describe("Permissions", () => {
  it("shows a person's abilities by name and changes one", async () => {
    const abilities = (allowed: boolean): PersonAbilities => ({ owner: false, groups: [{ id: "core", label: "Core", abilities: [{ id: "agent.converse", label: "Chat with the assistant", allowed, fixed: false }, { id: "x.y", label: "Send files", allowed: true, fixed: true }] }] });
    mockApi({ getPeople: [{ id: "per_sari", name: "Sari", places: ["a"] }], getPersonAbilities: abilities(true) });
    const set = vi.spyOn(api, "setPersonAbility").mockResolvedValue(abilities(false));
    open("permissions", "per_sari");
    const chat = await screen.findByRole("switch", { name: "Chat with the assistant" });
    fireEvent.click(chat);
    await waitFor(() => expect(set).toHaveBeenCalledWith("per_sari", "agent.converse", false));
    await waitFor(() => expect(chat).toHaveAttribute("aria-checked", "false"));
    expect(screen.getByRole("switch", { name: "Send files" })).toBeDisabled();
    expect(screen.getByRole("main")).not.toHaveTextContent("agent.converse");
  });
});

describe("Plugins", () => {
  it("says what is missing in the plugin's own words and opens that field", async () => {
    mockApi({ listPlugins: [shared], listMarketplace: [], getPluginConfig: { config: {}, config_schema: shared.config_schema } });
    const save = vi.spyOn(api, "savePluginConfig").mockResolvedValue();
    open("plugins");
    expect(await screen.findByTestId("plugin-notes-row")).toHaveTextContent("Needs: Notes key");
    fireEvent.click(screen.getByRole("button", { name: "Set up Notes" }));
    const field = await screen.findByLabelText("Notes key");
    fireEvent.click(screen.getByRole("button", { name: "Enter it" }));
    expect(field).toHaveFocus();
    fireEvent.change(field, { target: { value: "abc" } });
    fireEvent.change(screen.getByLabelText("Limit"), { target: { value: "5" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(save).toHaveBeenCalledWith("notes", { NOTES_KEY: "abc", limit: 5 }, undefined));
  });

  it("never sends a saved secret back", async () => {
    mockApi({ listPlugins: [{ ...shared, needs: [] }], listMarketplace: [], getPluginConfig: { config: { NOTES_KEY: "[REDACTED]", limit: 1 }, config_schema: shared.config_schema } });
    const save = vi.spyOn(api, "savePluginConfig").mockResolvedValue();
    open("plugins", "notes");
    fireEvent.change(await screen.findByLabelText("Limit"), { target: { value: "2" } });
    expect(screen.getByLabelText("Notes key")).toHaveValue("");
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(save).toHaveBeenCalledWith("notes", { limit: 2 }, undefined));
  });

  it("a plugin of single assistants is set up on the assistant", async () => {
    mockApi({ listPlugins: [own], listMarketplace: [], getPluginConfig: { config: {} } });
    open("plugins");
    expect(await screen.findByTestId("plugin-phone-row")).toHaveTextContent("For Work");
    fireEvent.click(screen.getByRole("button", { name: "Manage Phone" }));
    fireEvent.click(await screen.findByRole("button", { name: "Set up Phone: Work" }));
    expect(await screen.findByRole("heading", { level: 1 })).toHaveTextContent("Phone · Work");
    expect(await screen.findByTestId("pairing")).toBeInTheDocument();
  });

  it("a failed install stays on the row", async () => {
    mockApi({ listPlugins: [], listMarketplace: [{ id: "maps", name: "maps", display_name: "Maps" }] });
    vi.spyOn(api, "installPlugin").mockRejectedValue(new Error("no release"));
    open("plugins");
    fireEvent.click(await screen.findByRole("button", { name: "Install Maps" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("Not saved: no release");
  });

  it("the skills of a plugin are switched on the page of that plugin", async () => {
    const skill = { slug: "pdf", name: "PDF files", content: "Read it", enabled: true, plugin_id: "maps" };
    const calls = mockApi({ listPlugins: [{ id: "maps", name: "maps", enabled: true, status: "running" }], listMarketplace: [], listSkills: { custom_skills: [], plugin_skills: [skill], learned_skills: [] }, updateSkill: skill });
    open("plugins");
    fireEvent.click(await screen.findByRole("tab", { name: "Skills" }));
    expect(await screen.findByText("PDF files")).toBeInTheDocument();
    expect(screen.queryByTestId("skill-pdf")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Manage Maps" }));
    fireEvent.click(await screen.findByTestId("skill-pdf"));
    await waitFor(() => expect(calls.updateSkill).toHaveBeenCalledWith("pdf", expect.objectContaining({ enabled: false })));
  });

  it("writes, changes and deletes a skill, and keeps a learned one", async () => {
    const skill = { slug: "report", name: "Report", content: "Write it", enabled: true, scope: "soul:work" };
    mockApi({ listPlugins: [], listMarketplace: [] });
    // Each assistant has its own; what all have comes with every one of them.
    vi.spyOn(api, "listSkills").mockImplementation((id) => Promise.resolve({ custom_skills: id === "work" ? [skill] : [], plugin_skills: [], learned_skills: id === "work" ? [{ id: "l1", title: "Sort mail", source: "learned", lifecycle: "Active" }] : [] }));
    const calls = mockApi({ createSkill: skill, updateSkill: skill, deleteSkill: undefined, promoteLearnedSkill: skill });
    open("plugins");
    fireEvent.click(await screen.findByRole("tab", { name: "Skills" }));
    fireEvent.click(await screen.findByTestId("skill-report"));
    await waitFor(() => expect(calls.updateSkill).toHaveBeenCalledWith("report", { scope: "soul:work", enabled: false }));
    fireEvent.click(screen.getByRole("button", { name: "Keep Sort mail" }));
    await waitFor(() => expect(calls.promoteLearnedSkill).toHaveBeenCalledWith("l1", "work"));
    fireEvent.click(screen.getByTestId("new-skill"));
    fireEvent.change(await screen.findByLabelText("Skill name"), { target: { value: "Plan" } });
    fireEvent.change(screen.getByLabelText(/^Instructions/), { target: { value: "Make a plan" } });
    fireEvent.change(screen.getByLabelText("Who uses it"), { target: { value: "soul:work" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(calls.createSkill).toHaveBeenCalledWith(expect.objectContaining({ name: "Plan", content: "Make a plan", scope: "soul:work" })));
    fireEvent.click(await screen.findByRole("button", { name: "Edit Report" }));
    fireEvent.click(await screen.findByRole("button", { name: "Delete" }));
    await waitFor(() => expect(calls.deleteSkill).toHaveBeenCalledWith("report", "soul:work"));
  });
});

describe("Plugins of another version, and settings as text", () => {
  it("offers an update only for a newer version", async () => {
    const api = mockApi({ listPlugins: [{ ...shared, needs: [], version: "0.9.0" }, { ...own, version: "1.2.0" }], listMarketplace: [{ id: "notes", name: "notes", version: "0.10.0", installed: true }, { id: "phone", name: "phone", version: "1.2.0", installed: true }], installPlugin: undefined });
    open("plugins");
    fireEvent.click(await screen.findByRole("button", { name: "Update Notes" }));
    await waitFor(() => expect(api.installPlugin).toHaveBeenCalledWith({ id: "notes" }));
    expect(screen.queryByRole("button", { name: "Update Phone" })).toBeNull();
  });

  it("text that is no JSON object is refused, a good one is saved", async () => {
    const api = mockApi({ listPlugins: [{ ...shared, needs: [] }], listMarketplace: [], getPluginConfig: { config: { limit: 3 }, config_schema: shared.config_schema }, savePluginConfig: undefined });
    open("plugins", "notes");
    fireEvent.click(await screen.findByRole("button", { name: "Edit as text" }));
    const box = screen.getByRole("textbox", { name: "Edit as text" });
    expect(JSON.parse((box as HTMLTextAreaElement).value)).toEqual({ limit: 3 });
    fireEvent.change(box, { target: { value: "[1]" } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("This is not a valid JSON object.");
    expect(api.savePluginConfig).not.toHaveBeenCalled();
    fireEvent.change(box, { target: { value: '{"limit": 5}' } });
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(api.savePluginConfig).toHaveBeenCalledWith("notes", { limit: 5 }, undefined));
  });
});

describe("one ability for some assistants", () => {
  const notes = { ...shared, needs: [], enabled: true, assistants: ["soul"] };
  it("is switched for each of them and leads to its own settings", async () => {
    const api = mockApi({ listPlugins: [notes], listMarketplace: [], getPluginConfig: { config: {}, config_schema: shared.config_schema }, pluginAction: undefined });
    open("plugins", "notes");
    const users = within(await screen.findByTestId("plugin-users"));
    expect(users.getAllByRole("switch").map((x) => x.getAttribute("aria-checked"))).toEqual(["true", "false"]);
    fireEvent.click(users.getByRole("switch", { name: "Work" }));
    await waitFor(() => expect(api.pluginAction).toHaveBeenCalledWith("notes", "enable", "work"));
    fireEvent.click(users.getByRole("button", { name: "Own settings: Work" }));
    expect(useStore.getState().settingsItem).toBe("notes@work");
  });

  it("says which value is its own and gives it back to the common one", async () => {
    const api = mockApi({ listPlugins: [notes], listMarketplace: [], getPluginConfig: { config: { limit: 3 }, config_schema: shared.config_schema, inherited: ["NOTES_KEY"] }, savePluginConfig: undefined });
    open("plugins", "notes@work");
    expect(await screen.findByText("Same as for everybody")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Use the common one" }));
    await waitFor(() => expect(api.savePluginConfig).toHaveBeenCalledWith("notes", { limit: null }, "work"));
  });
});

describe("Advanced", () => {
  it("changes what a role may do and sends the whole rule, as the server replaces it", async () => {
    const api = mockApi({ getPolicy: {}, getRoles: { guest: { base: "guest", allow: ["chat.*"], deny: [], label: "Visitors" } }, saveRole: undefined });
    open("advanced", "rules");
    const role = within(await screen.findByTestId("role-guest"));
    expect(role.getByRole("heading")).toHaveTextContent("Role: Visitors");
    const deny = role.getByRole("textbox", { name: "May not" });
    fireEvent.change(deny, { target: { value: "files.*  memory.write," } });
    fireEvent.blur(deny);
    await waitFor(() => expect(api.saveRole).toHaveBeenCalledWith("guest", { base: "guest", allow: ["chat.*"], deny: ["files.*", "memory.write"], label: "Visitors" }));
  });

  it("finds every key the server describes, also one this page has never seen", async () => {
    const extra = { key: "future.brand_new", label: "Brand new", description: "", section: "future", subsection: "Future", kind: { type: "text" as const }, tier: "advanced", apply_mode: "live" };
    const settings = [...mockConfigSchema.settings, extra];
    mockApi({ getConfigSchema: { ...mockConfigSchema, settings } });
    open("advanced");
    const search = await screen.findByLabelText("Search all settings");
    for (const s of settings) {
      fireEvent.change(search, { target: { value: s.key } });
      if (!isOneField(s)) expect(screen.queryByText(s.key)).toBeNull();
      else expect((await screen.findAllByTestId("schema-row"))[0]).toHaveTextContent(s.key);
    }
  });

  it("shows the value in force and saves only what changed", async () => {
    mockApi({ getConfigSchema: mockConfigSchema });
    const patch = vi.spyOn(api, "patchConfig").mockResolvedValue();
    open("advanced", "model.reasoning_effort");
    const field = await screen.findByLabelText("model.reasoning_effort", { selector: "select" });
    expect(field).toHaveValue("medium");
    fireEvent.change(field, { target: { value: "high" } });
    fireEvent.click(screen.getByRole("button", { name: "Save changes" }));
    await waitFor(() => expect(patch).toHaveBeenCalledWith({ model: { reasoning_effort: "high" } }, undefined));
  });

  it("a key of entries becomes one row per entry", () => {
    const d = { key: "places.<place>.allow", label: "Allow", description: "", section: "rbac", subsection: "Places", kind: { type: "list" as const }, tier: "advanced", apply_mode: "live" };
    expect(schemaRows([d], { places: { "web:home.x": { allow: ["a"] } } })).toEqual([{ d, path: ["places", "web:home.x", "allow"], editable: true }]);
    expect(schemaRows([d], {})[0].editable).toBe(false);
  });
});

describe("the search", () => {
  it("needs every word, and puts a match at the start of a word first", () => {
    expect(matchScore("riset kamera", "Riset: harga kamera")).not.toBeNull();
    expect(matchScore("riset kamera", "Riset: harga lensa")).toBeNull();
    expect(matchScore("mono", "Komunikasi monoton")!).toBeGreaterThan(matchScore("mono", "Kimono")!);
    expect(matchScore("", "anything")).toBe(0);
  });
});

describe("usage breakdown", () => {
  it("tells rows with the same model and provider apart by purpose in EN and ID", async () => {
    mockApi({
      getUsage: {
        total_tokens: 11220,
        purposes: [
          { purpose: "classify", provider: "qa", model: "qa-default", input_tokens: 400, output_tokens: 20 },
          { purpose: "reason", provider: "qa", model: "qa-default", input_tokens: 10000, output_tokens: 800 },
        ],
      },
    });
    open("advanced");
    fireEvent.click(await screen.findByRole("tab", { name: DICTS.en.usage }));
    const usage = await screen.findByTestId("usage");
    expect(usage).toHaveTextContent("Routing & checks · qa");
    expect(usage).toHaveTextContent("Answers · qa");
    expect(usage).toHaveTextContent("420");
    expect(usage).toHaveTextContent("10,800");
  });
});
