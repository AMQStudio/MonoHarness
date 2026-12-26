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

  // Settings opens from the chat list, which is a layer of its own on phones.
  const showList = page.getByRole("button", { name: "Show chat list" });
  if (await showList.isVisible()) await showList.click();
  await page.getByTestId("bottom-nav").getByRole("button", { name: "Settings" }).click();
  await page.getByTestId("settings-models").click();
  await expect(page.getByTestId("account-deepseek")).toHaveAttribute("aria-checked", "true");
  await page.getByTestId("account-deepseek-row").getByRole("button", { name: /^Manage/ }).click();

  const modelToggle = page.getByTestId("model-deepseek-reasoner");
  await expect(page.getByTestId("model-deepseek-reasoner-row")).toContainText("DeepSeek Reasoner");
  await expect(modelToggle).toHaveAttribute("aria-checked", "false");
  await modelToggle.click();

  await expect.poll(() => modelWrites.length).toBe(1);
  expect(modelWrites[0]).toEqual({ model_id: "deepseek-reasoner", enabled: true });
  await expect(modelToggle).toHaveAttribute("aria-checked", "true");
});
