import { waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TurnEnvelope } from "../api/types";
import { normMessage } from "../api/normalize";
import { useStore } from "../store";
import { ev, frames } from "../test-utils/turnFrames";
import { setMonoApiClient, type MonoApiClient } from "./client";

const PLACE = "web:stop-place";

afterEach(() => {
  setMonoApiClient(null);
  vi.restoreAllMocks();
});

describe("a turn that waits for approval", () => {
  it("resumes in the same message after a history refresh replaced its bubble", async () => {
    let resume: () => void = () => undefined;
    const approved = new Promise<void>((resolve) => { resume = resolve; });
    const held = frames("turn-1", [ev.status("running"), ev.speech("s1", "Working on it."), ev.approval("a1", "pending"), ev.status("requires_action", "approval")]);
    setMonoApiClient({
      listApprovals: async () => [],
      streamChat: async function* () {
        yield* held;
        await approved;
        yield* frames("turn-1", [ev.approval("a1", "approved"), ev.speech("s2", "All done."), ev.status("completed")], 5);
      },
    } as unknown as MonoApiClient);
    useStore.setState({ activeSoulId: null, activePlace: PLACE, messagesByPlace: {}, messages: [], pendingAttachments: [], isStreaming: false });
    const sending = useStore.getState().sendMessage("hi");
    await waitFor(() => expect(useStore.getState().messages.at(-1)?.status).toBe("requires_action"));
    const history = [normMessage({ id: "7", role: "user", text: "hi", turn_id: "turn-1" }), normMessage({ id: "8", role: "assistant", turn_id: "turn-1", events: held })];
    useStore.setState({ messages: history, messagesByPlace: { [PLACE]: history } });
    resume();
    await sending;
    const answers = useStore.getState().messages.filter((m) => m.role === "assistant");
    expect(answers.map((m) => [m.status, m.text])).toEqual([["completed", "Working on it.\n\nAll done."]]);
  });
});

describe("a chat opened with a turn that waits beside one that works", () => {
  it("follows both, each in its own message", async () => {
    const user = (turn: string, text: string) => normMessage({ id: turn, role: "user", text, turn_id: turn });
    const held = frames("turn-1", [ev.status("running"), ev.approval("a1", "pending"), ev.status("requires_action", "approval")]);
    const active = (turn_id: string, status: "requires_action" | "running", started_at_ms: number) => ({ turn_id, soul_id: "soul", place: PLACE, started_at_ms, status });
    let approve: () => void = () => undefined;
    const approved = new Promise<void>((resolve) => { approve = resolve; });
    setMonoApiClient({
      listApprovals: async () => [],
      listMessages: async () => ({ messages: [
        user("turn-1", "first"),
        normMessage({ id: "a-1", role: "assistant", turn_id: "turn-1", events: held }),
        user("turn-2", "second"),
      ] }),
      getActiveTurns: async () => [active("turn-1", "requires_action", 1), active("turn-2", "running", 2)],
      streamTurn: async function* (turn: string) {
        if (turn === "turn-2") {
          yield* frames("turn-2", [ev.status("running"), ev.speech("s2", "Second answer."), ev.status("completed")]);
          return;
        }
        yield* held;
        await approved;
        yield* frames("turn-1", [ev.approval("a1", "approved"), ev.speech("s1", "First answer."), ev.status("completed")], 5);
      },
    } as unknown as MonoApiClient);
    useStore.setState({ activeSoulId: null, activePlace: null, messagesByPlace: {}, messages: [], pendingAttachments: [], isStreaming: false, streamingByPlace: {}, processingPlaces: { [PLACE]: true } });
    await useStore.getState().selectSession(PLACE);
    const answers = () => useStore.getState().messages.filter((m) => m.role === "assistant").map((m) => [m.turn_id, m.status, m.text]);
    await waitFor(() => expect(answers()).toEqual([["turn-1", "requires_action", ""], ["turn-2", "completed", "Second answer."]]));
    approve();
    await waitFor(() => expect(answers()).toEqual([["turn-2", "completed", "Second answer."], ["turn-1", "completed", "First answer."]]));
    expect(useStore.getState().messages.at(-1)?.reply_to?.text).toBe("first");
  });
});

