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
    for (const path of ["/", "/transactions", household.budget, "/transactions/new", "/transactions/new?nature=inflow", "/transfers/new", "/bills", "/bills/new"]) {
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
  // With a date, the totals are not limited to this month.
  await page.goto("/transactions?q[search]=&q[start_date]=2000-01-01");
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
  // Only once: later, somebody can already be writing in another field.
  await expect(form.locator("[autofocus]")).toHaveCount(0);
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
  if (await needed.getByRole("link", { name: /SUPARMAN/ }).count() === 0) await needed.getByRole("link", { name: "Skip" }).tap();

  // A category that is given here takes the transaction off the list.
  await needed.getByRole("link", { name: /SUPARMAN/ }).tap();
  const saved = page.waitForResponse((response) => response.request().method() !== "GET" && response.url().includes("/transactions/") && response.ok());
  await dialog(page).getByLabel("Category").selectOption({ label: "Shopping" });
  await saved;
  await dialog(page).getByRole("button", { name: "Close" }).tap();
  await expect(needed).toContainText("Needs category · 1");
  await expect(needed.getByRole("link", { name: /Gaji/ })).toBeVisible();
  await needed.getByRole("link", { name: /See all/ }).tap();
  await expect(page.locator("[data-entry-id]")).toHaveCount(1);
  await expect(row(page, "Gaji")).toBeVisible();
});

test("a category in the cashflow opens its transactions", async ({ phone }) => {
  const page = await phone([360, 660]);
  await page.goto("/");
  const list = page.locator("#cashflow-list");
  await expect(page.locator("#cashflow-sankey-chart svg.icon, #cashflow-sankey-chart [role=link]")).toHaveCount(0);
  await expect(list).toContainText("left of the income");
  const rows = list.getByRole("link");
  // The largest one is the first, and all are large enough for a finger.
  await expect(rows.first()).toContainText("1.200.000");
  for (const box of await rows.evaluateAll((all) => all.map((row) => row.getBoundingClientRect().height))) expect(box).toBeGreaterThanOrEqual(44);
  await rows.filter({ hasText: "Food & Drink" }).tap();
  await expect(page).toHaveURL(/\/transactions\?.*Food/);
  await expect(page.locator("[data-entry-id]")).toHaveCount(3);
  await expect(page.locator("#total-expense")).toHaveText("Rp568.751");
  // The list remembers that filter, but the link to all transactions shows all.
  await page.goto("/");
  await page.locator("#recent-transactions").getByRole("link", { name: /See all/ }).tap();
  await expect(page.locator("[data-entry-id]")).toHaveCount(7);

  // Another period only loads this part again.
  await page.goto("/");
  await page.locator("#cashflow_period").selectOption("last_7_days");
  await expect(page).toHaveURL(/\/$/);
  await list.getByRole("link", { name: /Food & Drink/ }).tap();
  await expect(page).toHaveURL(/\/transactions\?.*Food/);
});

test("on a large screen the cashflow is a chart", async ({ phone }) => {
  const page = await phone([1280, 800]);
  await page.goto("/");
  await expect(page.locator("#cashflow-list")).toBeHidden();
  const category = page.locator("#cashflow-sankey-chart [role=link]").filter({ hasText: "Food & Drink" });
  await category.scrollIntoViewIfNeeded();
  await category.tap();
  await expect(page).toHaveURL(/\/transactions\?.*Food/);
  await expect(page.locator("[data-entry-id]")).toHaveCount(3);

  // Also with a keyboard. What is not a category opens nothing.
  await page.goto("/");
  await expect(page.locator("#cashflow-sankey-chart [role=link]").filter({ hasText: "Surplus" })).toHaveCount(0);
  await category.focus();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/transactions\?.*Food/);

  // Turned to a small screen and back, there is one chart.
  await page.goto("/");
  await page.setViewportSize({ width: 384, height: 710 });
  await expect(page.locator("#cashflow-list")).toBeVisible();
  await page.setViewportSize({ width: 1280, height: 800 });
  await expect(page.locator("#cashflow-sankey-chart [data-controller=sankey-chart] svg")).toHaveCount(1);
});

