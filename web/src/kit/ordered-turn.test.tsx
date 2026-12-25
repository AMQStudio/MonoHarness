import { act, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { Chat } from "./ChatCanvas";
import { defaultApiClient, setMonoApiClient } from "./client";
import { displaySessionTitle } from "../lib/utils";
import { useStore } from "../store";
import { asstMsg, ev, frames } from "../test-utils/turnFrames";
import { renderWithStore, chatStoreState } from "../test-utils/render";
import { mockApi } from "../test-utils/mockApi";

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
});

afterEach(() => {
  setMonoApiClient(null);
  vi.restoreAllMocks();
});

describe("ordered assistant turn rendering", () => {
  it("resolveApproval never opens a second stream while this tab's stream is open, and re-attaches by cursor otherwise", async () => {
    useStore.setState(chatStoreState([
      { id: "u1", role: "user", text: "buat janji" },
      asstMsg("a1", [ev.speech("act-1", "Saya perlu izin."), ev.approval("act-9", "pending")], { turnId: "turn-3", status: "requires_action", reason: "approval" }),
    ]));
    useStore.setState({
      approvals: [{
        id: "act-9",
        capability_id: "system.schedule_manage",
        places: ["web:recent"],
        status: "pending",
        human_prompt: "Boleh saya buat janji?",
        created_at_ms: Date.now(),
      } as never],
    });
    mockApi({ resolveApproval: { turn_id: "turn-3", place: "web:recent" } });
    const active = mockApi({
      getActiveTurns: [
        { turn_id: "turn-3", soul_id: "soul", place: "web:recent", started_at_ms: 1, status: "running" },
      ],
    }).getActiveTurns;
    const streamTurn = vi.spyOn(defaultApiClient, "streamTurn").mockImplementation(async function* () {
      yield* frames("turn-3", [ev.approval("act-9", "approved"), ev.speech("act-4", "Dibuat."), ev.status("completed")], 4);
    });
    await act(async () => {
      await useStore.getState().resolveApproval("act-9", "approved");
    });
    await vi.waitFor(() => expect(streamTurn).toHaveBeenCalledTimes(1));
    expect(active).toHaveBeenCalled();
    const msg = useStore.getState().messages.find((m) => m.id === "a1");
    expect(msg?.status).toBe("completed");
    const approval = msg?.parts?.find((p) => p.kind === "approval");
    expect(approval && approval.kind === "approval" ? approval.decision : undefined).toBe("approved");
  });
});

describe("round 2 UI fixes", () => {
  it("dedupes a linked artifact card when chat.send_media delivers the same title", () => {
    useStore.setState(chatStoreState([
      { id: "u1", role: "user", text: "simpan esai" },
      asstMsg("a1", [
        ev.speech("act-1", "Selesai."),
        ev.artifact("essay", "Pendidikan di Indonesia"),
        ev.media(1, [{ kind: "document", path: "esai.md", filename: "esai.md", mime_type: "text/markdown", title: "Pendidikan di Indonesia", presentation: "artifact" }]),
      ]),
    ]));
    renderWithStore(<Chat />);
    expect(screen.queryByTestId("linked-artifact-card")).toBeNull();
    expect(screen.getByTestId("assistant-media-list")).toBeInTheDocument();
  });

});

describe("wave 7 live fixes", () => {
  it("T30 two consecutive question parts render with answered state", () => {
    useStore.setState(chatStoreState([
      { id: "u1", role: "user", text: "x" },
      asstMsg("a1", [
        ev.speech("s0", "A", "opening"),
        ev.question({ id: "ix-1", header: "", question: "Format apa?", answers: ["ringkasan"] }, "answered"),
        ev.question({ id: "ix-2", header: "", question: "Isi catatan rapat" }),
      ], { status: "requires_action", reason: "question" }),
    ]));
    renderWithStore(<Chat />);
    const cards = screen.getAllByTestId("turn-question-card");
    expect(cards).toHaveLength(2);
    expect(cards[0]).toHaveTextContent("ringkasan");
    expect(cards[1]).toHaveTextContent("Isi catatan rapat");
  });
});

describe("T30 store question sync", () => {
  it("replyQuestion re-attaches the same turn by cursor only when no stream is open; the part flips via the stream", async () => {
    useStore.setState(chatStoreState([
      asstMsg("a1", [ev.question({ id: "ix-1", header: "", question: "Format?" })], { status: "requires_action", reason: "question" }),
    ]));
    const { api } = await import("../api/client");
    vi.spyOn(api, "replyQuestion").mockResolvedValue({ turn_id: "tt", place: "web:recent" });
    vi.spyOn(api, "getActiveTurns").mockResolvedValue([{ turn_id: "tt", soul_id: "soul", place: "web:recent", started_at_ms: 1, status: "running" }]);
    const streamTurn = vi.spyOn(api, "streamTurn").mockImplementation(async function* () {
      yield* frames("tt", [ev.question({ id: "ix-1", header: "", question: "Format?", answers: ["ringkasan"] }, "answered"), ev.status("running"), ev.speech("s", "ok"), ev.status("completed")], 4);
    });
    await useStore.getState().replyQuestion("a1", "ix-1", ["ringkasan"]);
    await vi.waitFor(() => expect(streamTurn).toHaveBeenCalledTimes(1));
    const part = useStore.getState().messages[0].parts?.find((p) => p.kind === "question");
    await vi.waitFor(() => expect(useStore.getState().messages[0].status).toBe("completed"));
    expect(part?.kind).toBe("question");
    const settled = useStore.getState().messages[0].parts?.find((p) => p.kind === "question");
    expect(settled?.kind === "question" && settled.state).toBe("answered");
  });
});

describe("UI pass 1 chrome (U13/U14)", () => {
  it("treats server placeholder titles as Untitled", () => {
    expect(displaySessionTitle({ place: "web:1", title: "New chat" }, "Untitled")).toBe("Untitled");
    expect(displaySessionTitle({ place: "web:1", title: "Obrolan baru" }, "Untitled")).toBe("Untitled");
    expect(displaySessionTitle({ place: "web:1", title: "Rapat" }, "Untitled")).toBe("Rapat");
  });

  it("says above the composer that the connection is lost, and nothing while it works", () => {
    useStore.setState(chatStoreState([]));
    const { unmount } = renderWithStore(<Chat />);
    expect(screen.queryByTestId("connection-lost")).not.toBeInTheDocument();
    unmount();
    useStore.setState(chatStoreState([]));
    useStore.setState({ connectionLost: true });
    renderWithStore(<Chat />);
    expect(screen.getByTestId("connection-lost")).toBeInTheDocument();
    useStore.setState({ connectionLost: false });
  });
});
