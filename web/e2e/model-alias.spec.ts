import { expect, test, type Page } from "@playwright/test";
import { loadTape, openChat } from "./harness";
import { openSidePanel } from "./page";

// The model of an assistant is chosen in its profile: it selects registry aliases, the
// choice is pinned on the soul and survives a reload, and no upstream model id is ever sent.
// Response shapes mirror the server: GET /api/models (crates/gateway owner.models_list) and
// GET /api/providers (owner.providers_list).

const MODELS = {
  models: [
    { alias: "fast-1", display_name: "Fast One", efforts: ["low", "medium", "high"], supports_reasoning: true, floating: false, retired: false, retired_message: null, current: true },
    { alias: "deep-2", display_name: "Deep Two", efforts: null, supports_reasoning: true, floating: false, retired: false, retired_message: null, current: false },
    { alias: "old-0", display_name: "Old Zero", efforts: null, supports_reasoning: null, floating: false, retired: true, retired_message: "Use deep-2.", current: false },
  ],
};
const PROVIDERS = {
  current: { provider: "openrouter", model: "fast-1" },
  providers: [{ id: "openrouter", label: "openrouter", dialect: "openai", keyless: false, key_set: true, key_source: "env", logged_in: true, current: true }],
};

/** Tape backend plus a soul store that keeps `config.model.alias` across reloads. */
async function openWithRegistry(page: Page) {
  const tape = loadTape("two-questions");
  const writes: Record<string, unknown>[] = [];
  let pinned: string | null = null;
  const soulRow = () => ({ id: tape.soul.id, name: tape.soul.name, is_default: true, config: { model: pinned ? { alias: pinned } : {} } });
  const backend = await openChat(page, tape, async () => {
    await page.route("**/api/models", (route) => route.fulfill({ json: MODELS }));
    await page.route("**/api/providers", (route) => route.fulfill({ json: PROVIDERS }));
    await page.route("**/api/souls**", async (route) => {
      const req = route.request();
      const path = new URL(req.url()).pathname;
      if (req.method() === "PATCH" && path.endsWith(`/api/souls/${encodeURIComponent(tape.soul.id)}`)) {
        const body = req.postDataJSON() as Record<string, unknown>;
        writes.push(body);
        const cfg = (body.config_patch ?? {}) as { model?: { alias?: string } };
        pinned = cfg.model?.alias ?? pinned;
        return route.fulfill({ json: soulRow() });
      }
      if (req.method() === "GET" && path.endsWith("/api/souls")) return route.fulfill({ json: [soulRow()] });
      return route.fallback();
    });
  });
  return { backend, writes };
}

async function modelChoice(page: Page) {
  return (await openSidePanel(page, "Profile")).getByTestId("profile-model");
}

test("pick an alias, reload, the alias stays; payloads carry aliases only", async ({ page }) => {
  const { backend, writes } = await openWithRegistry(page);
  const menu = await modelChoice(page);
  await expect(menu, "inherits the current alias by display name").toContainText("Fast One");

  await menu.getByRole("button").first().click();
  await expect(menu.getByRole("radio"), "both models and the way to more of them").toHaveCount(3);
  await expect(menu, "retired aliases are hidden").not.toContainText("Old Zero");
  await menu.getByText("Deep Two").click();

  await expect.poll(() => writes.length).toBe(1);
  const write = writes[0];
  expect(write.config_patch).toEqual({ model: { alias: "deep-2" } });
  expect(JSON.stringify(write), "no upstream model id (vendor/model) on the wire").not.toMatch(/"[a-z0-9-]+\/[a-z0-9.-]+"/);

  await page.reload();
  await expect(await modelChoice(page), "the pinned alias survives a reload").toContainText("Deep Two");
  for (const removed of ["/api/models/preferences", "/api/providers/custom", "/test", "/toggle"]) {
    expect(backend.requests.filter((r) => r.includes(removed)), `no call to removed endpoint ${removed}`).toEqual([]);
  }
});
