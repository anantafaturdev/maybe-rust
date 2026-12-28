// The features this install adds to Maybe. All in the household that uses rupiah.
import { addTransaction, confirm, day, dialog, expect, expectMessage, fakes, label, row, submit, test } from "./helpers.mjs";

const openForm = async (page) => {
  await page.goto("/transactions");
  await page.getByRole("link", { name: "New transaction" }).first().click();
  return dialog(page);
};

test("transaction form: amounts as written in Indonesia", async ({ idr: page }) => {
  const form = await openForm(page);
  const amount = form.locator("input[name='entry[amount]']");
  for (const [typed, expected] of [
    ["Rp32.200", "32.200"], ["Rp 1.250.000,50", "1.250.000,50"], ["32,200", "32.200"], ["10,5", "10,5"], ["1.250.000", "1.250.000"], ["Rp. 32.200,-", "32.200"], ["24400", "24.400"],
  ]) {
    await amount.fill(typed);
    await amount.blur();
    await expect(amount, typed).toHaveValue(expected);
  }

  await form.getByLabel("Description").fill("Desimal");
  await form.getByLabel(label("Account")).selectOption({ label: "Bank Utama" });
  await amount.fill("Rp 1.250.000,50");
  await expectMessage(page, "Transaction created", () => form.getByRole("button", { name: "Add expense" }).click());
  await page.goto("/transactions?q[search]=Desimal");
  await expect(row(page, "Desimal")).toContainText(/1[.,]250[.,]000[.,]50/);
});

test("transaction form: date shortcuts, and it stays open when clicking outside", async ({ idr: page }) => {
  const form = await openForm(page);
  const date = form.getByLabel("Date");
  await expect(date).toHaveValue(day());
  for (const [name, daysAgo] of [["Yesterday", 1], ["Today", 0]]) {
    const button = form.getByRole("button", { name });
    await button.click();
    await expect(date).toHaveValue(day(daysAgo));
    await expect(button).toHaveAttribute("aria-pressed", "true");
  }
  await date.fill(day(3));
  await expect(form.getByRole("button", { name: "Today" })).toHaveAttribute("aria-pressed", "false");
  await expect(form.getByText("Pick a date")).toHaveCount(0); // it shows the date
  await page.mouse.click(5, 5);
  await expect(form).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("dialog[open]")).toHaveCount(0);
});

test("search by amount", async ({ idr: page }) => {
  await addTransaction(page, { name: "Persis segini", amount: "87.654", account: "Dompet Digital" });
  for (const search of ["87.654", "87654"]) {
    await page.goto("/transactions?" + new URLSearchParams({ "q[search]": search }));
    await expect(page.locator("[data-entry-id]")).toHaveCount(1);
    await expect(row(page, "Persis segini")).toBeVisible();
  }
});

test("change the order within a day by dragging", async ({ idr: page }) => {
  const url = "/transactions?" + new URLSearchParams({ "q[start_date]": day(2), "q[end_date]": day(2), "q[accounts][]": "Bank Utama" });
  const names = () => page.locator("[data-entry-id] a[href^='/entries/'], [data-entry-id] a[href^='/transactions/']").allInnerTexts();
  await page.goto(url);
  await expect.poll(names).toEqual(["Makan siang tim", "Tiket bioskop", "Kopi pagi", "Parkir"]); // the saved order

  const saved = page.waitForResponse((r) => r.url().includes("/transactions/reorder"));
  await row(page, "Parkir").dragTo(row(page, "Makan siang tim"), { targetPosition: { x: 300, y: 5 } });
  expect((await saved).status()).toBe(200);
  await page.goto(url);
  await expect.poll(names).toEqual(["Parkir", "Makan siang tim", "Tiket bioskop", "Kopi pagi"]);
});

