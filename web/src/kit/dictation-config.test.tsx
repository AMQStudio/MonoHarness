import { render, screen, waitFor } from "@testing-library/react";
import { MotionConfig } from "motion/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { Chat } from "./ChatCanvas";
import { MonoClientProvider } from "./MonoClientProvider";
import { mockConfig } from "../api/mock";

function mount() {
  return render(
    <MotionConfig reducedMotion="user">
      <MonoClientProvider>
        <Chat />
      </MonoClientProvider>
    </MotionConfig>,
  );
}

describe("composer mic follows [web] dictation", () => {
  beforeEach(() => {
    localStorage.clear();
    localStorage.setItem("mono_mock_api", "1");
    (window as unknown as { webkitSpeechRecognition: unknown }).webkitSpeechRecognition = class {};
  });
  afterEach(() => {
    delete (window as unknown as { webkitSpeechRecognition?: unknown }).webkitSpeechRecognition;
    delete mockConfig.web;
  });

  it("shows the mic by default (unknown value)", async () => {
    mount();
    expect(await screen.findByLabelText("Dictate")).toBeTruthy();
  });

  it("hides the mic when web.dictation is false", async () => {
    mockConfig.web = { dictation: false };
    mount();
    await screen.findByRole("textbox");
    await waitFor(() => expect(screen.queryByLabelText("Dictate")).toBeNull());
  });
});
