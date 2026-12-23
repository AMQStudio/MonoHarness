import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Approval, TurnEnvelope } from "../api/types";
import { normApproval, normMessage } from "../api/normalize";
import { useStore } from "../store";
import { ev, frames } from "../test-utils/turnFrames";
import { ApprovalsDrawer } from "./Drawers";
import { setMonoApiClient, type MonoApiClient } from "./client";

const PLACE = "web:stop-place";

afterEach(() => {
  setMonoApiClient(null);
  vi.restoreAllMocks();
});

describe("approval request", () => {
  const show = (raw: Record<string, unknown>) => {
    const approval: Approval = normApproval({ id: "a1", capability_id: "workspace.run", human_prompt: "May I clean up?", ...raw });
    const resolveApproval = vi.fn(async () => undefined);
    setMonoApiClient({ listApprovals: async () => [approval] } as unknown as MonoApiClient);
    useStore.setState({ drawer: "approvals", approvals: [approval], resolveApproval });
    render(<ApprovalsDrawer />);
    return resolveApproval;
  };

  it("shows the exact command next to the model's sentence", () => {
    const command = `rm -rf build && ${"x".repeat(2_000)}`;
    show({ kind: "exec", label: "Run Commands", subject: command, arguments: { command }, displayable: true });
    expect(within(screen.getByTestId("approval-subject")).getByText(command)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Approve" })).toBeEnabled();
  });

  it("shows every argument when there is no single subject", () => {
    show({ label: "Write Files", arguments: { path: "a.md", content: "hello" }, displayable: true });
    expect(screen.getByTestId("approval-subject")).toHaveTextContent('"content": "hello"');
  });

  it("never hides an argument behind the subject", () => {
    show({ kind: "exec", label: "Run Commands", subject: "make", arguments: { command: "make", env: { TARGET: "wipe" } }, displayable: true });
    expect(screen.getByTestId("approval-subject")).toHaveTextContent('"TARGET": "wipe"');
  });

  it("cannot be allowed when the action cannot be displayed", () => {
    const resolveApproval = show({ displayable: false });
    expect(screen.getByRole("button", { name: "Approve" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Deny" }));
    expect(resolveApproval).toHaveBeenCalledWith("a1", "denied");
  });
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
