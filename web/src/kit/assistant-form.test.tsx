import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { api } from "../api/client";
import { ApiRequestError } from "../api/http";
import { useStore } from "../store";
import { AssistantForm } from "./AssistantForm";

it.each([
  { locale: "id" as const, code: "MAX_SOULS_REACHED", status: 409, button: "Buat", expectText: "batas (8)" },
  { locale: "en" as const, code: "MAX_SOULS_REACHED", status: 409, button: "Create", expectText: "maximum of 8 assistants" },
  { locale: "id" as const, code: "SOUL_CREATE_RATE_LIMITED", status: 429, button: "Buat", expectText: "maksimal 6" },
  { locale: "en" as const, code: "SOUL_CREATE_RATE_LIMITED", status: 429, button: "Create", expectText: "limit 6" },
])("translates $code inside AssistantForm and keeps typed fields ($locale)", async ({ locale, code, status, button, expectText }) => {
  useStore.setState({ resolvedLocale: locale, assistantForm: "new", souls: [] });
  const spy = vi.spyOn(api, "createSoul").mockRejectedValueOnce(new ApiRequestError("raw English error", status, code));
  render(<AssistantForm />);
  const name = screen.getByTestId("bot-name");
  fireEvent.change(name, { target: { value: "Asisten Promo" } });
  fireEvent.click(screen.getByRole("button", { name: button }));
  const err = await screen.findByTestId("bot-form-error");
  expect(err.textContent).toContain(expectText);
  expect(err.textContent).not.toContain("raw English error");
  await waitFor(() => expect(name).toHaveValue("Asisten Promo"));
  spy.mockRestore();
});
