import { expect, test } from "@playwright/test";
import { loadTape, openChat } from "./harness";

test("3.3: provider folder expands discovered models and toggles a model on", async ({ page }) => {
  const tape = loadTape("two-questions");
  const modelWrites: Array<{ model_id: string; enabled: boolean }> = [];
  let modelEnabled = false;
  let modelAlias: string | null = null;

  await openChat(page, tape, async () => {
    await page.route("**/api/providers", (route) =>
      route.fulfill({
        json: {
          current: { provider: "deepseek", model: "ds" },
          providers: [
            {
              id: "deepseek",
              label: "deepseek",
              dialect: "openai_chat",
              keyless: false,
              key_set: true,
              key_source: "env",
              logged_in: true,
              current: true,
              enabled: true,
            },
          ],
        },
      }),
    );
    await page.route("**/api/providers/deepseek/models", async (route) => {
      const req = route.request();
      if (req.method() === "PATCH") {
        const body = req.postDataJSON() as { model_id: string; enabled: boolean };
        modelWrites.push(body);
        modelEnabled = body.enabled;
        modelAlias = modelEnabled ? "deepseek.deepseek-reasoner" : null;
        return route.fulfill({
          json: {
            ok: true,
            provider: "deepseek",
            model_id: body.model_id,
            alias: modelAlias,
            enabled: modelEnabled,
            created: modelEnabled,
          },
        });
      }
      return route.fulfill({
        json: {
          provider: "deepseek",
          enabled: true,
          models: [
            {
              id: "deepseek-reasoner",
              display_name: "DeepSeek Reasoner",
              alias: modelAlias,
              enabled: modelEnabled,
              efforts: ["off", "low", "high", "max"],
              supports_reasoning: true,
              default_max_output_tokens: 12000,
            },
          ],
        },
      });
    });
    await page.route("**/api/models", (route) =>
      route.fulfill({
        json: {
          models: modelEnabled
            ? [
                {
                  alias: "deepseek.deepseek-reasoner",
                  display_name: "DeepSeek Reasoner",
                  efforts: ["off", "low", "high", "max"],
                  supports_reasoning: true,
                  floating: false,
                  retired: false,
                  current: true,
                },
              ]
            : [],
        },
      }),
    );
  });

  // Open Settings -> AI Providers via the owner profile menu (opening the sidebar drawer on mobile).
  const profileBtn = page.getByRole("button", { name: /Owner profile/i });
  if (!(await profileBtn.isVisible())) {
    await page.getByRole("button", { name: "Menu" }).click();
  }
  await profileBtn.click();
  await page.getByRole("menuitem", { name: "Settings" }).or(page.getByRole("button", { name: "Settings" })).click();
  await page.getByRole("button", { name: "AI Providers" }).or(page.getByRole("tab", { name: "AI Providers" })).click();

  const folder = page.getByTestId("provider-folder-deepseek");
  await expect(folder).toBeVisible();
  await expect(folder).toHaveAttribute("aria-expanded", "false");
  await expect(page.getByTestId("provider-toggle-deepseek")).toHaveAttribute("aria-checked", "true");

  // Expand the provider folder and enable the discovered model.
  await folder.click();
  await expect(folder).toHaveAttribute("aria-expanded", "true");
  const modelRow = page.getByTestId("provider-model-row-deepseek-deepseek-reasoner");
  await expect(modelRow).toContainText("DeepSeek Reasoner");
  await expect(modelRow).toContainText("off · low · high · max");

  const modelToggle = page.getByTestId("provider-model-toggle-deepseek-deepseek-reasoner");
  await expect(modelToggle).toHaveAttribute("aria-checked", "false");
  await modelToggle.click();

  await expect.poll(() => modelWrites.length).toBe(1);
  expect(modelWrites[0]).toEqual({ model_id: "deepseek-reasoner", enabled: true });
  await expect(modelToggle).toHaveAttribute("aria-checked", "true");
  await expect(modelRow).toContainText("deepseek.deepseek-reasoner");
});
