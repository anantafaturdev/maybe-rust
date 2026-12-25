import { JOBS, confirm, day, dialog, expect, label, register, submit, test } from "./helpers.mjs";

async function create(page, type, name, balance, fill = async () => {}) {
  await page.goto("/accounts/new");
  await page.getByRole("link", { name: type, exact: true }).click();
  const manual = page.getByRole("link", { name: "Enter account balance" });
  if (/Cash|Investment|Credit Card|Loan/.test(type)) await manual.click();
  await dialog(page).getByLabel(/^(Account )?name/i).fill(name);
  await dialog(page).locator("input[name='account[balance]']").fill(String(balance));
  await fill(dialog(page));
  await dialog(page).getByRole("button", { name: "Create Account" }).click();
  await expect(page.getByRole("heading", { name })).toBeVisible();
}

test("every type of account, and net worth adds up", async ({ page }) => {
  await register(page);
  await create(page, "Cash", "My cash", "1000.99");
  await create(page, "Investment", "My broker", 2000);
  await create(page, "Vehicle", "My car", 3000, async (form) => {
    await form.getByLabel("Make").fill("Toyota");
    await form.getByLabel("Model").fill("Camry");
    await form.getByLabel("Year").fill("2020");
    await form.getByLabel("Mileage").fill("30000");
  });
  await create(page, "Other Asset", "My painting", 400);
  await create(page, "Credit Card", "My card", 500, async (form) => {
    await form.getByLabel("Available credit").fill("1000");
    await form.getByLabel("APR").fill("15.25");
    await form.getByLabel("Annual fee").fill("100");
  });
  await create(page, "Loan", "My loan", 600, async (form) => {
    await form.locator("input[name='account[accountable_attributes][initial_balance]']").fill("1000");
    await form.getByLabel("Interest rate").fill("5.25");
    await form.getByLabel("Rate type").selectOption("fixed");
    await form.getByLabel("Term (months)").fill("360");
  });
  await create(page, "Other Liability", "My debt", 50);

  // Property has its own three steps.
  await page.goto("/accounts/new");
  await page.getByRole("link", { name: "Property", exact: true }).click();
  await dialog(page).getByLabel(/^Name/).fill("My house");
  await dialog(page).getByLabel(/Property type/).selectOption({ label: "Single Family Home" });
  await dialog(page).getByLabel(/Year Built/).fill("2005");
  await dialog(page).getByLabel(/^Area \(/).fill("2250");
  await dialog(page).getByRole("button", { name: "Next" }).click();
  await dialog(page).locator("input[name='account[balance]']").fill("500000");
  await dialog(page).getByRole("button", { name: "Next" }).click();
  await dialog(page).getByLabel("Address Line 1").fill("123 Main St");
  await dialog(page).getByLabel("City").fill("San Francisco");
  await dialog(page).getByLabel("Country").fill("US");
  await dialog(page).getByRole("button", { name: "Save" }).click();
  await expect(page.getByRole("heading", { name: "My house" })).toBeVisible();

  // 1000.99 + 2000 + 3000 + 400 + 500000 - 500 - 1000 - 50
  // The loan counts for its original 1000: the app does not use the current balance of 600.
  await expect(async () => {
    await page.goto("/");
    await expect(page.locator("main")).toContainText("$504,850.99", { timeout: 1000 });
  }).toPass({ timeout: JOBS });
});

test("a new balance shows a preview, and the chart data follows", async ({ page }) => {
  await register(page);
  await create(page, "Cash", "Wallet", 100);
  await page.getByRole("button", { name: "New", exact: true }).click();
  await page.getByRole("link", { name: "New balance" }).click();
  await dialog(page).getByLabel("Date").fill(day(1));
  await dialog(page).locator("input[name='entry[amount]']").fill("250.75");
  await submit(page);
  await expect(dialog(page)).toContainText("Confirm new balance");
  await expect(dialog(page)).toContainText("$250.75");
  await dialog(page).getByRole("button", { name: "Confirm" }).click();
  await expect(async () => {
    await page.reload();
    await expect(page.locator("main")).toContainText("$250.75", { timeout: 1000 });
  }).toPass({ timeout: JOBS });
});

test("buy, sell, deposit and interest in an investment account", async ({ page }) => {
  await register(page);
  await create(page, "Cash", "Bank", 5000);
  await create(page, "Investment", "Broker", 10000);
  const url = page.url().split("?")[0];
  const trade = async (type, fill) => {
    await page.goto(`${url}?tab=activity`);
    await page.getByRole("button", { name: "New", exact: true }).click();
    await page.getByRole("link", { name: "New transaction" }).click();
    if (type !== "Buy") {
      await dialog(page).getByLabel(label("Type")).selectOption({ label: type });
      // The form for this type replaces the first one, together with anything already filled in.
      await expect(dialog(page).locator("select[name='model[type]'] option[selected]")).toHaveAttribute("value", type.toLowerCase());
    }
    await fill(dialog(page));
    await dialog(page).getByRole("button", { name: "Add transaction" }).click();
    await expect(page.locator("dialog[open]")).toHaveCount(0);
  };
  const shares = (qty, price) => async (form) => {
    await form.getByLabel("Ticker symbol").fill("ACME");
    await form.getByLabel("Quantity").fill(String(qty));
    await form.locator("input[name='model[price]']").fill(String(price));
  };
  const amount = (value, account) => async (form) => {
    await form.locator("input[name='model[amount]']").fill(String(value));
    if (account) await form.getByLabel(/Transfer account/).selectOption({ label: account });
  };
  await trade("Buy", shares(10, 100));
  await trade("Sell", shares(4, 110));
  await trade("Deposit", amount(500, "Bank"));
  await trade("Interest", amount(12.34));

  await page.goto(`${url}?tab=activity`);
  for (const text of ["Buy 10.0 shares of ACME", "Sell 4.0 shares of ACME", "Transfer from Bank", "Interest payment"]) {
    await expect(page.locator("main")).toContainText(text);
  }
  await expect(async () => {
    await page.goto(`${url}?tab=holdings`);
    await expect(page.locator("main")).toContainText("ACME", { timeout: 1000 });
    await expect(page.locator("main")).toContainText("6", { timeout: 1000 });
  }).toPass({ timeout: JOBS });
});

test("account page: periods, search, linked accounts cannot be edited by hand", async ({ usd: page }) => {
  await page.goto("/accounts");
  await page.getByRole("link", { name: "Chase Premier Checking" }).first().click();
  const chart = page.locator("main [data-controller=time-series-chart]").first();
  const before = await chart.getAttribute("data-time-series-chart-data-value");
  await page.locator("main select[name=period]").selectOption("last_7_days");
  await expect.poll(() => chart.getAttribute("data-time-series-chart-data-value")).not.toBe(before);

  await page.getByPlaceholder("Search entries by name").fill("Museum Berlin");
  await page.getByPlaceholder("Search entries by name").press("Enter");
  await expect(page.locator("main")).toContainText("Museum Berlin");
  await expect(page.locator("main [data-entry-id]")).toHaveCount(1);

  await page.goto("/accounts");
  await page.getByRole("link", { name: "Linked Checking" }).first().click();
  await expect(page.locator("[data-testid=activity-menu]")).toBeVisible();
  await expect(page.locator("[data-testid=activity-menu]").getByRole("button", { name: "New" })).toHaveCount(0);
});

test("turn an account off and on, then delete it", async ({ page }) => {
  await register(page);
  await create(page, "Cash", "Permanent", 10); // the home page cannot be opened when every account is off
  await create(page, "Cash", "Temporary", 77);
  const total = async (text) =>
    expect(async () => {
      await page.goto("/");
      await expect(page.locator("#net-worth-chart")).toContainText(text, { timeout: 1000 });
    }).toPass({ timeout: JOBS });
  await total("$87.00");
  const flip = async () => {
    await page.goto("/accounts");
    const saved = page.waitForResponse((r) => r.url().includes("toggle_active"));
    await page.locator("main turbo-frame[id^=account_]", { hasText: "Temporary" }).locator("label[for$=_active]").click();
    await saved;
  };
  await flip();
  await total("$10.00");
  await expect(page.locator("main")).not.toContainText("$77.00");
  await flip();
  await total("$87.00");

  await page.goto("/accounts");
  await page.locator("main").getByRole("link", { name: "Temporary" }).click();
  await page.locator("[data-testid=account-menu] button").first().click();
  await page.getByRole("button", { name: "Delete account" }).click();
  await confirm(page);
  await expect(async () => {
    await page.goto("/accounts");
    await expect(page.locator("main").getByText("Temporary")).toHaveCount(0, { timeout: 1000 });
  }).toPass({ timeout: JOBS });
});

test("sidebar tabs and hidden sidebars are remembered", async ({ usd: page }) => {
  await page.goto("/");
  const sidebar = page.locator("[data-app-layout-target=leftSidebar]");
  await sidebar.getByRole("button", { name: "Debts" }).click();
  await expect(sidebar.getByText("Credit Cards").first()).toBeVisible();
  await expect(sidebar.getByText("Investments").first()).toBeHidden();
  const saved = page.waitForResponse((r) => r.url().includes("/users/"));
  await page.locator("[data-action='app-layout#toggleLeftSidebar']").click();
  await saved;
  await page.reload();
  await expect(sidebar).toHaveClass(/w-0/);
  const again = page.waitForResponse((r) => r.url().includes("/users/"));
  await page.locator("[data-action='app-layout#toggleLeftSidebar']").click();
  await again;
});
