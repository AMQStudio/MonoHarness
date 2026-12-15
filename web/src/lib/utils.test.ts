import { describe, expect, it } from "vitest";
import { effortOptionsForModel, modHintCombo, modShiftHintCombo } from "./utils";

describe("platform shortcut hints", () => {
  it("uses ⌘ on Apple platforms and Ctrl elsewhere", () => {
    expect(modHintCombo("MacIntel")).toBe("⌘K");
    expect(modHintCombo("iPhone")).toBe("⌘K");
    expect(modHintCombo("Win32")).toBe("Ctrl+K");
    expect(modHintCombo("Linux x86_64")).toBe("Ctrl+K");
    expect(modShiftHintCombo("MacIntel")).toBe("⌘⇧,");
    expect(modShiftHintCombo("Win32")).toBe("Ctrl+Shift+,");
  });
});

describe("effortOptionsForModel", () => {
  it("uses advertised supported_efforts plus off, canonicalized", () => {
    expect(
      effortOptionsForModel({ supported_efforts: ["LOW", "Extra High", "max", "low"] }, "low"),
    ).toEqual(["off", "low", "xhigh", "max"]);
  });

  it("falls back to legacy scale when reasoning unsupported", () => {
    expect(effortOptionsForModel({ supports_reasoning: false }, "medium")).toEqual([
      "low",
      "medium",
      "high",
    ]);
  });

  it("falls back to the full off..max scale otherwise", () => {
    expect(effortOptionsForModel(null, "medium")).toEqual([
      "off",
      "minimal",
      "low",
      "medium",
      "high",
      "xhigh",
      "max",
    ]);
    expect(effortOptionsForModel(undefined, "off")).toContain("xhigh");
  });

  it("preserves a stored current value missing from the computed list", () => {
    expect(effortOptionsForModel({ supports_reasoning: false }, "xhigh")).toEqual([
      "xhigh",
      "low",
      "medium",
      "high",
    ]);
  });
});