describe("Regenerate", () => {
  it("names the turn it replaces, so a reload does not bring the old reply back", async () => {
    const bodies: unknown[] = [];
    setMonoApiClient({
      listApprovals: async () => [],
      cancelChat: async () => undefined,
      streamChat: async function* (_place: string, body: unknown) {
        bodies.push(body);
        yield* frames("turn-2", [ev.status("running"), ev.speech("s1", "Better."), ev.status("completed")]);
      },
    } as unknown as MonoApiClient);
    const history = [
      normMessage({ id: "1", role: "user", text: "hi", turn_id: "turn-1" }),
      normMessage({ id: "2", role: "assistant", text: "Half a", turn_id: "turn-1" }),
    ];
    useStore.setState({ activeSoulId: null, activePlace: PLACE, messagesByPlace: { [PLACE]: history }, messages: history, isStreaming: false });
    await useStore.getState().regenerate();
    expect(bodies).toEqual([expect.objectContaining({ text: "hi", replaces_turn: "turn-1" })]);
    expect(useStore.getState().messages.map((m) => m.text)).toEqual(["hi", "Better."]);
  });

  it("retries the failing member in a channel and replaces its turn", async () => {
    const bodies: unknown[] = [];
    const chPlace = "web:ch-retry";
    setMonoApiClient({
      listApprovals: async () => [],
      listMessages: async () => ({ place: chPlace, messages: [], older: null }),
      cancelChat: async () => undefined,
      streamChat: async function* (_place: string, body: unknown) {
        bodies.push(body);
        yield* frames("turn-3", [ev.status("running"), ev.speech("s1", "Recovered."), ev.status("completed")]);
      },
    } as unknown as MonoApiClient);
    const history = [
      normMessage({ id: "10", role: "user", text: "ask helper" }),
      normMessage({ id: "11", role: "assistant", soul_id: "bot-2", text: "", turn_id: "turn-fail", meta: { error: { code: "request_rejected", message: "bad" } } }),
      normMessage({ id: "12", role: "assistant", soul_id: "soul", text: "other reply", turn_id: "turn-ok" }),
    ];
    useStore.setState({
      activeSoulId: null,
      activePlace: chPlace,
      conversations: [{ place: chPlace, kind: "channel", title: "Retry", members: ["soul", "bot-2"], main: "soul", last_message: null, unread_count: 0, active_schedule_count: 0, running: [] }],
      messagesByPlace: { [chPlace]: history },
      messages: history,
      isStreaming: false,
    });
    await useStore.getState().regenerate("11");
    expect(bodies).toEqual([expect.objectContaining({ text: "ask helper", to: ["bot-2"], replaces_turn: "turn-fail" })]);
    expect(useStore.getState().messages.filter((m) => m.role === "user")).toHaveLength(1);
    expect(useStore.getState().messages.map((m) => m.text)).toEqual(["ask helper", "other reply", "Recovered."]);
  });
});

describe("Stop", () => {
  beforeEach(() => {
    useStore.setState({ activeSoulId: null, activePlace: PLACE, messagesByPlace: {}, messages: [], pendingAttachments: [], isStreaming: false, toasts: [] });
  });

  /** A turn that streams `events`, then waits for Stop; `onStop` is what the server still sends. */
  const stopDuring = async (onStop: TurnEnvelope[] | null) => {
    let release: () => void = () => undefined;
    const stopped = new Promise<void>((resolve) => { release = resolve; });
    setMonoApiClient({
      cancelChat: async () => { if (onStop) release(); },
      streamChat: async function* (_place: string, _body: unknown, signal: AbortSignal) {
        yield* frames("turn-1", [ev.status("running"), ev.delta("half a sen")]);
        signal.addEventListener("abort", release);
        await stopped;
        if (signal.aborted) throw new DOMException("aborted", "AbortError");
        yield* onStop ?? [];
      },
    } as unknown as MonoApiClient);
    const sending = useStore.getState().sendMessage("hi");
    await waitFor(() => expect(useStore.getState().messages.at(-1)?.preview_text).toBe("half a sen"));
    await useStore.getState().cancelStream();
    await sending;
    return useStore.getState().messages.at(-1);
  };

  it("keeps the partial text the server sends and shows no error, live as after a reload", async () => {
    const [partial, end] = frames("turn-1", [ev.speech("partial", "half a sen", "progress"), ev.status("interrupted")], 2);
    const live = await stopDuring([partial, end]);
    expect(live).toMatchObject({ status: "interrupted", text: "half a sen", pending: false });
    expect(live?.error).toBeUndefined();
    const reloaded = normMessage({ id: "x", role: "assistant", turn_id: "turn-1", events: frames("turn-1", [ev.status("running")]).concat(partial, end) });
    expect(reloaded.parts).toEqual(live?.parts);
    expect(reloaded.status).toBe("interrupted");
  });

  it("ends the turn without an error when the server does not answer", async () => {
    const live = await stopDuring(null);
    expect(live).toMatchObject({ status: "interrupted", pending: false });
    expect(live?.error).toBeUndefined();
    expect(useStore.getState().isStreaming).toBe(false);
  });
});
