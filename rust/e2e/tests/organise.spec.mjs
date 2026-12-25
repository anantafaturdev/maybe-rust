import { JOBS, SMALL_ACCOUNT, addTransaction, confirm, day, dialog, expect, register, row, submit, test } from "./helpers.mjs";

const item = (page, name) => page.locator("main div").filter({ hasText: new RegExp(`^\\s*(\\S\\s+)?${name}\\s*`) }).filter({ has: page.locator("[data-controller='DS--menu']") }).last();
const menu = async (page, name, action) => {
  await item(page, name).locator("[data-DS--menu-target=button]").click();
  await page.locator("a:visible, button:visible").filter({ hasText: new RegExp(`^\\s*${action}`) }).last().click();
};

test("categories: add, no duplicates, subcategory, replace on delete", async ({ usd: page }) => {
  await page.goto("/categories");
  const add = async (name, parent) => {
    await page.getByRole("link", { name: "New category" }).first().click();
    await dialog(page).getByLabel("Classification").selectOption("expense");
    await dialog(page).getByLabel("Name").fill(name);
    if (parent) await dialog(page).getByLabel(/Parent category/).selectOption({ label: parent });
    await submit(page);
  };
  await add("Hobbies");
  await expect(page.locator("main")).toContainText("Hobbies");
  await add("Hobbies");
  await expect(dialog(page)).toContainText("Name has already been taken");
  await page.goto("/categories");
  await add("Chess", "Hobbies");
  await expect(page.locator("main")).toContainText("Chess");

  await addTransaction(page, { name: "Chess board", amount: 40, account: SMALL_ACCOUNT, category: "Chess", date: day(1) });
  await page.goto("/categories");
  await menu(page, "Chess", "Delete");
  await dialog(page).locator("select").selectOption({ label: "Travel" });
  await dialog(page).getByRole("button", { name: "and assign new category" }).click();
  await expect(page.locator("main")).not.toContainText("Chess");
  await page.goto("/transactions?q[search]=Chess board");
  await expect(row(page, "Chess board")).toContainText("Travel");
});

test("tags: add, rename, replace on delete", async ({ usd: page }) => {
  await page.goto("/tags");
  await page.getByRole("link", { name: "New tag" }).first().click();
  await dialog(page).locator("input[name='tag[name]']").fill("Gift");
  await submit(page);
  await expect(page.locator("main")).toContainText("Gift");
  await menu(page, "Gift", "Edit");
  await dialog(page).locator("input[name='tag[name]']").fill("Present");
  await submit(page);
  await expect(page.locator("main")).toContainText("Present");

  const tagged = async (tag) => {
    await page.goto("/transactions?" + new URLSearchParams({ "q[tags][]": tag }));
    return Number((await page.locator("#total-transactions").innerText()).replaceAll(",", ""));
  };
  const before = await tagged("Reimbursable");
  expect(before).toBeGreaterThan(0);
  await page.goto("/tags");
  await menu(page, "Reimbursable", "Delete");
  await dialog(page).locator("select").selectOption({ label: "Present" });
  await dialog(page).getByRole("button", { name: "and assign new tag" }).click();
  await expect(page.locator("main")).not.toContainText("Reimbursable");
  expect(await tagged("Present")).toBe(before);
});

test("merchants: add, rename, delete", async ({ usd: page }) => {
  await page.goto("/family_merchants");
  await page.getByRole("link", { name: "New merchant" }).click();
  await dialog(page).locator("input[name='family_merchant[name]']").fill("Tea House");
  await submit(page);
  await expect(page.locator("main")).toContainText("Tea House");
  await menu(page, "Tea House", "Edit");
  await dialog(page).locator("input[name='family_merchant[name]']").fill("Coffee House");
  await submit(page);
  await expect(page.locator("main")).toContainText("Coffee House");
  await menu(page, "Coffee House", "Delete");
  await confirm(page);
  await expect(page.locator("main")).not.toContainText("Coffee House");
});

test("a rule changes existing transactions, and new ones are left to the next sync", async ({ usd: page }) => {
  await addTransaction(page, { name: "Zebra tickets", amount: 12, account: SMALL_ACCOUNT, date: day(1) });
  await page.goto("/rules");
  await page.getByRole("link", { name: "New rule" }).first().click();
  const form = dialog(page);
  await form.getByPlaceholder("Enter a name for this rule").fill("Zebras");
  if ((await form.locator("[data-rules-target=conditionsList] > li").count()) === 0) await form.getByRole("button", { name: "Add condition", exact: true }).click();
  await form.locator("[data-rules-target=conditionsList] input[name$='[value]']").fill("zebra");
  if ((await form.locator("[data-rules-target=actionsList] > li").count()) === 0) await form.getByRole("button", { name: "Add action" }).click();
  await form.locator("[data-rules-target=actionsList] select[name$='[value]']").selectOption({ label: "Travel" });
  await submit(page);
  await expect(dialog(page)).toContainText(/apply this rule to\s+1 transaction/);
  await dialog(page).getByRole("button", { name: "Confirm changes" }).click();
  await expect(page.locator("main")).toContainText("Zebras");
  await expect(async () => {
    await page.goto("/transactions?q[search]=Zebra tickets");
    await expect(row(page, "Zebra tickets")).toContainText("Travel", { timeout: 1000 });
  }).toPass({ timeout: JOBS });
});

test("a monthly budget", async ({ usd: page }) => {
  await page.goto("/budgets/nov-2026/edit");
  await page.locator("input[name='budget[budgeted_spending]']").fill("20000");
  await page.locator("input[name='budget[expected_income]']").fill("25000");
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page).toHaveURL(/budgets\/nov-2026\/budget_categories/);
  const travel = page.locator("[id^=form_budget_category_]").filter({ hasText: "Travel" }).locator("input[type=number]");
  const saved = page.waitForResponse((r) => r.request().method() !== "GET" && r.url().includes("budget_categories"));
  await travel.fill("350");
  await travel.blur();
  await saved;
  await page.goto("/budgets/nov-2026");
  await expect(page.locator("main")).toContainText("$20,000"); // more than its categories, or the app only shows a warning
  await expect(page.locator("main")).toContainText("$25,000");
  await page.reload();
  await page.goto("/budgets/nov-2026/budget_categories");
  await expect(travel).toHaveValue(/^350(\.0+)?$/);
});

test("default categories, and delete all", async ({ page }) => {
  await register(page);
  await page.goto("/categories");
  await page.getByRole("button", { name: /default/i }).click();
  await expect(page.locator("main")).toContainText("Food & Drink");
  await page.locator("main header [data-DS--menu-target=button]").click();
  await page.getByRole("button", { name: "Delete all" }).click();
  await confirm(page);
  await expect(page.locator("main")).not.toContainText("Food & Drink");
});
