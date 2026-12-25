import { JOBS, PASSWORD, addAccount, confirm, expect, fakes, register, signIn, test } from "./helpers.mjs";

test.describe("AI chat", () => {
  test.beforeEach(() => fakes.reset());
  test.afterAll(() => fakes.reset());

  const ask = async (page, question) => {
    await page.locator("#chat-form:visible textarea").fill(question);
    await page.locator("#chat-form:visible button[type=submit]").click();
  };

  test("consent, answers, lookups and memory of the conversation", async ({ page }) => {
    await register(page);
    const chat = page.locator("#chat-container");
    await chat.getByRole("button", { name: "Enable Maybe AI" }).click();
    await ask(page, "Hello there");
    await expect(chat).toContainText("This is question 1.", { timeout: JOBS }); // arrives without a reload
    await ask(page, "And again");
    await expect(chat).toContainText("This is question 2.", { timeout: JOBS }); // the first question was sent along
    await ask(page, "Which accounts do I have?");
    await expect(chat).toContainText("You have 0 accounts.", { timeout: JOBS });
    const requests = await fakes.ai();
    expect(requests.at(-1).body.messages.some((m) => m.role === "tool")).toBe(true);

    await page.reload();
    await expect(chat).toContainText("This is question 2.", { timeout: JOBS }); // the last chat opens again
    await chat.locator("#chat-nav-back").click();
    await expect(chat.getByRole("heading", { name: "Chats" })).toBeVisible();
    await expect(chat.getByRole("link", { name: "Hello there" })).toBeVisible();
  });

  test("an error can be retried", async ({ page }) => {
    await register(page);
    const chat = page.locator("#chat-container");
    await chat.getByRole("button", { name: "Enable Maybe AI" }).click();
    await fakes.fail("ai");
    await ask(page, "Will this work?");
    await expect(chat).toContainText("Failed to generate response", { timeout: JOBS });
    await fakes.reset();
    await chat.getByRole("button", { name: "Retry" }).click();
    await expect(chat).toContainText("This is question 1.", { timeout: JOBS });
  });
});

test("every settings page opens", async ({ usd: page }) => {
  for (const path of ["/settings/profile", "/settings/preferences", "/settings/security", "/settings/api_key", "/settings/hosting", "/accounts", "/imports", "/tags", "/categories", "/rules", "/family_merchants"]) {
    const response = await page.goto(path);
    expect(response.status(), path).toBe(200);
    await expect(page.getByRole("heading", { level: 1 }).first(), path).toBeVisible();
  }
});

test("preferences: theme, date format and period are kept", async ({ page }) => {
  await register(page);
  await addAccount(page, "depositories", "Checking"); // the home page has no period without an account
  await page.goto("/settings/preferences");
  const saved = () => page.waitForResponse((r) => r.request().method() !== "GET" && r.url().includes("/users/"));
  let response = saved();
  await page.getByText("Dark", { exact: true }).click();
  await response;
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  response = saved();
  await page.getByLabel("Date format").selectOption({ label: "DD/MM/YYYY" });
  await response;
  response = saved();
  await page.getByLabel("Default Period", { exact: false }).selectOption("last_7_days");
  await response;
  await page.goto("/settings/preferences");
  await expect(page.locator("html")).toHaveAttribute("data-theme", "dark");
  await expect(page.getByLabel("Date format").locator("option:checked")).toHaveText("DD/MM/YYYY");
  await page.goto("/");
  await expect(page.locator("main select[name=period]").first()).toHaveValue("last_7_days");
});

test("profile picture can be added and removed", async ({ page }) => {
  await register(page);
  await page.goto("/settings/profile");
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
  await page.locator("input[type=file]").setInputFiles({ name: "me.png", mimeType: "image/png", buffer: png });
  await page.getByRole("button", { name: "Save" }).click();
  const picture = page.locator("[data-profile-image-preview-target=attachedImage] img");
  await expect(picture).toBeVisible();
  expect((await page.request.get(await picture.getAttribute("src"))).status()).toBe(200);
  await page.locator("[data-profile-image-preview-target=clearBtn]").click();
  await page.getByRole("button", { name: "Save" }).click();
  await expect(picture).toHaveCount(0);
});

test("API key: create, use, revoke", async ({ page }) => {
  await register(page);
  await page.goto("/settings/api_key");
  await page.getByRole("link", { name: "Create API Key" }).click();
  await page.getByLabel("API Key Name").fill("Test key");
  await page.getByText("Read Only").click();
  await page.getByRole("button", { name: "Create API Key" }).click();
  const key = (await page.locator("#api-key-display").innerText()).trim();
  const call = () => page.request.get("/api/v1/accounts", { headers: { "X-Api-Key": key } });
  expect((await call()).status()).toBe(200);
  await page.goto("/settings/api_key");
  await page.getByRole("button", { name: "Revoke Key" }).click();
  await confirm(page);
  await expect(page.getByText("Create Your API Key")).toBeVisible();
  expect((await call()).status()).toBe(401);
});

test("reset the household, then delete the account", async ({ page }) => {
  const email = await register(page);
  await addAccount(page, "depositories", "Soon gone");

  await page.goto("/settings/profile");
  await page.getByRole("button", { name: /Reset account/i }).click();
  await confirm(page);
  await expect(async () => {
    await page.goto("/accounts");
    await expect(page.locator("main").getByText("Soon gone")).toHaveCount(0, { timeout: 1000 });
  }).toPass({ timeout: JOBS });

  await page.goto("/settings/profile");
  await page.getByRole("button", { name: /Delete account/i }).click();
  await confirm(page);
  await expect(page).toHaveURL(/sessions\/new|registration/);
  await signIn(page, email, PASSWORD);
  await expect(page.getByText("Invalid email or password")).toBeVisible();
});
