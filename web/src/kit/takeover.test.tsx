import { act, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api } from "../api/client";
import { normConversation } from "../api/normalize";
import type { TakeoverState } from "../api/types";
import { useStore } from "../store";
import { chat, chatStoreState, renderWithStore } from "../test-utils/render";
import { Chat } from "./ChatCanvas";
import { ChatRow } from "./ChatRow";

const HOME = chat({ kind: "contact", place: "web:soul", title: "Mono" });
const APP = chat({ kind: "app", place: "bridge:dm:42", title: "Bu Ratna", plugin: "plugin-bridge" });
const PAIR = chat({ kind: "pair", place: "web:pair-soul+work", title: "Mono & Work" });

function makeTakeover(over: Partial<TakeoverState> = {}): TakeoverState {
  const now = Date.now();
  return {
    place: APP.place,
    active: true,
    holder: "owner",
    expires_at_ms: now + 872_000,
    remaining_seconds: 872,
    duration_minutes: 15,
    can_reply: true,
    started_at_ms: now - 28_000,
    source: "explicit",
    ...over,
  };
}

beforeEach(() => {
  vi.useFakeTimers({ shouldAdvanceTime: true });
  vi.setSystemTime(new Date("2026-12-29T12:00:00.000Z"));
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  useStore.setState({
    ...chatStoreState([
      { id: "m1", role: "user", text: "Halo, apakah pesanan sudah siap?", sender: "Bu Ratna", app: { type: "text" } },
      { id: "m2", role: "assistant", text: "Sebentar ya Bu, saya cek dulu.", soul_id: "soul" },
    ]),
    activePlace: APP.place,
    conversations: [HOME, APP, PAIR],
    takeoverByPlace: {},
    takeoverPendingByPlace: {},
    takeoverAnnouncement: null,
    drafts: {},
    settingsOpen: false,
    pluginPreview: null,
    approvals: [],
  });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("MN-0010 Owner Takeover UI", () => {
  it("shows assistant answering state and unlocks owner composer on Take over (EN + ID)", async () => {
    const activeState = makeTakeover();
    const takeSpy = vi.spyOn(api, "takeoverChat").mockResolvedValue(activeState);
    const returnSpy = vi.spyOn(api, "returnToAssistant").mockResolvedValue({
      ...activeState,
      active: false,
      holder: "assistant",
      expires_at_ms: null,
      remaining_seconds: 0,
      started_at_ms: null,
      source: null,
      catchup_triggered: true,
    });

    renderWithStore(<Chat />);

    expect(screen.getByTestId("header-takeover-status")).toHaveTextContent("Mono is answering");
    expect(screen.getByTestId("takeover-start")).toHaveTextContent("Take over");
    expect(screen.queryByTestId("owner-reply-send")).toBeNull();

    fireEvent.click(screen.getByTestId("takeover-start"));

    await waitFor(() => expect(takeSpy).toHaveBeenCalledWith(APP.place, undefined));
    expect(await screen.findByTestId("takeover-bar")).toBeInTheDocument();
    expect(screen.getByTestId("takeover-holder")).toHaveTextContent("You are answering");
    expect(screen.getByTestId("takeover-countdown")).toHaveTextContent("14:32 left");
    expect(screen.getByTestId("header-takeover-countdown")).toHaveTextContent("14:32 left");
    expect(screen.getByTestId("takeover-return")).toHaveTextContent("Return to Mono");
    expect(screen.getByTestId("takeover-timer-hint")).toHaveTextContent("15-minute timer");
    expect(screen.getByTestId("chat-composer-input")).toHaveAttribute("placeholder", "Reply to Bu Ratna as yourself…");

    // Switch to Indonesian locale and confirm full ID localization.
    act(() => {
      useStore.setState({ resolvedLocale: "id", localeSetting: "id" });
    });
    expect(screen.getByTestId("takeover-holder")).toHaveTextContent("Kamu menjawab");
    expect(screen.getByTestId("takeover-countdown")).toHaveTextContent("14:32 tersisa");
    expect(screen.getByTestId("takeover-return")).toHaveTextContent("Kembalikan ke Mono");
    expect(screen.getByTestId("chat-composer-input")).toHaveAttribute("placeholder", "Balas ke Bu Ratna sebagai kamu…");

    // Return to Mono.
    fireEvent.click(screen.getByTestId("takeover-return"));
    await waitFor(() => expect(returnSpy).toHaveBeenCalledWith(APP.place));
    await waitFor(() => expect(screen.queryByTestId("takeover-bar")).toBeNull());
    expect(screen.getByTestId("takeover-start")).toHaveTextContent("Ambil alih");
    expect(screen.getByTestId("header-takeover-status")).toHaveTextContent("Mono menjawab");
  });

  it("sends owner reply directly, appends message, clears draft, and resets countdown", async () => {
    const initial = makeTakeover({ expires_at_ms: Date.now() + 300_000, remaining_seconds: 300 });
    const refreshed = makeTakeover({ expires_at_ms: Date.now() + 900_000, remaining_seconds: 900, source: "owner_reply" });
    useStore.setState({ takeoverByPlace: { [APP.place]: initial } });

    const replySpy = vi.spyOn(api, "sendOwnerReply").mockResolvedValue({
      place: APP.place,
      message_id: "owner-msg-1",
      text: "Sudah siap Bu, bisa diambil jam 2 ya.",
      timestamp_ms: Date.now(),
      takeover: refreshed,
    });

    renderWithStore(<Chat />);

    expect(screen.getByTestId("takeover-countdown")).toHaveTextContent("05:00 left");

    const input = screen.getByTestId("chat-composer-input");
    fireEvent.change(input, { target: { value: "Sudah siap Bu, bisa diambil jam 2 ya." } });
    fireEvent.click(screen.getByTestId("owner-reply-send"));

    await waitFor(() => expect(replySpy).toHaveBeenCalledWith(APP.place, "Sudah siap Bu, bisa diambil jam 2 ya."));
    expect(await screen.findByText("Sudah siap Bu, bisa diambil jam 2 ya.")).toBeInTheDocument();
    expect((screen.getByTestId("chat-composer-input") as HTMLTextAreaElement).value).toBe("");
    expect(screen.getByTestId("takeover-countdown")).toHaveTextContent("15:00 left");
  });

  it("restores draft and notifies owner when sending fails", async () => {
    useStore.setState({ takeoverByPlace: { [APP.place]: makeTakeover() } });
    vi.spyOn(api, "sendOwnerReply").mockRejectedValue(new Error("delivery failed"));

    renderWithStore(<Chat />);
    const input = screen.getByTestId("chat-composer-input");
    fireEvent.change(input, { target: { value: "Sebentar ya" } });
    fireEvent.click(screen.getByTestId("owner-reply-send"));

    await waitFor(() => expect(useStore.getState().toasts.length).toBeGreaterThan(0));
    expect((screen.getByTestId("chat-composer-input") as HTMLTextAreaElement).value).toBe("Sebentar ya");
  });

  it("explains why replying is unavailable when can_reply is false while keeping Return to Mono active", () => {
    useStore.setState({ takeoverByPlace: { [APP.place]: makeTakeover({ can_reply: false }) } });
    renderWithStore(<Chat />);

    expect(screen.getByTestId("takeover-cannot-reply")).toBeInTheDocument();
    expect(screen.queryByTestId("chat-composer-input")).toBeNull();
    expect(screen.getByTestId("takeover-return")).toBeEnabled();
  });

  it("ticks down live and reloads takeover state on expiration", async () => {
    vi.useFakeTimers();
    const baseNow = new Date("2026-12-28T04:00:00Z").getTime();
    vi.setSystemTime(baseNow);

    const shortTakeover = makeTakeover({
      expires_at_ms: baseNow + 2_000,
      remaining_seconds: 2,
    });
    useStore.setState({ takeoverByPlace: { [APP.place]: shortTakeover } });
    const getSpy = vi.spyOn(api, "getTakeover").mockResolvedValue({
      ...shortTakeover,
      active: false,
      holder: "assistant",
      expires_at_ms: null,
      remaining_seconds: 0,
      started_at_ms: null,
      source: null,
    });

    renderWithStore(<Chat />);
    expect(screen.getByTestId("takeover-countdown")).toHaveTextContent("00:02 left");

    act(() => { vi.advanceTimersByTime(1000); });
    expect(screen.getByTestId("takeover-countdown")).toHaveTextContent("00:01 left");

    await act(async () => {
      vi.advanceTimersByTime(1000);
      await Promise.resolve();
    });
    expect(getSpy).toHaveBeenCalledWith(APP.place);
  });

  it("never shows takeover controls on pair chats", () => {
    useStore.setState({ activePlace: PAIR.place });
    renderWithStore(<Chat />);

    expect(screen.getByTestId("pair-foot")).toBeInTheDocument();
    expect(screen.queryByTestId("takeover-start")).toBeNull();
    expect(screen.queryByTestId("header-takeover-btn")).toBeNull();
  });

  it("shows owner takeover indicator in the sidebar chat row and normalizes conversation snapshot", () => {
    const normalized = normConversation({
      place: APP.place,
      kind: "app",
      title: "Bu Ratna",
      members: ["soul"],
      main: "soul",
      takeover: makeTakeover(),
    });
    expect(normalized.takeover?.active).toBe(true);
    expect(normalized.takeover?.holder).toBe("owner");

    useStore.setState({ takeoverByPlace: { [APP.place]: makeTakeover() }, activePlace: HOME.place });
    renderWithStore(
      <ul>
        <ChatRow
          chat={normalized}
          souls={useStore.getState().souls}
          waiting={false}
          pinned={false}
          renaming={false}
          onMenu={() => undefined}
          onRenamed={() => undefined}
        />
      </ul>,
    );
    expect(screen.getByTestId("chat-state-takeover")).toHaveTextContent("You are answering");
  });
});