test("a message is always seen, and only once", async ({ phone }) => {
  const page = await phone();
  const message = page.locator("#notification-tray").getByText("Transaction created");
  const token = async () => (await page.context().cookies()).find((cookie) => cookie.name === "flash");
  const create = (name) => page.evaluate(async (name) => {
    const form = new DOMParser().parseFromString(await (await fetch("/transactions/new")).text(), "text/html").querySelector("form[action^='/transactions']");
    const data = new URLSearchParams(new FormData(form));
    data.set("entry[name]", name);
    data.set("entry[amount]", "1000");
    if (!data.get("entry[account_id]")) data.set("entry[account_id]", form.querySelector("#entry_account_id option[value]:not([value=''])").value);
    await fetch("/transactions", { method: "POST", body: data, redirect: "manual" });
  }, name);

  // What cannot show it leaves it: a chart, data for a script, a part of a page, and a page that nobody sees.
  await page.goto("/transactions?q[search]=");
  await create("Message 1");
  const account = new URL(await page.locator("a[href^='/accounts/']").first().evaluate((link) => link.href)).pathname.split("/").slice(0, 3).join("/");
  await page.evaluate(async (account) => {
    await fetch(`${account}/sparkline`);
    await fetch("/transactions/suggestion?nature=outflow&name=x", { headers: { Accept: "application/json" } });
    await fetch("/transactions/new", { headers: { "Turbo-Frame": "modal" } });
    await (await fetch("/transactions?q[search]=")).text();
  }, account);
  expect(await token()).toBeTruthy();
  await page.goto("/transactions?q[search]=");
  await expect(message).toBeVisible();
  await expect.poll(token).toBeUndefined();

  // A page that loads again because of a change in the background keeps it.
  await page.evaluate(() => {
    globalThis.sameDocument = true;
    document.querySelector("#transaction-list").insertAdjacentHTML("beforeend", "<p id='old'>old</p>");
    Turbo.session.refresh(document.baseURI);
  });
  await expect(page.locator("#old")).toHaveCount(0);
  expect(await page.evaluate(() => globalThis.sameDocument)).toBe(true);
  await expect(message).toBeVisible();
  await expect(message).toHaveCount(1);
  // It leaves by itself, and does not come back, also not with the page that the browser kept.
  await expect(message).toBeHidden();
  await page.goto("/transactions?q[search]=");
  await expect(page.locator("#transaction-list")).toBeVisible();
  await expect(message).toBeHidden();

  // Remove it, because other tests count.
  await page.goto("/transactions?q[search]=Message 1");
  await page.getByRole("button", { name: "Select", exact: true }).tap();
  await row(page, "Message 1").getByRole("link").tap();
  await page.locator("#phone-selection-bar").getByRole("button", { name: "Delete" }).tap();
  await expectMessage(page, "1 transaction deleted", () => confirm(page));
});

