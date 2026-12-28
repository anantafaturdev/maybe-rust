import { createHmac } from "node:crypto";
import { test as base, expect } from "@playwright/test";

export { expect };

// The reference app's clock is shifted, so the browser's clock is shifted by the same amount.
export const now = () => new Date(Date.now() + Number(process.env.CLOCK_OFFSET ?? 0) * 1000);

// The date in the browser's time zone, as YYYY-MM-DD.
export const day = (daysAgo = 0) => new Date(now().getTime() - daysAgo * 86_400_000).toLocaleDateString("sv-SE", { timeZone: "Asia/Jakarta" });

export const test = base.extend({
  // An error that today's app is known to have, for a test that cannot avoid it: test.use({ knownError: /.../ }).
  knownError: [undefined, { option: true }],
  // Every other page error fails the test.
  page: async ({ page, knownError }, use) => {
    const errors = [];
    page.on("pageerror", (error) => knownError?.test(error.message) || errors.push(error.message));
    await page.clock.install({ time: now() });
    await use(page);
    expect(errors, "errors in the browser").toEqual([]);
  },
  usd: async ({ page }, use) => {
    await signIn(page, "user@maybe.local");
    await expect(page.getByRole("heading", { name: /Welcome back/ })).toBeVisible();
    await use(page);
  },
  idr: async ({ page }, use) => {
    await signIn(page, "idr@maybe.local");
    await expect(page.getByRole("heading", { name: /Welcome back/ })).toBeVisible();
    await use(page);
  },
});

export async function signIn(page, email, password = "password") {
  await page.goto("/sessions/new");
  await page.getByLabel("Email").fill(email);
  await page.getByLabel("Password").fill(password);
  await page.getByRole("button", { name: "Log in" }).click();
}

// The settings pages have no user menu, so this starts at the home page. It waits for the small charts
// that load later: signing out in the middle of that is an error in the browser.
export async function signOut(page) {
  await page.goto("/", { waitUntil: "networkidle" });
  await page.locator("[data-testid=user-menu] button:visible").first().click();
  await page.getByRole("button", { name: "Log out" }).click();
  await expect(page).toHaveURL(/sessions\/new/);
}

export const PASSWORD = "Password1!";

// Signs up a new household and goes through the first-time setup.
export async function register(page, { currency = "USD" } = {}) {
  const email = `new-${Math.random().toString(36).slice(2, 10)}@example.com`;
  await page.goto("/registration/new");
  await page.getByLabel("Email").fill(email);
  await page.getByLabel("Password").fill(PASSWORD);
  await page.getByRole("button", { name: "Create account" }).click();

  await expect(page.getByRole("heading", { name: "Let's set up your account" })).toBeVisible();
  await page.getByLabel("First name").fill("New");
  await page.getByLabel("Last name").fill("Person");
  await page.getByLabel("Household name").fill("New Household");
  await page.getByRole("button", { name: "Continue" }).click();

  await expect(page.getByRole("heading", { name: "Configure your preferences" })).toBeVisible();
  await page.locator("#user_family_attributes_currency").selectOption(currency);
  await page.waitForURL(new RegExp(`currency=${currency}`)).catch(() => {});
  await page.getByRole("button", { name: "Complete" }).click();

  await expect(page.getByRole("heading", { name: "What brings you to Maybe?" })).toBeVisible();
  await page.getByText("Track investments").click();
  await page.getByRole("button", { name: "Next" }).click();
  await expect(page.getByRole("heading", { name: /Welcome back/ })).toBeVisible();
  return email;
}

export const dialog = (page) => page.locator("dialog[open]").last();
// Buttons in the app's forms often have no type, which means submit.
export const submitButton = (form) => form.locator("form button:not([type=button]):visible").last();
export const submit = (page) => submitButton(dialog(page)).click();
// A required field has a star in its label.
export const label = (name) => new RegExp(`^\\s*${name}\\s*\\*?\\s*$`);
// How long background jobs may take. Recalculating a big account slows all other jobs down.
export const JOBS = 150_000;
export const confirm = (page) => page.locator("#confirm-dialog button[value=confirm]:visible").click();

