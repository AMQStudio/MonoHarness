import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { api } from "../api/client";
import { normQuestionItem } from "../api/normalize";
import { useStore } from "../store";
import { TurnQuestionCard } from "./TurnQuestionCard";

const realReplyQuestion = useStore.getState().replyQuestion;

it("shows every question of a form and sends back only what was filled in, each with its question", async () => {
  const replyQuestion = vi.fn(async () => null);
  useStore.setState({ replyQuestion, resolvedLocale: "en" });
  const item = normQuestionItem({
    id: "ix-1", header: "About your shop", question: "Leave empty what you do not know.", options: [],
    fields: [{ key: "price", label: "What does it cost?" }, { key: "area", label: "Area", options: ["Town", "Everywhere"] }, { key: "who", label: "Who is no customer" }],
  });
  render(<TurnQuestionCard messageId="m" item={item!} />);
  const send = screen.getByRole("button", { name: "Submit" });
  expect(send).toBeDisabled();
  fireEvent.change(screen.getByRole("textbox", { name: "What does it cost?" }), { target: { value: "75.000" } });
  fireEvent.click(screen.getByRole("button", { name: "Town" }));
  expect(screen.getByRole("textbox", { name: "Who is no customer" })).toHaveValue("");
  fireEvent.click(send);
  expect(replyQuestion).toHaveBeenCalledWith("m", "ix-1", ["What does it cost? 75.000", "Area: Town"]);
});

it.each([
  { locale: "id" as const, save: "Simpan", placeholder: "Tempel kuncinya di sini", expectWord: "belum bisa disimpan" },
  { locale: "en" as const, save: "Save", placeholder: "Paste the key here", expectWord: "could not be saved" },
])("shows a plain inline error and keeps typed secret on failed save ($locale)", async ({ locale, save, placeholder, expectWord }) => {
  useStore.setState({
    replyQuestion: realReplyQuestion,
    resolvedLocale: locale,
    messages: [{
      id: "m-sec",
      role: "assistant",
      text: "",
      parts: [{
        id: "p-sec",
        seq: 1,
        step: 1,
        status: "running",
        t0: 1,
        kind: "question",
        state: "pending",
        question: { id: "ix-sec", header: "Key", question: "Enter key", options: [], secret: true },
      }],
    }],
  });
  const spy = vi.spyOn(api, "replyQuestion").mockRejectedValueOnce(new Error("unsupported secret 'top.STOK_KEY'"));
  const item = normQuestionItem({ id: "ix-sec", header: "Key", question: "Enter key", options: [], secret: true });
  render(<TurnQuestionCard messageId="m-sec" item={item!} />);
  const input = screen.getByLabelText(placeholder);
  fireEvent.change(input, { target: { value: "QA-KEY-123" } });
  fireEvent.click(screen.getByRole("button", { name: save }));
  const alert = await screen.findByRole("alert");
  expect(alert.textContent?.toLowerCase()).toContain(expectWord);
  expect(alert.textContent?.toLowerCase()).not.toContain("unsupported secret");
  await waitFor(() => expect(input).toHaveValue("QA-KEY-123"));
  spy.mockRestore();
});
