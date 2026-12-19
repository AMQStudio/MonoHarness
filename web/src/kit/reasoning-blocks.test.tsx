import { act, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { TurnPart, UiMessage } from "../api/types";
import { segments } from "../lib/turnParts";
import { Chat } from "./ChatCanvas";
import { OrderedTurnThought } from "./ThinkingTimeline";
import { ActivityGroup } from "./TurnActivity";
import { chatStoreState, renderWithStore } from "../test-utils/render";
import { useStore } from "../store";

const T0 = Date.parse("2026-01-01T00:00:00.000Z");

function reasoningPart(step: number, text: string, status: TurnPart["status"], t0: number, modelMs?: number): TurnPart {
  return {
    id: `reasoning:${step}`,
    seq: step,
    step,
    status,
    t0,
    ...(status === "running" ? {} : { t1: t0 + (modelMs ?? 1000) }),
    kind: "reasoning",
    text,
    ...(modelMs != null ? { model_ms: modelMs } : {}),
  };
}

function toolPart(t0: number): TurnPart {
  return {
    id: "tool:t1",
    seq: 2,
    step: 1,
    status: "done",
    t0,
    t1: t0 + 500,
    kind: "tool",
    call_id: "t1",
    name: "workspace.run",
    state: "completed",
    args: { command: "echo hi" },
  };
}

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem("mono_mock_api", "1");
  vi.useFakeTimers();
  vi.setSystemTime(T0);
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

describe("per-round reasoning blocks", () => {
  it("renders two reasoning parts separated by a tool as two blocks showing their own model_ms", () => {
    const parts = [
      reasoningPart(1, "first thought", "done", T0 - 10_000, 4000),
      toolPart(T0 - 6_000),
      reasoningPart(2, "second thought", "done", T0 - 2_000, 2000),
    ];
    const segment = segments(parts).find((s) => s.type === "activity");
    if (!segment || segment.type !== "activity") throw new Error("expected an activity segment");
    renderWithStore(<ActivityGroup segment={segment} mode="per-segment" />);

    const blocks = screen.getAllByTestId("reasoning-block");
    expect(blocks).toHaveLength(2);
    expect(blocks[0]).toHaveTextContent(/Thought for 4s/);
    expect(blocks[1]).toHaveTextContent(/Thought for 2s/);
    expect(blocks[0]).not.toHaveAttribute("open");
    expect(blocks[1]).not.toHaveAttribute("open");
    expect(within(blocks[0]).getByTestId("thought-reasoning")).toHaveTextContent("first thought");
    expect(within(blocks[1]).getByTestId("thought-reasoning")).toHaveTextContent("second thought");

    // Chronological order: first reasoning, then tool, then second reasoning.
    const tool = screen.getByTestId("turn-tool-activity");
    expect(blocks[0].compareDocumentPosition(tool) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(tool.compareDocumentPosition(blocks[1]) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    // No single aggregated thought duration remains on the group.
    expect(screen.getByTestId("turn-tool-group")).not.toHaveTextContent(/Thought for 6s/);
  });

  it("starts the running second block at 0s and ticks from its own t0", () => {
    const parts = [
      reasoningPart(1, "first thought", "done", T0 - 20_000, 9000),
      toolPart(T0 - 11_000),
      reasoningPart(2, "second round", "running", T0),
    ];
    const segment = segments(parts).find((s) => s.type === "activity");
    if (!segment || segment.type !== "activity") throw new Error("expected an activity segment");
    renderWithStore(<ActivityGroup segment={segment} mode="per-segment" />);

    const blocks = screen.getAllByTestId("reasoning-block");
    expect(blocks).toHaveLength(2);
    expect(blocks[0]).toHaveTextContent(/Thought for 9s/);
    expect(within(blocks[1]).getByTestId("thought-reasoning")).toBeInTheDocument();
    expect(blocks[1].querySelector("summary")).toHaveTextContent(/Thinking · 0s/);

    act(() => { vi.advanceTimersByTime(3000); });
    expect(blocks[1].querySelector("summary")).toHaveTextContent(/Thinking · 3s/);
    expect(blocks[0].querySelector("summary")).toHaveTextContent(/Thought for 9s/);
  });

  it("counts the ordered status line from the running round, not the turn start", () => {
    const message: UiMessage = {
      id: "a1",
      role: "assistant",
      text: "",
      status: "running",
      pending: true,
      started_at: new Date(T0 - 40_000).toISOString(),
      parts: [
        reasoningPart(1, "first thought", "done", T0 - 40_000, 9000),
        toolPart(T0 - 31_000),
        reasoningPart(2, "second round", "running", T0),
      ],
      activity: { kind: "model", label_key: "activity.thinking", since_ms: T0 - 40_000, last_event_ms: T0 - 40_000 },
    };
    renderWithStore(<OrderedTurnThought message={message} />);
    expect(screen.getByTestId("ordered-turn-status")).toHaveTextContent(/Thinking\s*·\s*0s/);

    act(() => { vi.advanceTimersByTime(2000); });
    expect(screen.getByTestId("ordered-turn-status")).toHaveTextContent(/Thinking\s*·\s*2s/);
  });

  it("shows the running round's elapsed in the composer live label, and the tool label while a tool runs", () => {
    const reasoningMsg: UiMessage = {
      id: "a1",
      role: "assistant",
      text: "",
      status: "running",
      pending: true,
      started_at: new Date(T0 - 60_000).toISOString(),
      parts: [
        reasoningPart(1, "first thought", "done", T0 - 60_000, 9000),
        toolPart(T0 - 51_000),
        reasoningPart(2, "second round", "running", T0),
      ],
    };
    useStore.setState(chatStoreState([{ id: "u1", role: "user", text: "go" }, reasoningMsg]));
    useStore.setState({ isStreaming: true });
    const first = renderWithStore(<Chat />);
    const composer = within(screen.getByTestId("chat-composer-dropzone"));
    expect(composer.getByText(/Thinking · 0s/)).toBeInTheDocument();
    act(() => { vi.advanceTimersByTime(3000); });
    expect(composer.getByText(/Thinking · 3s/)).toBeInTheDocument();
    first.unmount();

    const runningTool: TurnPart = {
      id: "tool:t2",
      seq: 3,
      step: 2,
      status: "running",
      t0: T0 + 10_000,
      kind: "tool",
      call_id: "t2",
      name: "workspace.run",
      state: "running",
      args: { command: "echo hi" },
    };
    const toolMsg: UiMessage = {
      ...reasoningMsg,
      id: "a2",
      started_at: new Date(T0 - 60_000).toISOString(),
      parts: [reasoningPart(1, "first thought", "done", T0 - 60_000, 9000), runningTool],
    };
    useStore.setState(chatStoreState([{ id: "u1", role: "user", text: "go" }, toolMsg]));
    useStore.setState({ isStreaming: true });
    renderWithStore(<Chat />);
    expect(within(screen.getByTestId("chat-composer-dropzone")).getByText(/workspace\.run · 0s/)).toBeInTheDocument();
  });
});