test("compare spending per month", async ({ idr: page }) => {
  await page.goto("/budgets");
  await page.getByRole("link", { name: /Compare/i }).first().click();
  await expect(page.getByRole("heading", { name: "Spending by category, by month" })).toBeVisible();
  await expect(page.locator("thead th")).toHaveCount(9);
  await page.getByRole("link", { name: "Last 3" }).click();
  await expect(page.locator("thead th")).toHaveCount(6);
  await expect(page.locator("thead th").nth(3)).toHaveText("Dec 2026");

  const cells = (await page.locator("tbody tr", { hasText: "Rumah" }).locator("td").allInnerTexts()).map((t) => t.trim());
  const [october, november, , average] = cells.slice(1).map((t) => Number(t.replaceAll(".", "")));
  expect(Math.abs(average - (october + november) / 2)).toBeLessThanOrEqual(1);
  await expect(page.locator("tbody tr", { hasText: "Gaji" })).toHaveCount(0); // income is not spending
});

// Before the other Bitcoin test: the app remembers a price for 5 minutes, and then does not notice the failure.
test("a clear message when a price cannot be fetched", async ({ idr: page }) => {
  await fakes.reset();
  await fakes.fail("prices");
  await page.goto("/cryptos/new");
  await dialog(page).getByLabel("Name").fill("Tanpa harga");
  await dialog(page).getByLabel("Amount (BTC)").fill("1");
  await submit(page);
  await expect(page.getByText("Bitcoin price API returned HTTP 503")).toBeVisible();
  await fakes.reset();
  await page.goto("/accounts");
  await expect(page.getByRole("link", { name: "Tanpa harga" })).toHaveCount(0);
});

test("Bitcoin account from an amount in BTC", async ({ idr: page }) => {
  await page.goto("/accounts/new");
  await page.getByRole("link", { name: "Crypto" }).click();
  await page.getByRole("link", { name: "Enter account balance" }).click();
  await dialog(page).getByLabel("Name").fill("Dompet Bitcoin");
  await dialog(page).getByLabel("Amount (BTC)").fill("0.01250000");
  await submit(page);
  await expect(page.locator("main")).toContainText("Dompet Bitcoin");
  await expect(page.locator("main")).toContainText(/20[.,]000[.,]000/); // 0.0125 × 1.6 billion

  await page.locator("[data-testid=account-menu] button").first().click();
  await page.getByRole("link", { name: "Edit" }).click();
  await dialog(page).getByLabel("Amount (BTC)").fill("0.025");
  await submit(page);
  await expect(page.locator("main")).toContainText(/40[.,]000[.,]000/);
});

test("ETF account from a ticker and shares", async ({ idr: page }) => {
  await page.goto("/accounts/new");
  await page.getByRole("link", { name: "ETF" }).click();
  await page.getByRole("link", { name: "Enter account balance" }).click();
  await dialog(page).getByLabel("Name").fill("ETF Pasar");
  await dialog(page).getByLabel("Ticker").fill("VTI");
  await dialog(page).getByLabel("Shares").fill("2.5");
  await submit(page);
  await expect(page.locator("main")).toContainText("ETF Pasar");
  await expect(page.locator("main")).toContainText(/12[.,]020[.,]000/); // 2.5 × $300.50 × 16,000
});

test("mobile rows show the category and the account", async ({ idr: page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/transactions?q[search]=Ojek");
  const first = page.locator("[data-entry-id]").first();
  await expect(first.getByText("Transportasi").locator("visible=true").first()).toBeVisible();
  await expect(first.getByText("Dompet Digital").locator("visible=true").first()).toBeVisible();
});

test("an imported transaction can be deleted", async ({ idr: page }) => {
  await page.goto("/transactions?q[search]=Belanja daring");
  const before = await page.locator("[data-entry-id]").count();
  const first = page.locator("[data-entry-id]").first();
  const id = await first.getAttribute("data-entry-id");
  await first.locator("input[type=checkbox]").check();
  await page.locator("#entry-selection-bar button[data-bulk-select-scope-param=bulk_delete]").click();
  await expectMessage(page, "1 transaction deleted", () => confirm(page));
  await expect(page.locator(`[data-entry-id="${id}"]`)).toHaveCount(0);
  expect(before).toBeGreaterThan(0);
});

test("help text on the rules page", async ({ idr: page }) => {
  await page.goto("/rules");
  await page.getByText("How rules work").click();
  await expect(page.locator("main")).toContainText("Create one:");
});