test("an account looks like the list of transactions", async ({ phone }) => {
  const page = await phone([360, 660]);
  await page.goto("/transactions?q[search]=");
  await page.getByRole("button", { name: "Open account list" }).tap();
  const list = page.getByTestId("account-sidebar-tabs");
  await list.getByRole("link", { name: /BCA/ }).first().tap();
  await expect(page).toHaveURL(/\/accounts\//);
  await page.goto(page.url(), { waitUntil: "networkidle" });
  const days = page.locator("[id^=entries_][id*=_account_] summary");
  await expect(days.first()).toContainText(/\w{3}, \w{3} \d+/);
  for (const height of await days.evaluateAll((all) => all.map((day) => day.getBoundingClientRect().height))) expect(height).toBeLessThan(44);
  expect(await misfits(page)).toEqual([]);
  // How the balance came about opens below the day.
  await days.first().tap();
  await expect(page.getByText("Final balance").first()).toBeVisible();
  expect(await misfits(page), "an open day").toEqual([]);
});

test("what was deleted comes back with Undo", async ({ phone }) => {
  const page = await phone();
  await page.goto("/transactions?q[search]=PLN");
  await page.getByRole("button", { name: "Select", exact: true }).tap();
  await row(page, "PLN Token").getByRole("link").tap();
  await page.locator("#phone-selection-bar").getByRole("button", { name: "Delete" }).tap();
  await expectMessage(page, "1 transaction deleted", () => confirm(page));
  await expect(row(page, "PLN Token")).toHaveCount(0);
  await page.locator("#notification-tray").getByRole("button", { name: "Undo" }).tap();
  await expect(page.getByText("1 transaction restored")).toBeVisible();
  await expect(row(page, "PLN Token")).toContainText("-Rp1.200.000");
  await expect(row(page, "PLN Token")).not.toContainText("Uncategorized");
});

test("several are added in a row, and often added ones with a tap", async ({ phone }) => {
  const page = await phone([360, 660]);
  // As from the icon of the app, without a page behind the form.
  await page.goto("/transactions/new");
  const form = dialog(page);
  await expect(form.getByRole("group", { name: "Often added" })).toHaveCount(0);
  for (const amount of ["15000", "16000"]) {
    await expect(form.locator("#entry_amount")).toBeFocused();
    await form.locator("#entry_amount").pressSequentially(amount);
    await form.getByLabel("Description").fill("Nasi Padang");
    await form.getByLabel("Category").selectOption({ label: "Food & Drink" });
    await form.getByLabel(label("Account")).selectOption({ label: "BCA Everyday Card" });
    await form.getByRole("button", { name: "Yesterday" }).tap();
    await form.getByRole("button", { name: "Add another" }).tap();
    await expect(form.getByRole("status")).toHaveText(`Added Nasi Padang, Rp${amount.slice(0, 2)}.000`);
    // The next one is empty, but has the same day and account.
    await expect(form.locator("#entry_amount")).toHaveValue("");
    await expect(form.getByLabel("Description")).toHaveValue("");
    await expect(form.getByRole("button", { name: "Yesterday" })).toHaveAttribute("aria-pressed", "true");
    await expect(form.getByLabel(label("Account")).locator("option:checked")).toHaveText("BCA Everyday Card");
    expect(await misfits(page)).toEqual([]);
  }
  await form.getByLabel(label("Account")).selectOption({ label: "BCA" });
  await form.getByRole("group", { name: "Often added" }).getByRole("button", { name: /Nasi Padang/ }).tap();
  await expect(form.locator("#entry_amount")).toHaveValue("16.000");
  await expect(form.getByLabel("Description")).toHaveValue("Nasi Padang");
  await expect(form.getByLabel("Category").locator("option:checked")).toHaveText("Food & Drink");
  await expect(form.getByLabel(label("Account")).locator("option:checked")).toHaveText("BCA Everyday Card");
  await expectMessage(page, "Transaction created", () => form.getByRole("button", { name: "Add expense" }).tap());

  // Closing it goes home, not to an empty page.
  await page.goto("/transactions/new");
  await form.getByRole("button", { name: "Close" }).tap();
  await expect(page).toHaveURL(/\/$/);
  await expect(page.locator("#month-spending")).toBeVisible();

  await page.goto("/transactions?q[search]=Nasi Padang");
  await expect(page.locator("[data-entry-id]")).toHaveCount(3);
  await page.getByRole("button", { name: "Select", exact: true }).tap();
  await page.getByRole("button", { name: "Select all" }).tap();
  await page.locator("#phone-selection-bar").getByRole("button", { name: "Delete" }).tap();
  await expectMessage(page, "3 transactions deleted", () => confirm(page));
});

test("a transfer starts with two accounts that are never the same", async ({ browser }) => {
  const { context, page } = await own(browser, "light", { width: 360, height: 660 });
  for (const [kind, name] of [["depositories", "Cash"], ["credit_cards", "Card with a rather long name"]]) {
    await page.request.post(`/${kind}`, { form: { "account[name]": name, "account[balance]": 1000, "account[currency]": "IDR", "account[accountable_type]": "" }, maxRedirects: 0 });
  }
  await page.goto("/transfers/new");
  const form = dialog(page);
  const [amount, from, to] = [form.locator("#transfer_amount"), form.getByLabel(label("From")), form.getByLabel(label("To"))];
  const chosen = (select) => select.locator("option:checked");
  for (const text of ["500000", "600000"]) {
    await expect(amount).toBeFocused();
    await amount.pressSequentially(text);
    await from.selectOption({ label: "Cash" });
    await expect(to.locator("option", { hasText: "Cash" })).toBeDisabled();
    await to.selectOption({ label: "Card with a rather long name" });
    await form.getByRole("button", { name: "Yesterday" }).tap();
    await form.getByRole("button", { name: "Add another" }).tap();
    await expect(form.getByRole("status")).toContainText("Added Cash → Card with a rather long name");
    await expect(amount).toHaveValue("");
    await expect(chosen(from)).toHaveText("Cash");
    await expect(to).toHaveValue("");
    await expect(form.getByRole("button", { name: "Yesterday" })).toHaveAttribute("aria-pressed", "true");
    expect(await misfits(page)).toEqual([]);
  }

  await page.goto("/transfers/new");
  await expect(form.getByText("Last used")).toBeVisible();
  await form.getByRole("group", { name: "Often used" }).getByRole("button", { name: /Cash/ }).tap();
  await expect(chosen(to)).toHaveText("Card with a rather long name");
  await expect(amount).toHaveValue("");
  await expect(amount).toBeFocused();
  await form.getByRole("button", { name: "Swap accounts" }).tap();
  await expect(chosen(from)).toHaveText("Card with a rather long name");
  await expect(chosen(to)).toHaveText("Cash");
  // The one that is already at the other side leaves it.
  await from.selectOption({ label: "Cash" });
  await expect(to).toHaveValue("");

  // Deleting one takes both halves, and Undo brings them back.
  const rows = page.locator("[data-entry-id]");
  const open = async () => {
    await page.goto("/transactions?q[search]=Card with");
    await expect(rows).toHaveCount(2);
    await rows.first().getByRole("link", { name: /to Card with/ }).tap();
    await expect(dialog(page).getByRole("button", { name: "Delete", exact: true })).toBeVisible();
  };
  await open();
  expect(await misfits(page)).toEqual([]);
  await dialog(page).getByRole("button", { name: "Delete", exact: true }).tap();
  await expectMessage(page, "Transfer deleted", () => confirm(page));
  await expect(rows).toHaveCount(1);
  await page.locator("#notification-tray").getByRole("button", { name: "Undo" }).tap();
  await expect(rows).toHaveCount(2);
  await page.goto("/transactions?q[search]=from Cash");
  await expect(rows).toHaveCount(2);
  await expect(rows.getByText("Uncategorized").filter({ visible: true })).toHaveCount(0);

  // Another amount and day, for both halves.
  await open();
  const field = dialog(page).getByLabel(label("Amount"));
  await expect(field).toHaveValue(/^[56]00\.000$/);
  await field.fill("");
  await field.pressSequentially("750000");
  await expect(field).toHaveValue("750.000");
  await dialog(page).getByLabel(label("Date")).fill(day(3));
  expect(await misfits(page)).toEqual([]);
  await expectMessage(page, "Transfer updated", () => dialog(page).getByRole("button", { name: "Save" }).tap());
  await expect(rows.filter({ hasText: "Rp750.000" })).toHaveCount(1);
  await page.goto("/transactions?q[search]=from Cash");
  await expect(rows.filter({ hasText: "Rp750.000" })).toHaveCount(1);
  await open();
  await dialog(page).getByLabel(label("Amount")).fill("800000");
  await dialog(page).getByRole("button", { name: "Save" }).tap();
  await expect(rows.filter({ hasText: "Rp800.000" })).toHaveCount(1);
  await page.locator("#notification-tray").getByRole("button", { name: "Undo" }).tap();
  await expect(page.getByText("Change undone")).toBeVisible();
  await expect(rows.filter({ hasText: /Rp(750\.000|500\.000|600\.000)/ })).toHaveCount(2);

  // Two that do not belong together stay, each on its own.
  await open();
  await expectMessage(page, "Not a transfer anymore", () => dialog(page).getByRole("button", { name: "Not a transfer" }).tap());
  await page.goto("/transactions?q[search]=from Cash");
  await expect(rows.getByText("Uncategorized").filter({ visible: true })).toHaveCount(1);

  // With the keyboard open.
  await page.setViewportSize({ width: 384, height: 400 });
  await page.goto("/transfers/new");
  await expect(form.getByRole("button", { name: "Add transfer" })).toBeInViewport({ ratio: 1 });
  await expect(amount).toBeInViewport({ ratio: 1 });
  await context.close();
});

test("an amount only takes digits, points and commas", async ({ phone }) => {
  const page = await phone();
  for (const [path, id] of [["/transactions/new", "entry_amount"], ["/transactions/new?nature=inflow", "entry_amount"], ["/transfers/new", "transfer_amount"]]) {
    await page.goto(path);
    const amount = page.locator(`#${id}`);
    await amount.pressSequentially("`fsd-fds ");
    await expect(amount).toHaveValue("");
    await amount.pressSequentially("1a2b5x000");
    await expect(amount).toHaveValue("125.000");
    // In the middle, the caret stays where it was.
    await amount.evaluate((element) => element.setSelectionRange(1, 1));
    await amount.pressSequentially("z9");
    await expect(amount).toHaveValue("1.925.000");
    await amount.fill("");
    await amount.pressSequentially("10,5x0");
    await expect(amount).toHaveValue("10,50");
    const paste = (text) => amount.evaluate((element, text) => {
      element.value = "";
      const clipboardData = new DataTransfer();
      clipboardData.setData("text", text);
      element.dispatchEvent(new ClipboardEvent("paste", { clipboardData, bubbles: true, cancelable: true }));
    }, text);
    await paste("Rp 1.250.000,50");
    await expect(amount).toHaveValue("1.250.000,50");
    await paste("-Rp32.200");
    await expect(amount).toHaveValue("32.200");
  }
});

test("the amount keeps its points while it is sent", async ({ browser }) => {
  const { context, page } = await own(browser);
  await page.request.post("/depositories", { form: { "account[name]": "Cash", "account[balance]": 1000, "account[currency]": "IDR", "account[accountable_type]": "" }, maxRedirects: 0 });
  const form = dialog(page);
  for (const [path, field, button] of [["/transactions/new", "entry", "Add expense"], ["/transactions/new?nature=inflow", "entry", "Add income"], ["/transfers/new", "transfer", "Add transfer"]]) {
    await page.goto(path);
    const amount = form.locator(`#${field}_amount`);
    await amount.pressSequentially("1300000");
    if (field === "entry") {
      await form.getByLabel("Description").fill("Points");
      await form.getByLabel(label("Account")).selectOption({ label: "BCA" });
    } else {
      await form.getByLabel(label("From")).selectOption({ label: "BCA" });
      await form.getByLabel(label("To")).selectOption({ label: "Cash" });
    }
    // Holds the form back, to look at it while it waits.
    let go;
    const wait = new Promise((resolve) => { go = resolve; });
    let sent;
    await page.route(/\/(transactions|transfers)(\?.*)?$/, async (route) => {
      if (route.request().method() === "POST") {
        sent = new URLSearchParams(route.request().postData()).get(`${field}[amount]`);
        await wait;
      }
      await route.continue();
    });
    await form.getByRole("button", { name: button }).tap();
    await expect(form.getByRole("button", { name: "Submitting..." })).toBeVisible();
    await expect.poll(() => sent).toBe("1300000");
    await expect(amount).toHaveValue("1.300.000");
    go();
    await expect(page.locator("dialog[open]")).toHaveCount(0);
    await page.unrouteAll({ behavior: "wait" });
  }
  await page.goto("/transactions?q[search]=");
  await expect(page.locator("[data-entry-id]").filter({ hasText: "Rp1.300.000" })).toHaveCount(3);
  await context.close();
});

// A household for one test, because the others count what was spent.
const own = async (browser, colorScheme = "light", viewport = { width: 360, height: 800 }) => {
  const context = await browser.newContext({ baseURL: process.env.BASE_URL, timezoneId: "Asia/Jakarta", colorScheme, viewport, isMobile: true, hasTouch: true });
  const page = await context.newPage();
  page.on("pageerror", (error) => { throw error; });
  await register(page, { currency: "IDR" });
  await page.goto("/settings/preferences");
  const saved = page.waitForResponse((response) => response.request().method() === "POST");
  await page.getByLabel("Timezone").selectOption("Asia/Jakarta");
  await saved;
  await page.request.post("/categories/bootstrap", { maxRedirects: 0 });
  await page.request.post("/depositories", { form: { "account[name]": "BCA", "account[balance]": 9000000, "account[currency]": "IDR", "account[accountable_type]": "" }, maxRedirects: 0 });
  await page.goto("/transactions/new");
  const option = (id, text) => page.locator(`#${id} option`).filter({ hasText: text }).first().getAttribute("value");
  const account = await option("entry_account_id", "BCA");
  const spend = async (name, amount, date, category) => {
    const form = { "entry[nature]": "outflow", "entry[name]": name, "entry[amount]": amount, "entry[category_id]": category ?? "", "entry[date]": date, "entry[account_id]": account };
    expect((await page.request.post("/transactions", { form, maxRedirects: 0 })).status()).toBe(303);
  };
  return { context, page, option, spend };
};

test("transactions get a category on Home, one after the other", async ({ browser }) => {
  const { context, page, option, spend } = await own(browser);
  const food = await option("entry_category_id", "Food & Drink");
  await spend("Warteg", 20000, day(3), food);
  await spend("Warteg", 25000, day(1));
  await spend("Pembayaran QRIS 000123456789 TOKO SERBA ADA JAYA ABADI", 112500000, day(1));
  await spend("Bensin", 50000, day(1));
  await page.goto("/");
  const card = page.locator("#needs-category");
  const other = card.getByLabel("Other category");
  const names = { Warteg: "Food & Drink", Bensin: "Transportation", Pembayaran: "Shopping" };
  const current = async () => Object.keys(names).find((name) => shown.startsWith(name));
  let shown = "";
  const read = async () => { shown = await card.locator("a[data-turbo-frame=drawer]").innerText(); };
  await expect(card).toContainText("Needs category · 3");
  expect(await misfits(page)).toEqual([]);
  // It is above the numbers, and buttons are large enough for a thumb.
  expect((await card.boundingBox()).y).toBeLessThan((await page.locator("#month-spending").boundingBox()).y);
  for (const button of await card.getByRole("button").all()) expect((await button.boundingBox()).height).toBeGreaterThanOrEqual(36);

  await read();
  const first = await current();
  await card.getByRole("link", { name: "Skip" }).tap();
  await expect(card.locator("a[data-turbo-frame=drawer]")).not.toContainText(first);
  expect(await misfits(page)).toEqual([]);
  for (const left of [2, 1, 0]) {
    await read();
    const name = await current();
    if (name === "Warteg") await card.getByRole("button", { name: "Food & Drink" }).tap();
    else {
      const value = await other.locator("option").filter({ hasText: names[name] }).first().getAttribute("value");
      await other.selectOption(value);
    }
    await expect(card).toContainText(left ? `Needs category · ${left}` : "All done");
    await expect(card.getByRole("status")).toContainText(names[name]);
    expect(await misfits(page)).toEqual([]);
  }
  await card.getByRole("button", { name: "Undo" }).tap();
  await expect(card).toContainText("Needs category · 1");
  // The rest of the page was not loaded again, so it still has the address of Home.
  expect(new URL(page.url()).pathname).toBe("/");
  await context.close();
});

test("a bill is found, paid by its transaction, or marked", async ({ browser }) => {
  const { context, page, option, spend } = await own(browser);
  const home = page.locator("#upcoming-bills");
  await page.goto("/");
  await expect(home).toContainText("Add what you pay every month");
  // Due in four days or a bit more, on a day that every month has.
  let ahead = 4;
  const at = (days, months = 0) => {
    const date = new Date(`${day(-days)}T00:00:00Z`);
    date.setUTCMonth(date.getUTCMonth() - months);
    return date.toISOString().slice(0, 10);
  };
  while (Number(at(ahead).slice(8)) > 28) ahead += 1;
  const rent = await option("entry_category_id", /Rent|Home|Housing/).catch(() => null);
  for (const months of [1, 2, 3]) await spend("KOS BU TINI", 1300000 + months, at(ahead, months), rent);
  await page.goto("/");
  await expect(home).toContainText("You have a payment that seems to repeat every month.");
  await home.getByRole("link", { name: "Have a look" }).tap();
  await expect(page.locator("#bill-suggestion")).toContainText("KOS BU TINI");
  expect(await misfits(page)).toEqual([]);
  await expectMessage(page, "KOS BU TINI is a bill now", () => page.getByRole("button", { name: "Yes, it's a bill" }).tap());
  const open = page.locator("#open-bills");
  await expect(open).toContainText(`in ${ahead} days`);

  // By hand, with a long name and a large amount.
  await page.getByRole("link", { name: "Add bill" }).tap();
  await dialog(page).getByLabel("Name", { exact: false }).first().fill("Asuransi kesehatan keluarga besar tahunan");
  await dialog(page).getByLabel("Amount", { exact: false }).first().fill("112500000");
  await dialog(page).getByLabel("Due every month on day").fill(String(Number(at(ahead).slice(8))));
  await dialog(page).getByLabel("The amount changes").check();
  expect(await misfits(page)).toEqual([]);
  await expectMessage(page, "Bill added", () => dialog(page).getByRole("button", { name: "Save" }).tap());
  expect(await misfits(page)).toEqual([]);
  await page.goto("/");
  await expect(home).toContainText("due in the next 14 days");
  await expect(home).toContainText("±Rp112.500.000");
  expect(await misfits(page)).toEqual([]);

  // One is marked, and the other one gets its transaction.
  await page.goto("/bills");
  const insurance = open.locator("[id^=bill_]").filter({ hasText: "Asuransi" });
  await insurance.getByRole("button").first().tap();
  await expectMessage(page, "No transaction was added", () => page.getByRole("button", { name: "Mark as paid" }).filter({ visible: true }).tap());
  const paid = page.locator("#paid-bills");
  await expect(paid).toContainText("Marked · Undo");
  await spend("KOS BU TINI", 1300000, day(0), rent);
  await page.goto("/bills");
  await expect(paid).toContainText("KOS BU TINI");
  expect(await misfits(page)).toEqual([]);
  await paid.getByRole("button", { name: /is not paid/ }).tap();
  await expect(open.locator("[id^=bill_]").filter({ hasText: "Asuransi" })).toContainText(`in ${ahead} days`);

  await open.locator("[id^=bill_]").filter({ hasText: "Asuransi" }).getByRole("button").first().tap();
  await page.getByRole("link", { name: "Edit" }).filter({ visible: true }).tap();
  await expect(dialog(page).getByLabel("The amount changes")).toBeChecked();
  await dialog(page).getByLabel("Remind me the day before").uncheck();
  await expectMessage(page, "Bill updated", () => dialog(page).getByRole("button", { name: "Save" }).tap());
  await open.locator("[id^=bill_]").filter({ hasText: "Asuransi" }).getByRole("button").first().tap();
  await page.getByRole("button", { name: "Delete" }).filter({ visible: true }).tap();
  await expectMessage(page, "Bill deleted", () => confirm(page));
  await expect(open.locator("[id^=bill_]").filter({ hasText: "Asuransi" })).toHaveCount(0);

  // What is due soon is marked with one tap.
  await page.request.post("/bills", { form: { "bill[name]": "Listrik", "bill[amount]": 250000, "bill[day]": Number(day(0).slice(8)) }, maxRedirects: 0 });
  await page.goto("/bills");
  await expect(open).toContainText("today");
  expect(await misfits(page)).toEqual([]);
  await expectMessage(page, "Listrik is marked as paid", () => page.getByRole("button", { name: "Mark Listrik as paid" }).tap());
  await expect(paid).toContainText("Listrik");
  await context.close();
});

test("the average of the last months becomes the budget", async ({ browser }) => {
  // With its own household, because the other tests count what was spent.
  const context = await browser.newContext({ baseURL: process.env.BASE_URL, viewport: { width: 360, height: 800 }, isMobile: true, hasTouch: true });
  const page = await context.newPage();
  await register(page, { currency: "IDR" });
  await page.request.post("/categories/bootstrap", { maxRedirects: 0 });
  await page.request.post("/depositories", { form: { "account[name]": "BCA", "account[balance]": 9000000, "account[currency]": "IDR", "account[accountable_type]": "" }, maxRedirects: 0 });
  await page.goto("/transactions/new");
  const parent = await page.locator("#entry_category_id option").filter({ hasText: "Food & Drink" }).first().getAttribute("value");
  await page.request.post("/categories", { form: { "category[name]": "Makan siang di kantor", "category[color]": "#eb5429", "category[lucide_icon]": "utensils", "category[classification]": "expense", "category[parent_id]": parent }, maxRedirects: 0 });
  await page.goto("/transactions/new");
  const option = (id, text) => page.locator(`#${id} option`).filter({ hasText: text }).first().getAttribute("value");
  const [account, lunch, food, shopping] = [await option("entry_account_id", "BCA"), await option("entry_category_id", "Makan siang"), await option("entry_category_id", "Food & Drink"), await option("entry_category_id", "Shopping")];
  const today = new Date();
  const lastMonth = new Date(Date.UTC(today.getUTCFullYear(), today.getUTCMonth() - 1, 15)).toISOString().slice(0, 10);
  for (const [name, amount, category] of [["Makan", 1500000, food], ["Nasi", 12500000, lunch], ["Baju", 400000, shopping]]) {
    const form = { "entry[nature]": "outflow", "entry[name]": name, "entry[amount]": amount, "entry[category_id]": category, "entry[date]": lastMonth, "entry[account_id]": account };
    expect((await page.request.post("/transactions", { form, maxRedirects: 0 })).status()).toBe(303);
  }
  await page.goto("/budgets");
  const budget = new URL(page.url()).pathname;
  await page.request.post(budget, { form: { _method: "patch", "budget[budgeted_spending]": 28000000, "budget[expected_income]": 50000000 }, maxRedirects: 0 });
  await page.goto(`${budget}/budget_categories`);
  const field = (name) => page.getByLabel(`Budget for ${name}`, { exact: true });

  // The amounts are in one column, next to the colors of the categories.
  const columns = await page.locator("[id^=form_budget_category_]").evaluateAll((rows) => rows.map((row) => [Math.round(row.querySelector("input[type=number]").getBoundingClientRect().right), row.firstElementChild.getBoundingClientRect().width]));
  expect(new Set(columns.map(String)).size, JSON.stringify(columns)).toBe(1);
  expect(columns[0][1]).toBe(4);

  // With its subcategory.
  await page.getByRole("button", { name: /^Use .* for Food & Drink$/ }).tap();
  await expect(field("Food & Drink")).toHaveValue("14000000");
  await expect(page.locator("#allocation_progress_budget")).toContainText("50% set");
  await expect(field("Shopping")).toHaveValue("0");

  await expectMessage(page, "1 category got its monthly average", () => page.getByRole("button", { name: "Fill empty budgets with the averages" }).tap());
  await expect(field("Shopping")).toHaveValue("400000");
  await expect(field("Food & Drink")).toHaveValue("14000000");
  expect(await misfits(page)).toEqual([]);
  await context.close();
});

test("the keyboard does not cover the sign-in form", async ({ browser }) => {
  const context = await browser.newContext({ baseURL: process.env.BASE_URL, viewport: { width: 360, height: 730 }, isMobile: true, hasTouch: true });
  const page = await context.newPage();
  await page.goto("/sessions/new");
  await expect(page.locator("meta[name=viewport]")).toHaveAttribute("content", /interactive-widget=resizes-content/);
  // What a browser does with that when the keyboard opens: the page gets lower.
  await page.getByLabel(label("Email address")).tap();
  await page.setViewportSize({ width: 360, height: 390 });
  await page.getByLabel(label("Email address")).fill("somebody@example.com");
  for (const part of [page.getByLabel(label("Email address")), page.getByLabel(label("Password")), page.getByRole("button", { name: "Log in" })]) {
    await expect(part).toBeInViewport({ ratio: 1 });
  }
  await page.getByLabel(label("Password")).fill("wrong");
  await page.getByRole("button", { name: "Log in" }).tap();
  await expect(page.getByText("Invalid email or password.")).toBeInViewport();
  await expect(page.getByRole("button", { name: "Log in" })).toBeInViewport({ ratio: 1 });
  await context.close();
});
