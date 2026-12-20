import { describe, expect, it } from "vitest";
import {
  appendReasoningChunk, effortOptionsForModel, modHintCombo, modShiftHintCombo,
  nearestSupportedEffort, normalizeReasoningSpacing,
} from "./utils";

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
  it("returns ONLY advertised efforts canonicalized without adding off/extra levels", () => {
    expect(
      effortOptionsForModel({ efforts: ["LOW", "Extra High", "max", "low"] }, "low"),
    ).toEqual(["low", "xhigh", "max"]);
    expect(
      effortOptionsForModel({ supports_reasoning: true, efforts: ["off", "low", "medium", "high"] }, "medium"),
    ).toEqual(["off", "low", "medium", "high"]);
  });

  it("returns empty array when supports_reasoning is false even if current is set", () => {
    expect(effortOptionsForModel({ supports_reasoning: false }, "medium")).toEqual([]);
    expect(effortOptionsForModel({ supports_reasoning: false, efforts: ["low"] }, "xhigh")).toEqual([]);
  });

  it("defaults to low/medium/high when supports_reasoning is true without efforts", () => {
    expect(effortOptionsForModel({ supports_reasoning: true }, "medium")).toEqual([
      "low",
      "medium",
      "high",
    ]);
  });

  it("falls back to the full off..max scale when model metadata is absent", () => {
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

  it("preserves a stored current value missing from a reasoning-capable model list without explicit efforts", () => {
    expect(effortOptionsForModel({ supports_reasoning: true }, "xhigh")).toEqual([
      "xhigh",
      "low",
      "medium",
      "high",
    ]);
  });

  it("never prepends an unsupported current value when explicit efforts are advertised", () => {
    expect(
      effortOptionsForModel(
        { supports_reasoning: true, efforts: ["off", "low", "high", "max"] },
        "medium",
      ),
    ).toEqual(["off", "low", "high", "max"]);
  });
});

describe("nearestSupportedEffort", () => {
  it("returns the configured target when present and otherwise picks the nearest supported level", () => {
    const deepseek = ["off", "low", "high", "max"];
    expect(nearestSupportedEffort("high", deepseek)).toBe("high");
    expect(nearestSupportedEffort("off", deepseek)).toBe("off");
    expect(nearestSupportedEffort("medium", deepseek)).toBe("high");
    expect(nearestSupportedEffort("minimal", deepseek)).toBe("low");
    expect(nearestSupportedEffort("max", ["low", "medium", "high"])).toBe("high");
    expect(nearestSupportedEffort("off", ["low", "medium", "high"])).toBe("low");
  });
});

describe("reasoning boundary spacing", () => {
  it("inserts a space after sentence-ending punctuation without mangling decimals, filenames, or URLs", () => {
    const chunks = [
      "First thought.",
      "Next I check v1.",
      "0 and 1.",
      "5 inside app.",
      "tsx at https://docs.",
      "amqs.net.",
      "Why?",
      "Because!",
      "Done.",
    ];
    let joined = "";
    for (const c of chunks) {
      joined = appendReasoningChunk(joined, c);
    }
    expect(joined).toBe(
      "First thought. Next I check v1.0 and 1.5 inside app.tsx at https://docs.amqs.net. Why? Because! Done.",
    );
  });

  it("preserves already-spaced chunks and normalizes concatenated sentence boundaries", () => {
    expect(appendReasoningChunk("Already spaced. ", "Next")).toBe("Already spaced. Next");
    expect(appendReasoningChunk("Already spaced.", " Next")).toBe("Already spaced. Next");
    expect(
      normalizeReasoningSpacing("thought.Next check app.tsx, v1.0, 1.5, Node.JS, and https://docs.amqs.net.Then stop."),
    ).toBe("thought. Next check app.tsx, v1.0, 1.5, Node.JS, and https://docs.amqs.net. Then stop.");
  });
});
