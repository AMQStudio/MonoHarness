import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { flattenContributions } from "../../api/types";
import { FILES_TAB, useStore } from "../../store";
import { mockApi } from "../../test-utils/mockApi";
import { chat, chatStoreState, renderWithStore } from "../../test-utils/render";
import { SidePanel } from "../SidePanel";
import { Files } from "./Files";
import { Profile } from "./Profile";
import { Tasks } from "./Tasks";

const SOULS = [{ id: "soul", name: "Mono", instructions: "Be brief.", is_default: true }, { id: "sushi", name: "Sushi", instructions: "", is_default: false }, { id: "study", name: "Study", instructions: "", is_default: false }];
const MODELS = [
  { alias: "plain", display_name: "Plain", provider: "ollama", floating: false, retired: false, current: true },
  { alias: "deep", display_name: "Deep", provider: "deepseek", efforts: ["low", "high"], floating: false, retired: false, current: false },
  { alias: "old", display_name: "Old", provider: "ollama", floating: false, retired: true, current: false },
];
const channel = chat({ place: "web:ch-1", kind: "channel", title: "Dinner", members: ["soul", "sushi"] });
const base = { ...chatStoreState([]), souls: SOULS, models: MODELS, conversations: [chat(), chat({ main: "sushi" }), channel], approvals: [], schedules: [], processingPlaces: {} };
const open = (testId: string) => { fireEvent.click(within(screen.getByTestId(testId)).getByRole("button")); return within(screen.getByTestId(testId)); };

afterEach(() => vi.restoreAllMocks());

describe("the profile of an assistant", () => {
  it("offers the models in use with their account, never a retired one, and only levels the model declares", async () => {
    const api = mockApi({ getConfig: {}, listPlugins: [], updateSoul: { ...SOULS[0], model: "deep", effort: "high" } });
    renderWithStore(<Profile chat={chat()} />, base);
    const model = open("profile-model");
    expect(model.getAllByRole("radio").map((r) => r.textContent)).toEqual([expect.stringMatching(/Plain.*Ollama$/), expect.stringMatching(/Deep.*DeepSeek$/), expect.stringMatching(/^More models/)]);
    expect(screen.queryByTestId("profile-effort")).toBeNull();
    fireEvent.click(model.getByRole("radio", { name: /Deep/ }));
    expect(api.updateSoul).toHaveBeenCalledWith("soul", { model: "deep" });
    await waitFor(() => expect(screen.getByTestId("profile-effort")).toHaveTextContent("High"));
    expect(open("profile-effort").getAllByRole("radio")).toHaveLength(2);
  });

  it("says what each way of asking does and saves the choice for this assistant only", async () => {
    const api = mockApi({ getConfig: {}, listPlugins: [], patchConfig: undefined });
    renderWithStore(<Profile chat={chat({ main: "sushi" })} />, base);
    const options = open("profile-approval").getAllByRole("radio");
    expect(options.map((o) => o.textContent)).toEqual([expect.stringContaining("Strict"), expect.stringMatching(/Approve for me.*blocked/), expect.stringContaining("Always approve")]);
    fireEvent.click(options[2]);
    await waitFor(() => expect(api.patchConfig).toHaveBeenCalledWith({ valve: { mode: "off", pending_approval: false } }, "sushi"));
  });
});

describe("the profile of a channel", () => {
  it("adds, removes and promotes members, and sets when they speak and who finds out who is meant", async () => {
    const save = vi.fn(async () => true);
    renderWithStore(<Profile chat={channel} />, { ...base, saveChannel: save });
    fireEvent.click(screen.getByRole("button", { name: "Add an assistant" }));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Study" }));
    expect(save).toHaveBeenLastCalledWith("web:ch-1", { members: ["soul", "sushi", "study"] });
    fireEvent.click(screen.getByRole("button", { name: "Make main: Sushi" }));
    expect(save).toHaveBeenLastCalledWith("web:ch-1", { main: "sushi" });
    // Without its main one, the next member answers.
    fireEvent.click(screen.getByRole("button", { name: "Remove Mono" }));
    expect(save).toHaveBeenLastCalledWith("web:ch-1", { members: ["sushi"], main: "sushi" });
    fireEvent.click(screen.getByRole("button", { name: /They speak/ }));
    fireEvent.click(screen.getByRole("radio", { name: /As host/ }));
    expect(save).toHaveBeenLastCalledWith("web:ch-1", { level: "host" });
    fireEvent.click(screen.getByRole("button", { name: /Message director/ }));
    expect(screen.getByRole("radio", { name: /Follow Settings/ })).toBeChecked();
    fireEvent.click(screen.getByRole("radio", { name: /No model/ }));
    expect(save).toHaveBeenLastCalledWith("web:ch-1", { director: "off" });
  });
});

