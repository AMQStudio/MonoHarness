import { chat } from "../test-utils/render";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Schedule, ScheduleChange } from "../api/types";
import { DICTS } from "../i18n";
import { cronOf, repeatOf, repeatText } from "../lib/schedules";
import { useStore } from "../store";
import type { MonoApiClient } from "./client";
import { MonoClientProvider } from "./MonoClientProvider";
import { Scheduled } from "./Scheduled";

const NEXT = Date.UTC(2099, 0, 5, 9, 0);
const row = (over: Partial<Schedule> = {}): Schedule => ({
  id: "s1", soul_id: "soul", place: "web:a", prompt: "Summarise my mail", label: "Morning brief", cron: "0 9 * * 1-5", timezone: "UTC", status: "active", next_due_ms: NEXT, ...over,
});
const change = vi.fn<(id: string, change: ScheduleChange) => Promise<void>>();
const remove = vi.fn<(id: string) => Promise<void>>();
const page = () => render(
  <MonoClientProvider client={{ changeSchedule: change, deleteSchedule: remove } as unknown as MonoApiClient}><Scheduled /></MonoClientProvider>,
);

beforeEach(() => {
  change.mockReset().mockResolvedValue();
  remove.mockReset().mockResolvedValue();
  useStore.setState({
    resolvedLocale: "en", schedules: [row()], scheduledPage: {}, loadSchedules: async () => undefined,
    conversations: [chat({ kind: "other", place: "web:a", title: "Mail", last_message: { text: "", from: "soul", timestamp_ms: 1 } })],
  });
});

describe("cron patterns", () => {
  it.each([
    ["0 9 * * *", { kind: "daily", time: "09:00" }],
    ["30 7 * * 1-5", { kind: "weekdays", time: "07:30" }],
    ["5 18 * * 0", { kind: "weekly", time: "18:05", day: 0 }],
    ["0 6 15 * *", { kind: "monthly", time: "06:00", day: 15 }],
    ["*/10 * * * *", { kind: "custom", cron: "*/10 * * * *" }],
    ["0 9 1 * 1", { kind: "custom", cron: "0 9 1 * 1" }],
    ["0 9 * 6 *", { kind: "custom", cron: "0 9 * 6 *" }],
  ])("%s is read and written back", (cron, repeat) => {
    const read = repeatOf(cron);
    expect(read).toEqual(repeat);
    expect(read.kind !== "once" && cronOf(read)).toBe(cron);
  });
});

describe("a schedule in words", () => {
  it.each([
    ["30 4 * * 1,4", "id", "Setiap Senin dan Kamis pukul 04.30"],
    ["0 7 * * 5-7", "en", "Every Friday, Saturday, and Sunday at 07:00 AM"],
    ["*/10 * * * *", "id", "*/10 * * * *"],
  ] as const)("%s", (cron, locale, words) => {
    expect(repeatText(repeatOf(cron), locale, DICTS[locale]).replace(/\s/g, " ")).toContain(words);
  });
});

describe("the Scheduled page", () => {
  it("says what runs, how often, when next and in which chat", () => {
    page();
    const item = within(screen.getByTestId("schedule-row"));
    expect(item.getByRole("heading")).toHaveTextContent("Morning brief");
    expect(item.getByText(/Monday to Friday at 09:00.AM · Next: Mon, Jan 5/)).toBeInTheDocument();
    expect(item.getByRole("button", { name: "In Mail" })).toBeInTheDocument();
  });

  it("pauses and continues; a single run that is over offers no way to continue", async () => {
    const { rerender } = page();
    fireEvent.click(screen.getByRole("button", { name: "Pause: Morning brief" }));
    await waitFor(() => expect(change).toHaveBeenCalledWith("s1", { action: "pause" }));
    rerender(<div />);
    useStore.setState({ schedules: [row({ status: "paused" }), row({ id: "s2", label: "Old", cron: undefined, next_due_ms: 1, status: "paused" })] });
    page();
    expect(screen.queryByRole("button", { name: "Continue: Old" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Continue: Morning brief" }));
    await waitFor(() => expect(change).toHaveBeenLastCalledWith("s1", { action: "resume" }));
  });

  it("changes the text and the time, and keeps the form open with the reason when that fails", async () => {
    useStore.setState({ scheduledPage: { place: "web:a", name: "Morning brief" } });
    page();
    const form = within(await screen.findByRole("dialog"));
    fireEvent.change(form.getByLabelText("Repeat"), { target: { value: "weekly" } });
    fireEvent.change(form.getByLabelText("Day"), { target: { value: "3" } });
    fireEvent.change(form.getByLabelText(/^Time/), { target: { value: "07:15" } });
    change.mockRejectedValueOnce(new Error("No room"));
    fireEvent.click(form.getByRole("button", { name: "Save" }));
    expect(await form.findByRole("alert")).toHaveTextContent("No room");
    fireEvent.click(form.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(change).toHaveBeenLastCalledWith("s1", { action: "update", label: "Morning brief", prompt: "Summarise my mail", cron: "15 7 * * 3" });
  });

  it("asks before it removes, and says when a schedule is gone", async () => {
    useStore.setState({ scheduledPage: { place: "web:a", name: "Removed one" } });
    page();
    expect(await screen.findByText("That schedule no longer exists.")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Remove: Morning brief" }));
    expect(remove).not.toHaveBeenCalled();
    fireEvent.click(within(await screen.findByRole("dialog")).getByRole("button", { name: "Remove" }));
    await waitFor(() => expect(remove).toHaveBeenCalledWith("s1"));
  });

  it("says of a watch in which chat it waits, and changes only its words", async () => {
    useStore.setState({ schedules: [row({ cron: undefined, watch: "web:a", next_due_ms: 1e15 })] });
    page();
    expect(await screen.findByText("When somebody writes in “Mail”")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Change: Morning brief" }));
    const form = within(await screen.findByRole("dialog"));
    expect(form.queryByLabelText("Repeat")).toBeNull();
    fireEvent.click(form.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(change).toHaveBeenLastCalledWith("s1", { action: "update", label: "Morning brief", prompt: "Summarise my mail" }));
  });
});
