import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";
import { normMessage } from "../api/normalize";
import { AppMessage } from "./AppMessage";

const shown = (raw: Record<string, unknown>) => render(<AppMessage message={normMessage({ id: "1", role: "user", sender: "Bu Ratna", ...raw })} atts={[]} />);
afterEach(cleanup);

describe("a message of a connected app", () => {
  it("shows an old photo by what is known about it, with its caption", () => {
    shown({ text: "📷 yang ini mas", app: { type: "media", kind: "image", history: true } });
    expect(screen.getByText("Photo")).toBeTruthy();
    expect(screen.getByText("yang ini mas")).toBeTruthy();
  });
  it("shows the length of a voice message once", () => {
    shown({ text: "🎤 0:07", app: { type: "media", kind: "voice", seconds: 7 } });
    expect(screen.getByTestId("app-message").textContent).toContain("Voice message · 0:07");
    expect(screen.getAllByText(/0:07/)).toHaveLength(1);
  });
  it("counts reactions and marks what was edited or deleted", () => {
    shown({ text: "jam 11 ya", edited: true, app: { type: "text" }, reactions: [{ from: "a", emoji: "👍" }, { from: "b", emoji: "👍" }] });
    expect(screen.getByTestId("reactions").textContent).toBe("👍2");
    expect(screen.getByText("edited")).toBeTruthy();
    cleanup();
    shown({ text: "rahasia", revoked: true, app: { type: "text" } });
    expect(screen.queryByText("rahasia")).toBeNull();
  });
  it("says who is quoted, and that a photo to be seen once opens only in the app", () => {
    shown({ text: "iya", app: { type: "media", kind: "image", message_id: "A", seen_once: true, quoted_text: "jadi datang?", quoted_from: { name: "Pak Udin" } } });
    expect(screen.getByText("Pak Udin")).toBeTruthy();
    expect(screen.getByText(/seen only once/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Photo" })).toHaveProperty("disabled", true);
  });
  it("puts what the owner wrote on the right without a name", () => {
    const { container } = render(<AppMessage message={normMessage({ id: "1", role: "user", text: "siap bu", app: { type: "text" } })} atts={[]} />);
    expect(container.querySelector(".justify-end")).toBeTruthy();
    expect(screen.queryByText("Bu Ratna")).toBeNull();
  });
});
