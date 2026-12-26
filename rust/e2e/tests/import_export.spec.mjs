import { JOBS, addAccount, confirm, dialog, expect, register, row, test } from "./helpers.mjs";

async function upload(page, kind, csv) {
  await page.goto("/imports/new");
  await page.getByRole("button", { name: kind }).click();
  await page.getByRole("button", { name: "Copy & Paste" }).click();
  await page.locator("textarea[name='import[raw_file_str]']").fill(csv);
  await page.locator("form:visible").getByRole("button", { name: "Upload CSV" }).click();
}

// Goes through the assignment steps and publishes.
async function publish(page, steps, assign = async () => {}) {
  await page.getByRole("button", { name: "Apply configuration" }).click();
  await page.getByRole("link", { name: "Next step" }).click();
  for (const step of steps) {
    await expect(page.getByRole("heading", { name: step })).toBeVisible();
    await assign(step);
    await page.getByRole("link", { name: "Next", exact: true }).click();
  }
  await page.getByRole("button", { name: "Publish import" }).click();
  await expect(async () => {
    await page.reload();
    await expect(page.getByRole("heading", { name: "Import successful" })).toBeVisible({ timeout: 1000 });
  }).toPass({ timeout: JOBS });
}

const columns = async (page, values) => {
  for (const [field, label] of Object.entries(values)) await page.locator(`[name='import[${field}]']:visible`).selectOption({ label });
};
const choose = (page, label) => async (step) => {
  if (!/account/.test(step)) return;
  for (const select of await page.locator("main select:visible, form select:visible").all()) {
    const saved = page.waitForResponse((r) => r.url().includes("/mappings/"));
    await select.selectOption({ label });
    await saved;
  }
};

test("import transactions, then undo", async ({ page }) => {
  await register(page);
  await addAccount(page, "depositories", "Checking");
  await upload(page, "Import transactions", [
    "Date,Amount,Account,Name,Category,Tags,Notes",
    '2026-12-01,"-1,234.56",Checking,Imported rent,Housing,Fixed|Home,"With, comma"',
    "2026-12-02,50,Checking,Imported refund,,,",
  ].join("\n"));
  await columns(page, {
    date_col_label: "Date", date_format: "YYYY-MM-DD", amount_col_label: "Amount", account_col_label: "Account",
    name_col_label: "Name", category_col_label: "Category", tags_col_label: "Tags", notes_col_label: "Notes",
  });
  await publish(page, ["Assign your categories", "Assign your tags", "Assign your accounts"], choose(page, "Checking"));

  await page.goto("/transactions?q[search]=Imported");
  await expect(page.locator("[data-entry-id]")).toHaveCount(2);
  await expect(row(page, "Imported rent")).toContainText("1,234.56");
  await expect(row(page, "Imported rent")).toContainText("Housing");

  await page.goto("/imports");
  await page.locator("[id^=import_] [data-DS--menu-target=button], [id*=_import_] [data-DS--menu-target=button]").first().click();
  await page.getByRole("button", { name: "Revert" }).click();
  await confirm(page);
  await expect(async () => {
    await page.goto("/transactions?q[search]=Imported");
    await expect(page.locator("[data-entry-id]")).toHaveCount(0, { timeout: 1000 });
  }).toPass({ timeout: JOBS });
});

test("a row with a mistake is pointed out and can be fixed", async ({ page }) => {
  await register(page);
  await addAccount(page, "depositories", "Checking");
  await upload(page, "Import transactions", "Date,Amount,Name\n2026-12-01,-10,Good row\nnot a date,-20,Bad row");
  await columns(page, { date_col_label: "Date", date_format: "YYYY-MM-DD", amount_col_label: "Amount", name_col_label: "Name" });
  await page.getByRole("button", { name: "Apply configuration" }).click();
  await expect(page.getByText(/error/i).first()).toBeVisible();
  await expect(page.getByRole("link", { name: "Next step" })).toHaveCount(0);
  const cell = page.locator("input[name='import_row[date]'][value='not a date']");
  const saved = page.waitForResponse((r) => r.url().includes("/rows/"));
  await cell.fill("2026-12-02");
  await cell.blur();
  await saved;
  await page.reload();
  await expect(page.getByRole("link", { name: "Next step" })).toBeVisible();
});

test("import trades", async ({ page }) => {
  await register(page);
  await addAccount(page, "investments", "Broker");
  await upload(page, "Import investments", "date,ticker,qty,price,account\n2026-12-01,ACME,10,12.5,Broker\n2026-12-02,ACME,-4,13,Broker");
  await columns(page, {
    date_col_label: "date", date_format: "YYYY-MM-DD", qty_col_label: "qty", ticker_col_label: "ticker", price_col_label: "price", account_col_label: "account",
  });
  await publish(page, ["Assign your accounts"], choose(page, "Broker"));
  await page.goto("/accounts");
  await page.locator("main").getByRole("link", { name: "Broker" }).click();
  await expect(page.locator("main").getByText("Imported item")).toHaveCount(2);
  await expect(page.locator("main")).toContainText(/Holdings\s*\$78/); // 6 shares left, at the last price of 13
});

test("import accounts", async ({ page }) => {
  await register(page);
  await upload(page, "Import accounts", "type,name,amount\nChecking,Old bank,1500\nCard,Old card,9000");
  await columns(page, { entity_type_col_label: "type", name_col_label: "name", amount_col_label: "amount" });
  await publish(page, ["Assign your account types"], choose(page, "Depository"));
  await page.goto("/accounts");
  await expect(page.locator("main").getByRole("link", { name: "Old bank" })).toBeVisible();
  await expect(page.locator("main").getByRole("link", { name: "Old card" })).toBeVisible();
});

test("import from Mint", async ({ page }) => {
  await register(page);
  await addAccount(page, "depositories", "Checking");
  await upload(page, "Import from Mint", [
    "Date,Amount,Account Name,Description,Category,Labels,Currency,Notes,Transaction Type",
    "12/01/2026,8.55,Checking,Mint coffee,Food,,USD,,debit",
    "12/02/2026,2500.00,Checking,Mint salary,Income,,USD,,credit",
  ].join("\n"));
  await publish(page, ["Assign your categories", "Assign your tags", "Assign your accounts"], choose(page, "Checking"));
  await page.goto("/transactions?q[search]=Mint");
  await expect(row(page, "Mint coffee")).toContainText("-$8.55");
  await expect(row(page, "Mint salary")).toContainText("$2,500.00");
});

test("export everything", async ({ idr: page }) => {
  await page.goto("/settings/profile");
  await page.getByRole("link", { name: "Export data" }).click();
  await dialog(page).getByRole("button", { name: "Export data" }).click();
  await expect(async () => {
    await page.goto("/settings/profile");
    await expect(page.getByRole("link", { name: "Download" }).first()).toBeVisible({ timeout: 2000 });
  }).toPass({ timeout: JOBS });
  const link = await page.getByRole("link", { name: "Download" }).first().getAttribute("href");
  const file = await page.request.get(link);
  expect(file.headers()["content-type"]).toContain("zip");
  const body = (await file.body()).toString("latin1");
  for (const name of ["accounts.csv", "transactions.csv", "trades.csv", "categories.csv", "all.ndjson"]) expect(body).toContain(name);
});
