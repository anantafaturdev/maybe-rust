import { SMALL_ACCOUNT, addAccount, addTransaction, confirm, day, dialog, expect, expectMessage, label, register, row, test } from "./helpers.mjs";

const find = (page, query) => page.goto("/transactions?" + new URLSearchParams(query));
const rows = (page) => page.locator("[data-entry-id]");
const CASH = "Chase Premier Checking";

test("add income, edit every detail, then delete it", async ({ usd: page }) => {
  await addTransaction(page, { name: "Freelance work", amount: 1500, account: SMALL_ACCOUNT, income: true, date: day(1) });
  await find(page, { "q[search]": "Freelance work" });
  // This install's form always writes rupiah, in every household.
  await expect(row(page, "Freelance work")).toContainText("Rp1.500");

  await page.getByRole("link", { name: "Freelance work" }).click();
  const saved = () => page.waitForResponse((r) => r.request().method() !== "GET" && r.url().includes("/transactions/") && r.ok());
  const change = async (action) => {
    const response = saved();
    await action();
    await response;
  };
  const drawer = dialog(page);
  await change(async () => {
    await drawer.getByLabel("Name").fill("Consulting");
    await drawer.getByLabel("Name").blur();
  });
  await change(async () => {
    await drawer.locator("input[name='entry[amount]']").fill("1600.5");
    await drawer.locator("input[name='entry[amount]']").blur();
  });
  await drawer.getByText("Details", { exact: true }).click();
  await change(() => drawer.getByLabel("Merchant").selectOption({ label: "Book Barn" }));
  await change(async () => {
    await drawer.getByLabel("Notes").fill("Paid in cash");
    await drawer.getByLabel("Notes").blur();
  });

  await find(page, { "q[search]": "Consulting" });
  await expect(row(page, "Consulting")).toContainText("Rp1.600,50");
  await page.getByRole("link", { name: "Consulting" }).click();
  await drawer.getByText("Details", { exact: true }).click();
  await expect(drawer.getByLabel("Notes")).toHaveValue("Paid in cash");
  await expect(drawer.getByLabel("Merchant").locator("option:checked")).toHaveText("Book Barn");

  await drawer.getByText("Settings", { exact: true }).click();
  await drawer.getByRole("button", { name: "Delete" }).click();
  await confirm(page);
  await expect(page.locator("dialog[open]")).toHaveCount(0);
  await find(page, { "q[search]": "Consulting" });
  await expect(page.getByText("No entries found")).toBeVisible();
});

test("filters: combine, remove one, remembered on the next visit", async ({ usd: page }) => {
  // With a date, the totals are not limited to this month.
  await page.goto("/transactions?q[start_date]=2000-01-01");
  await page.locator("#transaction-filters-button").click();
  const menu = page.locator("#transaction-filters-menu");
  await menu.getByRole("button", { name: "Account" }).click();
  await menu.getByLabel(CASH).check();
  await menu.getByRole("button", { name: "Category" }).click();
  await menu.getByLabel("Travel", { exact: true }).check();
  await menu.getByRole("button", { name: "Apply" }).click();
  const chips = page.locator("#transaction-search-filters");
  await expect(chips).toContainText(CASH);
  await expect(chips).toContainText("Travel");
  const both = await page.locator("#total-transactions").innerText();

  await page.goto("/");
  await page.goto("/transactions");
  await expect(chips).toContainText("Travel"); // remembered

  await chips.locator("li", { hasText: "Travel" }).getByRole("button").click();
  await expect(chips).not.toContainText("Travel");
  await expect(page.locator("#total-transactions")).not.toHaveText(both);
});

test("filter on date, type, amount and merchant", async ({ usd: page }) => {
  const count = async (query) => {
    // With a date, the totals are not limited to this month.
    await find(page, { "q[start_date]": "2000-01-01", ...query });
    return Number((await page.locator("#total-transactions").innerText()).replaceAll(",", ""));
  };
  const all = await count({ "q[start_date]": "2000-01-01" });
  const parts = [];
  for (const type of ["income", "expense", "transfer"]) parts.push(await count({ "q[types][]": type }));
  // A transaction of zero is both income and an expense.
  const zero = await count({ "q[amount]": "0", "q[amount_operator]": "equal" });
  expect(parts.reduce((a, b) => a + b)).toBe(all + zero);
  expect(await count({ "q[amount]": "9.99", "q[amount_operator]": "equal" })).toBeGreaterThan(0);
  expect(await count({ "q[merchants][]": "Book Barn" })).toBeGreaterThan(0);
  expect(await count({ "q[search]": "Café Zoë" })).toBe(1);
  await expect(row(page, "Café Zoë ☕ 100% _organic_")).toBeVisible();
  expect(await count({ "q[categories][]": "Uncategorized" })).toBeGreaterThan(0);
});

