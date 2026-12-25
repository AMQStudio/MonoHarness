import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { normQuestionItem } from "../api/normalize";
import { useStore } from "../store";
import { TurnQuestionCard } from "./TurnQuestionCard";

it("shows every question of a form and sends back only what was filled in, each with its question", async () => {
  const replyQuestion = vi.fn(async () => {});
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
