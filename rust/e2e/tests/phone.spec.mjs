// The pages on phones, in the widths that a Galaxy A33 can have. Makes its own household, so it needs no demo data.
import { confirm, day, dialog, expect, expectMessage, label, register, row, test as base } from "./helpers.mjs";

const SIZES = [[360, 660], [384, 710], [412, 760]];
const ITEMS = [
  ["Kopi Kenangan", "28000", /Food/], ["Grab ke kantor", "31000", /Transport/], ["Transfer ke SUPARMAN QRIS 0021 PEMBAYARAN", "75000", null],
  ["PLN Token", "1200000", /Rent|Home/], ["Superindo belanja mingguan", "512750", /Food/], ["Kopi Tuku", "28000.50", /Food/],
];

// One household for all tests of this file. Filling it through the forms would take minutes.
const test = base.extend({
  household: [async ({ browser }, use) => {
    const context = await browser.newContext({ baseURL: process.env.BASE_URL, timezoneId: "Asia/Jakarta" });
    const page = await context.newPage();
    await register(page, { currency: "IDR" });
    // The dates below are days in Jakarta. Without a time zone the app counts in UTC, which is a day behind until 7 in the morning.
    await page.goto("/settings/preferences");
    const saved = page.waitForResponse((response) => response.request().method() === "POST");
    await page.getByLabel("Timezone").selectOption("Asia/Jakarta");
    await saved;
    await page.goto("/settings/preferences");
    await expect(page.getByLabel("Timezone")).toHaveValue("Asia/Jakarta");
    const post = async (url, form) => {
      const response = await page.request.post(url, { form, maxRedirects: 0 });
      expect(response.status(), url).toBe(303);
    };
    await post("/categories/bootstrap", {});
    for (const [kind, name, balance] of [["depositories", "BCA", 248250000], ["investments", "Reksa Dana", 82000000], ["credit_cards", "BCA Everyday Card", 3450000]]) {
      await post(`/${kind}`, { "account[name]": name, "account[balance]": balance, "account[currency]": "IDR", "account[accountable_type]": "" });
    }
    await page.goto("/transactions/new");
    const options = async (id) => Object.fromEntries(await page.locator(`#${id} option`).evaluateAll((all) => all.map((option) => [option.textContent.trim(), option.value])));
    const [accounts, categories] = [await options("entry_account_id"), await options("entry_category_id")];
    const add = (name, amount, category, daysAgo, nature = "outflow", account = "BCA Everyday Card") =>
      post("/transactions", { "entry[nature]": nature, "entry[name]": name, "entry[amount]": amount, "entry[category_id]": category, "entry[date]": day(daysAgo), "entry[account_id]": accounts[account] });
    for (const [place, [name, amount, category]] of ITEMS.entries()) {
      const found = category && Object.keys(categories).find((key) => category.test(key));
      await add(name, amount, found ? categories[found] : "", Math.floor(place / 2));
    }
    await add("Gaji", "117500000", "", 1, "inflow", "BCA");
    await page.goto("/budgets");
    const budget = new URL(page.url()).pathname;
    await post(budget, { _method: "patch", "budget[budgeted_spending]": 6000000, "budget[expected_income]": 117500000 });
    await use({ state: await context.storageState(), budget });
    await context.close();
  }, { scope: "worker", timeout: 120_000 }],
  phone: async ({ browser, household }, use) => {
    const contexts = [];
    await use(async ([width, height] = SIZES[1]) => {
      const context = await browser.newContext({ storageState: household.state, baseURL: process.env.BASE_URL, timezoneId: "Asia/Jakarta", viewport: { width, height }, isMobile: true, hasTouch: true });
      contexts.push(context);
      const page = await context.newPage();
      page.on("pageerror", (error) => { throw error; });
      return page;
    });
    for (const context of contexts) await context.close();
  },
});

