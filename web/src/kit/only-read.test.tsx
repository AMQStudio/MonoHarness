import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "../api/client";
import { useStore } from "../store";
import { chat, chatStoreState, renderWithStore } from "../test-utils/render";
import { AppMessage } from "./AppMessage";
import { Chat } from "./ChatCanvas";

const HOME = chat({ kind: "contact", place: "web:soul", title: "Mono" });
const APP = chat({ kind: "app", place: "wa:dm:1", title: "Bu Ratna" });
const PAIR = chat({ kind: "pair", place: "web:pair-soul+work", title: "Mono & Work" });

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({ ...chatStoreState([]), activePlace: APP.place, conversations: [HOME, APP, PAIR], drafts: {}, messagesByPlace: {}, settingsOpen: false, pluginPreview: null, approvals: [] });
});
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

describe("a chat that can only be read", () => {
  it.each([["stopped", { status: "interrupted" as const }], ["failed", { status: "failed" as const, error: "x", error_code: "empty_reply" }]])("offers nothing that writes after a %s answer", async (_, how) => {
    const messages = [
      { id: "u", role: "user" as const, text: "ada stok?", sender: "Bu Ratna", app: { type: "text" as const } },
      { id: "a", role: "assistant" as const, text: "Ada, Bu.", soul_id: "soul", ...how },
    ];
    useStore.setState({ messages, messagesByPlace: { [APP.place]: messages } } as never);
    renderWithStore(<Chat />);
    expect(await screen.findByText("Ada, Bu.")).toBeInTheDocument();
    for (const name of [/regenerate/i, /try again/i, /^continue$/i, /^reply$/i, /branch|fork/i]) expect(screen.queryByRole("button", { name })).toBeNull();
  });

  it("still takes the answer to a request, which waits nowhere else", async () => {
    useStore.setState({ activePlace: PAIR.place, approvals: [{ id: "r1", soul_id: "work", chat: PAIR.place, summary: "Delete the file", status: "pending" }] });
    renderWithStore(<Chat />);
    expect(await screen.findByTestId("pair-foot")).toBeInTheDocument();
    expect(screen.getByTestId("composer").querySelectorAll("button").length).toBeGreaterThan(1);
  });
});

describe("a file from a connected app", () => {
  const page = "<script>parent.document.title = 'pwned'</script>";
  const file = { id: "1", role: "user" as const, text: "", sender: "Bu Ratna", app: { type: "media" as const, kind: "document" as const, message_id: "A", filename: "invoice.pdf", mime_type: "text/html" } };
  const answer = () => ({ ok: true, status: 200, arrayBuffer: async () => new TextEncoder().encode(page).buffer });

  it("never becomes an address of this page", async () => {
    const made = vi.fn(() => "blob:x");
    vi.stubGlobal("URL", Object.assign(URL, { createObjectURL: made, revokeObjectURL: vi.fn() }));
    vi.stubGlobal("fetch", vi.fn(async () => answer()));
    renderWithStore(<AppMessage message={file} atts={[]} />);
    fireEvent.click(screen.getByRole("button", { name: "invoice.pdf" }));
    await waitFor(() => expect(useStore.getState().pluginPreview?.bytes).toBeDefined());
    expect(useStore.getState().pluginPreview?.streamUrl).toBeUndefined();
    expect(made).not.toHaveBeenCalled();
  });

  it("does not open over a chat that was opened meanwhile", async () => {
    let come: (r: ReturnType<typeof answer>) => void = () => undefined;
    vi.stubGlobal("fetch", vi.fn(() => new Promise((resolve) => { come = resolve; })));
    const { unmount } = renderWithStore(<AppMessage message={file} atts={[]} />);
    fireEvent.click(screen.getByRole("button", { name: "invoice.pdf" }));
    await waitFor(() => expect(fetch).toHaveBeenCalled());
    unmount();
    await act(async () => { come(answer()); await new Promise((r) => setTimeout(r, 0)); });
    expect(useStore.getState().pluginPreview).toBeNull();
  });
});

describe("the open chat", () => {
  it("gives way to the main assistant when it was deleted elsewhere", async () => {
    vi.spyOn(api, "listConversations").mockResolvedValue([HOME, PAIR]);
    await act(() => useStore.getState().loadConversations());
    expect(useStore.getState().activePlace).toBe(HOME.place);
  });

  it("is seen after it is chosen from the search, also when the settings were open", async () => {
    useStore.setState({ settingsOpen: true });
    await act(() => useStore.getState().selectSession(HOME.place));
    expect(useStore.getState().settingsOpen).toBe(false);
  });
});
