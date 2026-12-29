import { render, screen } from "@testing-library/react";
import { expect, it } from "vitest";
import type { Approval } from "../api/types";
import { useStore } from "../store";
import { ApprovalCard } from "./ApprovalCard";

const asks = (args: object): Approval => ({
  id: "a1", action: "system.config_set", action_id: "a1", places: [], soul_id: "soul",
  request: { label: "Settings", arguments: args },
}) as unknown as Approval;

it("names a setting in words, whichever way the assistant wrote it", () => {
  useStore.setState({ resolvedLocale: "en", souls: [] });
  const names = ["0821-3000-3333", "Lina"];
  const { unmount } = render(<ApprovalCard approval={asks({ "valve.never_answer": names })} waiting={1} />);
  const said = screen.getByText(/0821-3000-3333/).textContent;
  expect(said).not.toMatch(/valve|never_answer/);
  unmount();
  render(<ApprovalCard approval={asks({ key: "valve.never_answer", value: names })} waiting={1} />);
  expect(screen.getByText(/0821-3000-3333/).textContent).toBe(said);
});

it("says that installing an app reads and sends nothing yet", () => {
  useStore.setState({ resolvedLocale: "en", souls: [] });
  const install = (action: string) => ({ ...asks({ action, plugin_id: "chat" }), action: "system.plugin_manage", request: { label: "Apps", subject: "Chat", arguments: { action, plugin_id: "chat" } } }) as unknown as Approval;
  const { unmount } = render(<ApprovalCard approval={install("install")} waiting={1} />);
  expect(screen.getByText(/No message is read or sent yet/)).toBeInTheDocument();
  unmount();
  render(<ApprovalCard approval={install("remove")} waiting={1} />);
  expect(screen.queryByText(/No message is read or sent yet/)).toBeNull();
});

it("shows plain title and prompt for interaction_request and hides raw schema under Details", () => {
  useStore.setState({ resolvedLocale: "id", souls: [] });
  const ix = {
    ...asks({
      kind: "secret_input",
      section: "top",
      key: "STOK_KEY",
      title: "Kunci rahasia stok toko",
      prompt: "Masukkan kunci untuk membaca stok.",
      fields: [{ key: "k", default_value: "", description: "raw" }],
    }),
    action: "system.interaction_request",
    request: {
      label: "Interaksi",
      subject: "raw json subject",
      arguments: {
        kind: "secret_input",
        section: "top",
        key: "STOK_KEY",
        title: "Kunci rahasia stok toko",
        prompt: "Masukkan kunci untuk membaca stok.",
        fields: [{ key: "k", default_value: "", description: "raw" }],
      },
    },
  } as unknown as Approval;
  render(<ApprovalCard approval={ix} waiting={1} />);
  expect(screen.getByRole("heading", { name: "Kunci rahasia stok toko" })).toBeInTheDocument();
  const facts = screen.getByTestId("approval-facts").textContent ?? "";
  expect(facts).toBe("Masukkan kunci untuk membaca stok.");
  expect(facts).not.toMatch(/default_value|secret_input|section|fields/);
  expect(screen.queryByTestId("approval-subject")).toBeNull();
});