describe("tasks", () => {
  const work = [
    { id: "1", title: "Compare offers", state: "running" as const, soul_id: "soul", place: "web:ch-1", step: "Second one" },
    { id: "2", title: "Shopping list", state: "done" as const, soul_id: "sushi", place: "web:ch-1" },
    { id: "3", title: "Ask on Friday", state: "later" as const, soul_id: "soul", place: "web:soul" },
  ];

  it("an assistant shows its work everywhere and says where; a channel shows what belongs to it and whose it is", async () => {
    mockApi({ listJobs: work });
    const contact = renderWithStore(<Tasks chat={chat()} />, base);
    expect(await screen.findByText("Compare offers")).toBeInTheDocument();
    expect(screen.getByText("Second one · Dinner")).toBeInTheDocument();
    expect(screen.getByText("Ask on Friday")).toBeInTheDocument();
    expect(screen.queryByText("Shopping list")).toBeNull();
    contact.unmount();
    renderWithStore(<Tasks chat={channel} />, base);
    expect(await screen.findByText("Shopping list")).toBeInTheDocument();
    expect(screen.getByText("Second one · Mono")).toBeInTheDocument();
    expect(screen.queryByText("Ask on Friday")).toBeNull();
  });

  it("a job that waits for messages names the chat, for it has no time", async () => {
    mockApi({ listJobs: [] });
    const waits = { id: "s", soul_id: chat().main, place: chat().place, prompt: "Answer", watch: "wa:group:1", timezone: "UTC", status: "active" as const, next_due_ms: 2 ** 62 };
    renderWithStore(<Tasks chat={chat()} />, { ...base, schedules: [waits], conversations: [...base.conversations, { ...channel, place: "wa:group:1", title: "Family" }] });
    expect(await screen.findByText("Answer")).toBeInTheDocument();
    expect(screen.getByText(/Family/)).toBeInTheDocument();
  });

  it("says what will be here while there is nothing", async () => {
    mockApi({ listJobs: [] });
    renderWithStore(<Tasks chat={chat()} />, base);
    expect(await screen.findByText(/What Mono works on appears here/)).toBeInTheDocument();
  });
});

it("files: the newest version once, made here and sent apart; a press opens it", () => {
  const media = (id: string) => ({ id, kind: "document", filename: "plan.pdf", handle: id, mime_type: "application/pdf" });
  renderWithStore(<Files />, { ...base, messages: [
    { id: "u", role: "user", text: "", attachments: [{ handle: "att:in", filename: "brief.txt", mime_type: "text/plain", size_bytes: 1, kind: "file" }] },
    { id: "a", role: "assistant", text: "", media: [media("att:one")] },
    { id: "b", role: "assistant", text: "", media: [media("att:two")] },
  ] });
  expect(screen.getAllByRole("button").map((x) => x.textContent)).toEqual(["plan.pdf", "brief.txt"]);
  fireEvent.click(screen.getByRole("button", { name: "plan.pdf" }));
  expect(useStore.getState().pluginPreview).toMatchObject({ name: "plan.pdf", streamUrl: expect.stringContaining(encodeURIComponent("att:two")) });
});

it("a plugin's list of files is part of Files, also when it is opened by its own name", () => {
  const none = { sidebar_views: [], message_parts: [], composer_actions: [], status_bar: [], settings_sections: [], commands: [] };
  const raw = { contributions: [{ plugin_id: "work", chat_panels: [{ id: "made", title: "Artifacts", entry: "made.html", under: "files" }, { id: "folder", title: "Workspace", entry: "folder.html" }] }] };
  const contributions = { ...none, ...flattenContributions(raw) };
  renderWithStore(<SidePanel />, { ...base, activePlace: "web:soul", panel: "work:made", pluginPreview: null, messages: [], contributions });
  const tabs = () => screen.getAllByRole("tab").map((x) => [x.textContent, x.getAttribute("aria-selected")]);
  expect(tabs()).toEqual([["Tasks", "false"], ["Board", "false"], ["Files", "true"], ["Workspace", "false"], ["Profile", "false"]]);
  expect(screen.getByRole("heading", { name: "Artifacts" })).toBeInTheDocument();
  expect(screen.queryByText(/No files yet/)).toBeNull();
  fireEvent.click(screen.getByRole("tab", { name: "Workspace" }));
  expect(useStore.getState().panel).toBe("work:folder");
});

it("an opened file has a cross; the panel goes back to what it showed", () => {
  renderWithStore(<SidePanel />, { ...base, activePlace: "web:soul", panel: FILES_TAB, pluginPreview: null, messages: [] });
  const open = () => act(() => useStore.getState().setPluginPreview({ name: "notes.txt", text: "rice" }));
  open();
  expect(screen.getByRole("tab", { name: "notes.txt" })).toHaveAttribute("aria-selected", "true");
  fireEvent.click(screen.getByTitle("Close"));
  expect(useStore.getState()).toMatchObject({ panel: FILES_TAB, pluginPreview: null });
  open();
  fireEvent.keyDown(screen.getByRole("tab", { name: "notes.txt" }), { key: "Delete" });
  expect(screen.queryByRole("tab", { name: "notes.txt" })).toBeNull();
});

it("what a file was opened from stays behind it, so closing the file leads back to the same folder", async () => {
  const none = { sidebar_views: [], message_parts: [], composer_actions: [], status_bar: [], settings_sections: [], commands: [] };
  const contributions = { ...none, ...flattenContributions({ contributions: [{ plugin_id: "work", chat_panels: [{ id: "folder", title: "Workspace", entry: "folder.html" }] }] }) };
  const { container } = renderWithStore(<SidePanel />, { ...base, activePlace: "web:soul", panel: "work:folder", pluginPreview: null, messages: [], contributions });
  await waitFor(() => expect(container.querySelector("iframe")).not.toBeNull());
  const folder = container.querySelector("iframe");
  act(() => useStore.getState().setPluginPreview({ name: "a.txt", text: "rice" }));
  expect(container.querySelector("iframe")).toBe(folder);
  expect(folder).not.toBeVisible();
  fireEvent.click(screen.getByTitle("Close"));
  expect(container.querySelector("iframe")).toBe(folder);
  expect(folder).toBeVisible();
});
