import { fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { Guard } from "./guard";

let broken = true;
const Part = () => { if (broken) throw new RangeError("Invalid time value"); return <p>tasks</p>; };

beforeEach(() => { broken = true; vi.spyOn(console, "error").mockImplementation(() => undefined); });
afterEach(() => vi.restoreAllMocks());

it("keeps the rest of the page when a part breaks, and draws the part again", () => {
  render(<><p>chat</p><Guard of="tasks"><Part /></Guard></>);
  expect(screen.getByText("chat")).toBeTruthy();
  expect(screen.getByRole("alert")).toBeTruthy();
  broken = false;
  fireEvent.click(screen.getAllByRole("button")[0]);
  expect(screen.getByText("tasks")).toBeTruthy();
});