// What is wider than the screen, needs scrolling to the side, or is cut off although it is a number.
const misfits = (page) => page.evaluate(() => {
  const found = [];
  const name = (element) => `${element.tagName} "${element.textContent.trim().replace(/\s+/g, " ").slice(0, 40)}"`;
  if (document.documentElement.scrollWidth > innerWidth) found.push(`page: ${document.documentElement.scrollWidth}`);
  const root = document.querySelector("dialog[open]") ?? document.body;
  for (const element of root.querySelectorAll("*")) {
    const box = element.getBoundingClientRect();
    if (!box.width || !box.height || element.closest("svg, .sr-only") || element.closest("[inert]")) continue;
    const style = getComputedStyle(element);
    if (style.visibility === "hidden") continue;
    if (box.right > innerWidth + 1 || box.left < -1) found.push(`outside: ${name(element)}`);
    if (element.scrollWidth > element.clientWidth + 1 && ["auto", "scroll"].includes(style.overflowX)) found.push(`scrolls: ${name(element)}`);
    if (element.childElementCount === 0 && /Rp[\d.]/.test(element.textContent)) {
      // A number must be on one line and not lie on top of something else in its row.
      if (box.height > 1.9 * Number.parseFloat(style.lineHeight)) found.push(`two lines: ${name(element)}`);
      const cut = element.scrollWidth > element.clientWidth + 1 && style.overflowX === "hidden";
      if (cut) found.push(`cut off: ${name(element)}`);
    }
  }
  return found;
});

for (const size of SIZES) {
  test(`everything fits at ${size[0]} pixels`, async ({ phone, household }) => {
    const page = await phone(size);
    for (const path of ["/", "/transactions", household.budget, "/transactions/new", "/transactions/new?nature=inflow", "/transfers/new"]) {
      await page.goto(path, { waitUntil: "networkidle" });
      expect(await misfits(page), path).toEqual([]);
    }
    // In another month there is one more button.
    await page.goto(household.budget);
    await page.getByRole("link", { name: "Previous month" }).click();
    await expect(page.getByRole("link", { name: "Today" })).toBeVisible();
    expect(await misfits(page), "last month").toEqual([]);
    // The amounts of accounts are visible without scrolling to the side.
    await page.goto("/");
    await page.locator("#balance-sheet summary").first().click();
    await expect(page.locator("#balance-sheet").getByText("Rp248.250.000").or(page.locator("#balance-sheet").getByText("Rp365.750.000")).first()).toBeInViewport({ ratio: 1 });
    expect(await misfits(page), "open accounts").toEqual([]);
  });
}

test("whole rupiah have no cents, others keep them", async ({ phone }) => {
  const page = await phone();
  await page.goto("/transactions?q[search]=Kopi");
  await expect(row(page, "Kopi Kenangan")).toContainText(/-Rp28\.000\s*$/);
  await expect(row(page, "Kopi Tuku")).toContainText("-Rp28.000,50");
});

test("search while typing, without losing the keyboard", async ({ phone }) => {
  const page = await phone();
  await page.goto("/transactions?q[search]=");
  const field = page.getByLabel("Search transactions");
  await field.tap();
  await field.evaluate((element) => { element.isSame = true; });
  await field.pressSequentially("kopi", { delay: 60 });
  await expect(page.locator("[data-entry-id]")).toHaveCount(2);
  await expect(page.locator("#transaction-count")).toHaveText("2");
  await expect(page.locator("#total-expense")).toHaveText("Rp56.001");
  await field.pressSequentially(" ken", { delay: 60 });
  await expect(page.locator("[data-entry-id]")).toHaveCount(1);
  await expect(field).toBeFocused();
  await expect(field).toHaveValue("kopi ken");
  expect(await field.evaluate((element) => element.isSame), "the field was not replaced").toBe(true);

  // A row that came with the results works, and so does going back to them.
  await expect(page).toHaveURL(/kopi(\+|%20)ken/);
  await page.getByRole("link", { name: "Home" }).last().tap();
  await expect(page.getByRole("heading", { name: /Welcome back/ })).toBeVisible();
  await page.goBack();
  await expect(page.locator("[data-entry-id]")).toHaveCount(1);
  await page.reload();
  await expect(page.locator("[data-entry-id]")).toHaveCount(1);
  await field.fill("");
  await expect(page.locator("[data-entry-id]")).toHaveCount(7);
  // Android keyboards say this about every letter.
  await field.evaluate((element) => {
    element.value = "gaji";
    element.dispatchEvent(new InputEvent("input", { bubbles: true, isComposing: true }));
  });
  await expect(page.locator("[data-entry-id]")).toHaveCount(1);
  await field.fill("zzz");
  await field.press("Enter");
  await expect(page.getByText("No entries found")).toBeVisible();
  await expect(field).not.toBeFocused(); // closes the keyboard
});