// An account of the USD household with few transactions. Every change recalculates the whole account,
// which takes minutes for the main checking account.
export const SMALL_ACCOUNT = "Ally Online Checking";

export async function addAccount(page, type, name, balance = 1000) {
  await page.goto(`/${type}/new`);
  await dialog(page).getByLabel(/Account name/).fill(name);
  await dialog(page).locator("input[name='account[balance]']").fill(String(balance));
  await dialog(page).getByRole("button", { name: "Create Account" }).click();
  await expect(page.getByRole("heading", { name })).toBeVisible();
}

// Does something and expects a message, such as "Transaction created". The app shows a message with
// the next request, whichever that is. When that is a small chart in the sidebar, nobody sees the
// message, so the charts have to wait until it is there.
export async function expectMessage(page, text, action) {
  let release;
  const shown = new Promise((resolve) => (release = resolve));
  const wait = async (route) => {
    await shown;
    await route.continue().catch(() => {}); // the page may be gone
  };
  await expect(page.locator("turbo-frame[busy]")).toHaveCount(0);
  await page.route(/sparkline/, wait);
  try {
    await action();
    await expect(page.getByText(text)).toBeVisible();
  } finally {
    release();
    await page.unroute(/sparkline/, wait);
  }
}

// A transaction's row in a list, found by its name.
export const row = (page, name) => page.locator("[data-entry-id]").filter({ has: page.getByRole("link", { name, exact: true }) });

export async function addTransaction(page, { name, amount, account, category, date, income = false }) {
  await page.goto("/transactions");
  await page.getByRole("link", { name: "New transaction" }).first().click();
  if (income) {
    await dialog(page).getByRole("link", { name: "Income" }).click();
    await expect(dialog(page).locator("input[name='entry[nature]'][value=inflow]")).toBeAttached(); // a new form
  }
  await dialog(page).getByLabel("Description").fill(name);
  if (account) await dialog(page).getByLabel(label("Account")).selectOption({ label: account });
  if (category) await dialog(page).getByLabel("Category").selectOption({ label: category });
  await dialog(page).locator("input[name='entry[amount]']").fill(String(amount));
  if (date) await dialog(page).getByLabel("Date").fill(date);
  await expectMessage(page, "Transaction created", () => dialog(page).getByRole("button", { name: income ? "Add income" : "Add expense" }).click());
}

// Emails and AI requests that the app sent, from the fakes.
const FAKES = process.env.FAKES_URL ?? "http://fakes:8080";
export const fakes = {
  reset: () => fetch(`${FAKES}/_test/reset`, { method: "POST" }),
  fail: (what) => fetch(`${FAKES}/_test/fail/${what}`, { method: "POST" }),
  ai: async () => (await fetch(`${FAKES}/_test/ai`)).json(),
  // The first link in the newest email to this address.
  async link(to) {
    let link;
    await expect
      .poll(async () => {
        const mails = (await (await fetch(`${FAKES}/_test/mail`)).json()).filter((m) => m.to.includes(to));
        const text = mails.at(-1)?.data.replace(/=\n/g, "").replace(/=3D/g, "=").replaceAll("&amp;", "&");
        link = text?.match(/https?:\/\/[^\s"<>]+/)?.[0];
        return link;
      }, { timeout: 20_000 })
      .toBeTruthy();
    return new URL(link).pathname + new URL(link).search;
  },
};

// Six-digit code for two-factor login.
export function totp(secret, time = now()) {
  const bits = [...secret.replace(/=+$/, "")].map((c) => "ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".indexOf(c).toString(2).padStart(5, "0")).join("");
  const key = Buffer.from(bits.match(/.{8}/g).map((b) => parseInt(b, 2)));
  const counter = Buffer.alloc(8);
  counter.writeBigUInt64BE(BigInt(Math.floor(time.getTime() / 30_000)));
  const hash = createHmac("sha1", key).update(counter).digest();
  const offset = hash.at(-1) & 15;
  return String((hash.readUInt32BE(offset) & 0x7fffffff) % 1_000_000).padStart(6, "0");
}