test("select a page, a day and one row, and edit many at once", async ({ usd: page }) => {
  for (const n of [1, 2, 3]) await addTransaction(page, { name: `Bulk item ${n}`, amount: n * 10, account: SMALL_ACCOUNT, date: day(n === 3 ? 2 : 1) });
  await find(page, { "q[search]": "Bulk item" });
  const bar = page.locator("#entry-selection-bar");
  await page.locator("#selection_entry:visible").check();
  await expect(bar).toContainText("3 transactions selected");
  await page.locator(`#selection_entry_${day(1)}`).uncheck();
  await expect(bar).toContainText("1 transaction selected");
  await row(page, "Bulk item 1").locator("input[type=checkbox]").check();
  await expect(bar).toContainText("2 transactions selected");

  await bar.getByTitle("Edit").click();
  await dialog(page).getByLabel("Category").selectOption({ label: "Travel" });
  await dialog(page).getByLabel("Notes").fill("Changed together");
  await expectMessage(page, "2 transactions updated", () => dialog(page).getByRole("button", { name: "Save" }).click());
  await find(page, { "q[search]": "Bulk item", "q[categories][]": "Travel" });
  await expect(rows(page)).toHaveCount(2);

  await find(page, { "q[search]": "Bulk item" });
  await page.locator("#selection_entry:visible").check();
  await bar.locator("button[data-bulk-select-scope-param=bulk_delete]").click();
  await expectMessage(page, "3 transactions deleted", () => confirm(page));
});

test("change the category from the list, and the offer to make a rule", async ({ usd: page }) => {
  for (const n of [1, 2]) await addTransaction(page, { name: "Repeated shop", amount: n, account: SMALL_ACCOUNT, date: day(n) });
  await find(page, { "q[search]": "Repeated shop" });
  await rows(page).first().locator("button:visible").first().click();
  await page.getByRole("button", { name: "Entertainment", exact: true }).click();
  await expect(rows(page).first()).toContainText("Entertainment");
  // Only offered for a category that no rule uses yet, which rules out Travel.
  await expect(page.locator("#notification-tray")).toContainText("You can create a rule");
});

test.describe("transfers", () => {
  // Matching replaces the category menu of the row with a label, and the menu's script does not expect that.
  test.use({ knownError: /^Missing target element "(button|content)" for "DS--menu" controller$/ });

  test("create a transfer, reject a match, match by hand", async ({ page }) => {
    await register(page, { currency: "IDR" });
    for (const name of ["From here", "To there"]) await addAccount(page, "depositories", name, 1_000_000);
    await page.goto("/transactions");
    await page.getByRole("link", { name: "New transaction" }).first().click();
    await dialog(page).getByRole("link", { name: "Transfer" }).click();
    await dialog(page).getByLabel(label("From")).selectOption({ label: "From here" });
    await dialog(page).getByLabel(label("To")).selectOption({ label: "To there" });
    await dialog(page).getByLabel("Amount").fill("50000");
    await dialog(page).getByRole("button", { name: "Add transfer" }).click();
    await expect(row(page, "Transfer to To there")).toBeVisible();
    await expect(row(page, "Transfer from From here")).toHaveCount(0); // a transfer is one row in this list

    await page.getByRole("link", { name: "Transfer to To there" }).click();
    await dialog(page).getByText("Settings", { exact: true }).click();
    await dialog(page).getByRole("button", { name: "Delete", exact: true }).click();
    await expectMessage(page, "Transfer deleted", () => confirm(page));
    await expect(row(page, "Transfer to To there")).toHaveCount(0);
    await page.locator("#notification-tray").getByRole("button", { name: "Undo" }).click();
    await expect(row(page, "Transfer to To there")).toBeVisible();

    await page.getByRole("link", { name: "Transfer to To there" }).click();
    await dialog(page).getByText("Settings", { exact: true }).click();
    await expectMessage(page, "Not a transfer anymore", () => dialog(page).getByRole("button", { name: "Not a transfer" }).click());

    // Both transactions are still there, and can be matched again.
    await page.goto("/transactions");
    await expect(row(page, "Transfer to To there")).toBeVisible();
    await expect(row(page, "Transfer from From here")).toBeVisible();
    await page.getByRole("link", { name: "Transfer to To there" }).click();
    await dialog(page).getByText("Settings", { exact: true }).click();
    await dialog(page).getByRole("link", { name: /match/i }).click();
    const match = page.locator("dialog[open]", { hasText: "Match transfer or payment" }); // on top of the drawer
    await expectMessage(page, "Transfer created", () => match.getByRole("button", { name: "Create transfer match" }).click());
  });
});

test("page size and paging", async ({ usd: page }) => {
  // An account without transfers, because the two sides of a transfer share one row.
  const open = (number) => find(page, { "q[accounts][]": "Linked Checking", per_page: 10, page: number });
  await open(1);
  await expect(rows(page)).toHaveCount(10);
  const first = await rows(page).first().getAttribute("data-entry-id");
  await open(2);
  await expect(rows(page)).toHaveCount(10);
  expect(await rows(page).first().getAttribute("data-entry-id")).not.toBe(first);
});