test("select, add up, and leave", async ({ phone }) => {
  const page = await phone();
  await page.goto("/transactions?q[search]=");
  const bar = page.locator("#phone-selection-bar");
  await expect(page.locator("[data-entry-id] input[type=checkbox]:visible")).toHaveCount(0);
  await page.getByRole("button", { name: "Select", exact: true }).tap();
  await expect(page.locator("[data-entry-id] input[type=checkbox]:visible")).toHaveCount(7);
  await expect(bar.locator("[inert]")).toHaveCount(1);

  // Anywhere on a row, also on its name, which otherwise opens the transaction.
  await row(page, "Kopi Kenangan").getByRole("link").tap();
  await row(page, "Kopi Tuku").getByText("BCA Everyday Card").locator("visible=true").tap();
  await expect(page.locator("dialog[open]")).toHaveCount(0);
  await expect(page.getByRole("heading", { name: "2 selected" })).toBeVisible();
  await expect(bar).toContainText("-Rp56.000,50");
  await row(page, "Kopi Tuku").locator("input").tap();
  await expect(bar).toContainText("-Rp28.000");

  await page.getByRole("button", { name: "Select all" }).tap();
  await expect(page.getByRole("heading", { name: "7 selected" })).toBeVisible();
  expect(await misfits(page)).toEqual([]);
  await page.getByRole("button", { name: "Select none" }).tap();
  await expect(page.getByRole("heading", { name: "0 selected" })).toBeVisible();
  await page.getByRole("button", { name: "Done" }).tap();
  await expect(bar).toBeHidden();
  await row(page, "Kopi Kenangan").getByRole("link").tap();
  await expect(dialog(page)).toContainText("Rp28.000");
});

test("add from any page, with the last account and a suggested category", async ({ phone }) => {
  const page = await phone();
  await page.goto("/");
  await page.getByRole("link", { name: "New transaction" }).tap();
  const form = dialog(page);
  const amount = form.locator("#entry_amount");
  await expect(amount).toBeFocused();
  await amount.pressSequentially("1250000", { delay: 30 });
  await expect(amount).toHaveValue("1.250.000");
  await amount.press("Backspace");
  await expect(amount).toHaveValue("125.000");
  // In the middle, the caret stays where it was.
  await amount.evaluate((element) => element.setSelectionRange(1, 1));
  await amount.pressSequentially("9");
  await expect(amount).toHaveValue("1.925.000");
  await amount.fill("28.000");

  await expect(form.getByLabel(label("Account")).locator("option:checked")).toHaveText("BCA"); // the last one was the salary
  await expect(form.getByText("Last used")).toBeVisible();
  await form.getByLabel("Description").fill("kopi kenangan");
  await expect(form.getByLabel("Category").locator("option:checked")).toHaveText(/Food/);
  await expect(form.getByText("Suggested")).toBeVisible();
  await form.getByLabel("Description").fill("Something new");
  await expect(form.getByLabel("Category")).toHaveValue("");
  await expect(form.getByText("Suggested")).toBeHidden();
  // Whoever chose a category keeps it.
  await form.getByLabel("Category").selectOption({ index: 2 });
  const chosen = await form.getByLabel("Category").inputValue();
  await form.getByLabel("Description").fill("Kopi Kenangan");
  await page.waitForTimeout(600);
  await expect(form.getByLabel("Category")).toHaveValue(chosen);
  await form.getByLabel("Description").fill("From the phone");
  await form.getByLabel(label("Account")).selectOption({ label: "BCA Everyday Card" });
  await form.getByRole("button", { name: "Yesterday" }).tap();
  await expectMessage(page, "Transaction created", () => form.getByRole("button", { name: "Add expense" }).tap());

  await page.goto("/transactions/new");
  await expect(form.getByLabel(label("Account")).locator("option:checked")).toHaveText("BCA Everyday Card");
  await page.goto("/transactions?q[search]=From the phone");
  await expect(row(page, "From the phone")).toContainText("-Rp28.000");

  await page.getByRole("button", { name: "Select", exact: true }).tap();
  await row(page, "From the phone").getByRole("link").tap();
  await page.locator("#phone-selection-bar").getByRole("button", { name: "Delete" }).tap();
  await expectMessage(page, "1 transaction deleted", () => confirm(page));
});

test("the new form stays above the keyboard", async ({ phone }) => {
  // With the keyboard open, a Galaxy A33 has about this much left.
  const page = await phone([384, 400]);
  await page.goto("/transactions/new");
  const button = dialog(page).getByRole("button", { name: "Add expense" });
  await expect(button).toBeInViewport({ ratio: 1 });
  await expect(dialog(page).locator("#entry_amount")).toBeInViewport({ ratio: 1 });
  await dialog(page).getByText("Add a note").tap();
  await dialog(page).getByLabel("Notes").fill("note");
  await expect(button).toBeInViewport({ ratio: 1 });
});

