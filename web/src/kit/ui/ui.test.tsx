import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { useState } from "react";
import { describe, expect, it, vi } from "vitest";
import { Button, IconButton } from "./button";
import { Dialog } from "./dialog";
import { Field, Input } from "./field";
import { Popover } from "./popover";
import { MenuItem, Row } from "./row";
import { Switch } from "./switch";
import { Segmented, Tabs } from "./tabs";

describe("buttons", () => {
  it("an icon button is named by its label; a disabled one does nothing; none submits by accident", () => {
    const press = vi.fn();
    const submit = vi.fn((e: { preventDefault: () => void }) => e.preventDefault());
    render(<form onSubmit={submit}><IconButton label="Close" onClick={press}>×</IconButton><Button disabled onClick={press}>Save</Button></form>);
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    expect(screen.getByRole("button", { name: "Close" })).toHaveAttribute("title", "Close");
    expect(press).toHaveBeenCalledTimes(1);
    expect(submit).not.toHaveBeenCalled();
  });
});

describe("Field", () => {
  it("labels its control and shows the error instead of the hint", () => {
    const { rerender } = render(<Field label="Name" hint="Any name"><Input /></Field>);
    expect(screen.getByLabelText(/Name/)).toBeInTheDocument();
    expect(screen.getByText("Any name")).toBeInTheDocument();
    rerender(<Field label="Name" hint="Any name" error="Give a name"><Input aria-invalid /></Field>);
    expect(screen.getByRole("alert")).toHaveTextContent("Give a name");
    expect(screen.queryByText("Any name")).toBeNull();
  });
});

describe("Switch", () => {
  it("tells its state and does not change while disabled", () => {
    const change = vi.fn();
    const { rerender } = render(<Switch label="Wifi" checked={false} onChange={change} />);
    const control = screen.getByRole("switch", { name: "Wifi" });
    expect(control).toHaveAttribute("aria-checked", "false");
    fireEvent.click(control);
    rerender(<Switch label="Wifi" checked disabled onChange={change} />);
    fireEvent.click(control);
    expect(control).toHaveAttribute("aria-checked", "true");
    expect(change).toHaveBeenCalledTimes(1);
  });
});

describe("Segmented and Tabs", () => {
  const items = [{ id: "a", label: "A" }, { id: "b", label: "B" }, { id: "c", label: "C" }];
  it.each([["radio", Segmented], ["tab", Tabs]] as const)("%s: one tab stop, arrows choose and wrap", (role, Control) => {
    function Host() {
      const [value, setValue] = useState("a");
      return <Control label="Letter" value={value} onChange={setValue} items={items} />;
    }
    render(<Host />);
    const all = screen.getAllByRole(role);
    expect(all.map((x) => x.tabIndex)).toEqual([0, -1, -1]);
    act(() => all[0].focus());
    fireEvent.keyDown(all[0], { key: "ArrowLeft" });
    expect(all[2]).toHaveFocus();
    expect(all[2]).toHaveAttribute(role === "tab" ? "aria-selected" : "aria-checked", "true");
    fireEvent.keyDown(all[2], { key: "Home" });
    expect(all[0]).toHaveFocus();
  });
});

describe("Popover, Row, Dialog", () => {
  it("a menu moves with arrows, closes with Escape and gives focus back", async () => {
    render(<Popover trigger={<Row>Open</Row>}><MenuItem>One</MenuItem><MenuItem danger>Two</MenuItem></Popover>);
    const trigger = screen.getByRole("button", { name: "Open" });
    fireEvent.click(trigger);
    const menu = await screen.findByRole("menu");
    fireEvent.keyDown(menu, { key: "End" });
    expect(screen.getByRole("menuitem", { name: "Two" })).toHaveFocus();
    fireEvent.keyDown(menu, { key: "ArrowDown" });
    expect(screen.getByRole("menuitem", { name: "One" })).toHaveFocus();
    fireEvent.keyDown(menu, { key: "Escape" });
    await waitFor(() => expect(trigger).toHaveFocus());
  });

  it("a dialog focuses its first field and closes with Escape", async () => {
    const close = vi.fn();
    render(<Dialog open title="Rename" onClose={close}><Input aria-label="Title" /></Dialog>);
    await waitFor(() => expect(screen.getByLabelText("Title")).toHaveFocus());
    fireEvent.keyDown(document.activeElement as Element, { key: "Escape" });
    expect(close).toHaveBeenCalledTimes(1);
  });
});
