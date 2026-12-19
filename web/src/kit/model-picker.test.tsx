import { fireEvent, render, screen, within } from "@testing-library/react";
import { describe, expect, it, vi } from "vitest";
import { ModelSelect } from "./ProviderBrand";

const aliases = [
  { id: "fast-1", name: "Fast One" },
  { id: "deep-2", name: "Deep Two" },
];

function picker(props: Partial<Parameters<typeof ModelSelect>[0]> = {}) {
  const onChange = vi.fn();
  render(<ModelSelect models={aliases} value="" onChange={onChange} ariaLabel="Model" emptyLabel="Auto" {...props} />);
  return onChange;
}

describe("ModelSelect (registry aliases)", () => {
  it("shows display names with the alias as sublabel and selects the alias", () => {
    const onChange = picker({ inheritedModel: "fast-1" });
    const trigger = screen.getByLabelText(/Model:/);
    expect(trigger).toHaveTextContent("Fast One");
    fireEvent.click(trigger);
    const listbox = screen.getByRole("listbox", { name: "Model" });
    // The inherited alias is listed once, not as a separate "inherit" row.
    expect(within(listbox).getAllByRole("option")).toHaveLength(2);
    expect(within(listbox).getByText("deep-2")).toBeInTheDocument();
    fireEvent.click(within(listbox).getByText("Deep Two"));
    expect(onChange).toHaveBeenCalledWith("deep-2");
  });

  it("keeps an unknown pinned alias visible instead of dropping it", () => {
    picker({ value: "retired-0" });
    fireEvent.click(screen.getByLabelText(/Model:/));
    expect(within(screen.getByRole("listbox", { name: "Model" })).getAllByText("retired-0").length).toBeGreaterThan(0);
  });

  it("falls back to the empty label without an inherited alias", () => {
    picker();
    fireEvent.click(screen.getByLabelText("Model: Auto"));
    expect(within(screen.getByRole("listbox", { name: "Model" })).getByText("Auto")).toBeInTheDocument();
  });
});