test("the account list opens over the page, and is in it only once", async ({ phone }) => {
  const page = await phone();
  await page.goto("/transactions?q[search]=");
  const list = page.getByTestId("account-sidebar-tabs");
  await expect(list).toHaveCount(1);
  await expect(list).toBeHidden();
  await page.getByRole("button", { name: "Open account list" }).tap();
  await expect(list).toBeVisible();
  expect(await misfits(page)).toEqual([]);
  await page.getByRole("button", { name: "Close account list" }).tap();
  await expect(list).toBeHidden();
  await page.getByRole("button", { name: "Open account list" }).tap();
  await list.locator("summary:visible").first().tap();
  await list.getByRole("link", { name: /BCA/ }).first().tap();
  await expect(page).toHaveURL(/\/accounts\//);
  await expect(list).toBeHidden();
});

test("pages load few files, and charts only where there are some", async ({ phone }) => {
  const page = await phone();
  const scripts = [];
  page.on("request", (request) => request.url().endsWith(".js") && scripts.push(new URL(request.url()).pathname));
  await page.goto("/transactions?q[search]=", { waitUntil: "networkidle" });
  expect(scripts.length).toBeLessThanOrEqual(2);
  expect(scripts.filter((path) => path.includes("charts"))).toEqual([]);
  // The next page has charts, also when Turbo loads it.
  await page.getByRole("link", { name: "Home" }).last().tap();
  await expect(page.locator("#netWorthChart svg")).toBeVisible();
  expect(scripts.filter((path) => path.includes("charts"))).toHaveLength(1);

  // Every icon that a page names is in the file with the icons.
  await page.goto("/transactions?q[search]=", { waitUntil: "networkidle" });
  const missing = await page.evaluate(async () => {
    const wanted = [...document.querySelectorAll("svg.icon use")].map((use) => use.getAttribute("href").split("#"));
    const text = await (await fetch(wanted[0][0])).text();
    const file = new DOMParser().parseFromString(text, "image/svg+xml");
    return wanted.map(([, name]) => name).filter((name) => !file.getElementById(name));
  });
  expect(missing).toEqual([]);
});

test("Home shows the month, and what needs a category", async ({ phone }) => {
  const page = await phone();
  await page.goto("/");
  await expect(page.locator("#month-spending")).toContainText(/Rp[\d.]+/);
  await expect(page.locator("#month-budget")).toContainText("of Rp6.000.000");
  await expect(page.locator("#recent-transactions a[data-turbo-frame=drawer]")).toHaveCount(5);
  const needed = page.locator("#needs-category");
  await expect(needed).toContainText("Needs category · 2");
  await expect(needed.getByRole("link", { name: /SUPARMAN/ })).toBeVisible();

  // A category that is given here takes the transaction off the list.
  await needed.getByRole("link", { name: /SUPARMAN/ }).tap();
  const saved = page.waitForResponse((response) => response.request().method() !== "GET" && response.url().includes("/transactions/") && response.ok());
  await dialog(page).getByLabel("Category").selectOption({ label: "Shopping" });
  await saved;
  await dialog(page).getByRole("button", { name: "Close" }).tap();
  await expect(needed).toContainText("Needs category · 1");
  await needed.getByRole("link", { name: /See all/ }).tap();
  await expect(page.locator("[data-entry-id]")).toHaveCount(1);
  await expect(row(page, "Gaji")).toBeVisible();
});

test("a category in the cashflow opens its transactions", async ({ phone }) => {
  const page = await phone([360, 660]);
  await page.goto("/");
  const category = page.locator("#cashflow-sankey-chart [role=link]").filter({ hasText: "Food & Drink" });
  await category.scrollIntoViewIfNeeded();
  await category.tap();
  await expect(page).toHaveURL(/\/transactions\?.*Food/);
  await expect(page.locator("[data-entry-id]")).toHaveCount(3);
  await expect(page.locator("#total-expense")).toHaveText("Rp568.751");

  // Also with a keyboard. What is not a category opens nothing.
  await page.goto("/");
  await expect(page.locator("#cashflow-sankey-chart [role=link]").filter({ hasText: "Surplus" })).toHaveCount(0);
  await category.focus();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/transactions\?.*Food/);
  // The list remembers that filter, but the link to all transactions shows all.
  await page.goto("/");
  await page.locator("#recent-transactions").getByRole("link", { name: /See all/ }).tap();
  await expect(page.locator("[data-entry-id]")).toHaveCount(7);
});
