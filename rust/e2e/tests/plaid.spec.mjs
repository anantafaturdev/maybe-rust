import { JOBS, confirm, expect, register, test } from "./helpers.mjs";

// The window of Plaid is a script from their site. This stand-in picks a bank at once.
const LINK = `window.Plaid = { create: ({ token, onSuccess }) => ({ open: () =>
  token && onSuccess("public-sandbox-recorded", { institution: { name: "First Platypus Bank" } }) }) };`;

test("link a bank, see its accounts, and remove it", async ({ page }) => {
  await page.route("https://cdn.plaid.com/**", (route) => route.fulfill({ contentType: "text/javascript", body: LINK }));
  await register(page);

  await page.goto("/depositories/new?step=method_select");
  await page.getByRole("link", { name: "Link account (US)" }).click();
  await expect(page).toHaveURL(/\/accounts$/);
  await expect(page.getByRole("main").getByText("First Platypus Bank")).toBeVisible();

  // The first import runs in the background.
  await expect(async () => {
    await page.reload();
    await expect(page.getByRole("main").getByText("Test Depository Account")).toBeVisible({ timeout: 1000 });
  }).toPass({ timeout: JOBS });

  await page.getByRole("button", { name: "Delete connection" }).click();
  await confirm(page);
  await expect(async () => {
    await page.reload();
    await expect(page.getByRole("main").getByText("First Platypus Bank")).toBeHidden({ timeout: 1000 });
  }).toPass({ timeout: JOBS });
});
