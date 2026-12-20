import { expect, test } from "@playwright/test";

// Task 3.1 (out-of-box-first-run): AuthGate maps server error codes
// (`boot_link_required`, `invalid_credentials`) to distinct messages.

test("auth gate maps boot_link_required and invalid_credentials distinctly", async ({ page }) => {
  let registered = false;
  await page.route("**/api/auth/state", (route) =>
    route.fulfill({ json: { registered, authenticated: false } }),
  );
  await page.route("**/api/auth/register", (route) =>
    route.fulfill({
      status: 403,
      json: {
        code: "boot_link_required",
        error: "open the WebUI link printed in the terminal to create the owner account",
      },
    }),
  );
  await page.route("**/api/auth/login", (route) =>
    route.fulfill({
      status: 401,
      json: { error: "invalid_credentials" },
    }),
  );

  await page.goto("/");
  await expect(page.getByTestId("auth-gate")).toBeVisible();
  await page.getByTestId("auth-username").fill("owner");
  await page.getByTestId("auth-password").fill("password123");
  await page.getByTestId("auth-confirm").fill("password123");
  await page.getByTestId("auth-submit").click();

  const regAlert = page.getByRole("alert");
  await expect(regAlert).toContainText(/link printed in the terminal/i);
  await expect(regAlert).not.toContainText(/Invalid username or password/i);

  registered = true;
  await page.goto("/");
  await expect(page.getByRole("heading", { name: /^Sign in$/i })).toBeVisible();
  await page.getByTestId("auth-username").fill("owner");
  await page.getByTestId("auth-password").fill("wrong-password");
  await page.getByTestId("auth-submit").click();

  await expect(page.getByRole("alert")).toContainText(/Invalid username or password/i);
});
