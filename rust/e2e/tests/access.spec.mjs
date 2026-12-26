import { PASSWORD, confirm, expect, fakes, register, signIn, signOut, submit, test, totp } from "./helpers.mjs";

test("sign in, wrong password, sign out", async ({ page }) => {
  await page.goto("/transactions");
  await expect(page).toHaveURL(/sessions\/new/);
  await signIn(page, "user@maybe.local", "wrong");
  await expect(page.getByText("Invalid email or password")).toBeVisible();
  await signIn(page, "user@maybe.local");
  await expect(page.getByRole("heading", { name: /Welcome back/ })).toBeVisible();
  await signOut(page);
  await page.goto("/");
  await expect(page).toHaveURL(/sessions\/new/);
});

test("register and complete the first-time setup", async ({ page }) => {
  await page.goto("/registration/new");
  await page.getByLabel("Email").fill("weak@example.com");
  await page.getByLabel("Password").fill("short");
  await page.getByRole("button", { name: "Create account" }).click();
  await expect(page.getByText(/must be at least 8 characters/i)).toBeVisible();

  const email = await register(page, { currency: "EUR" });
  await page.goto("/settings/preferences");
  await expect(page.locator("#user_family_attributes_currency")).toHaveValue("EUR");
  await signOut(page);
  await signIn(page, email, PASSWORD);
  await expect(page.getByRole("heading", { name: "Welcome back, New" })).toBeVisible();
});

test("reset a forgotten password by email", async ({ page }) => {
  const email = await register(page);
  await signOut(page);
  await fakes.reset();
  await page.getByRole("link", { name: /Forgot/i }).click();
  await expect(page.getByRole("heading", { name: "Reset password" })).toBeVisible(); // both pages have an email field
  await page.getByLabel("Email").fill(email);
  await page.getByRole("button", { name: "Reset password" }).click();
  await expect(page.getByText("Please check your email")).toBeVisible();

  await page.goto(await fakes.link(email));
  await page.locator("#user_password").fill("Changed2@");
  await page.locator("#user_password_confirmation").fill("Changed2@");
  await page.getByRole("button", { name: "Continue" }).click();
  await expect(page.getByText("Your password has been reset.")).toBeVisible();
  await signIn(page, email, PASSWORD);
  await expect(page.getByText("Invalid email or password")).toBeVisible();
  await signIn(page, email, "Changed2@");
  await expect(page.getByRole("heading", { name: /Welcome back/ })).toBeVisible();
});

test("two-factor login with a code and a backup code, then turn it off", async ({ page }) => {
  const email = await register(page);
  await page.goto("/settings/security");
  await page.getByRole("link", { name: /Enable 2FA/i }).click();
  const secret = await page.locator("input[readonly]").inputValue();
  await page.locator("input[name=code]").fill(totp(secret));
  await page.getByRole("button", { name: /Verify/ }).click();
  const codes = (await page.locator("main").innerText()).match(/\b[0-9a-f]{8}\b/g);
  expect(codes).toHaveLength(8);

  await page.goto("/");
  await signOut(page);
  await signIn(page, email, PASSWORD);
  await expect(page).toHaveURL(/mfa\/verify/);
  await page.locator("input[name=code]").fill("000000");
  await page.getByRole("button", { name: /Verify/ }).click();
  await expect(page.getByText(/Invalid/)).toBeVisible();
  await page.locator("input[name=code]").fill(totp(secret));
  await page.getByRole("button", { name: /Verify/ }).click();
  await expect(page.getByRole("heading", { name: /Welcome back/ })).toBeVisible();

  await page.goto("/settings/security");
  await page.getByRole("button", { name: /Disable 2FA/i }).click();
  await confirm(page);
  await expect(page.getByText("Two-factor authentication is disabled")).toBeVisible();
});

test("invite someone with a link, and remove them", async ({ page, browser }) => {
  await register(page);
  await page.goto("/settings/profile");
  await page.getByRole("link", { name: /Add member|Invite/i }).click();
  await page.locator("dialog[open] input[type=email]").fill("guest@example.com");
  await submit(page);
  await expect(page.getByText("guest@example.com")).toBeVisible();
  const link = await page.locator("input[readonly]").inputValue();

  const guest = await browser.newPage();
  await guest.goto(link);
  await expect(guest.getByText("Join New Household")).toBeVisible();
  await guest.getByLabel("Password").fill(PASSWORD);
  await guest.getByRole("button", { name: "Create account" }).click();
  await guest.getByLabel("First name").fill("Guest");
  await guest.getByLabel("Last name").fill("Person");
  await guest.getByRole("button", { name: "Continue" }).click();
  await expect(guest.getByRole("heading", { name: "Welcome back, Guest" })).toBeVisible();
  await guest.goto("/settings/profile");
  await expect(guest.getByText(/New Household · 2/i)).toBeVisible();
  await expect(guest.getByRole("button", { name: "Reset account" })).toHaveCount(0); // admins only

  await page.reload();
  await expect(page.getByText("Guest Person")).toBeVisible();
  await page.locator("div.bg-container").filter({ hasText: "Guest Person" }).last().getByRole("button").click();
  await confirm(page);
  await expect(page.getByText("Guest Person")).toHaveCount(0);
  await guest.close();
});

test("changing the email address needs a confirmation", async ({ page }) => {
  await register(page);
  await fakes.reset();
  const changed = `changed-${Date.now()}@example.com`;
  await page.goto("/settings/profile");
  await page.locator("#user_email").fill(changed);
  await page.getByRole("button", { name: "Save" }).click();
  await expect(page.getByText(`change your email to ${changed}`)).toBeVisible();
  await page.goto(await fakes.link(changed));
  await signIn(page, changed, PASSWORD);
  await expect(page.getByRole("heading", { name: /Welcome back/ })).toBeVisible();
});

test("sign-up with invite codes only", async ({ usd: page, browser }) => {
  await page.goto("/settings/hosting");
  const toggle = page.locator("#setting_require_invite_for_signup");
  const flip = () => page.locator("label[for=setting_require_invite_for_signup]").click();
  await flip();
  await page.getByRole("button", { name: "Generate new code" }).click();
  const code = (await page.locator(".invite_code span").first().innerText()).trim();

  const guest = await browser.newPage();
  const submit = async (value) => {
    await guest.goto("/registration/new");
    await guest.getByLabel("Email").fill("coded@example.com");
    await guest.getByLabel("Invite code").fill(value);
    await guest.getByLabel("Password").fill(PASSWORD);
    await guest.getByRole("button", { name: "Create account" }).click();
  };
  await submit("wrong");
  await expect(guest.getByText("Invalid invite code, please try again.")).toBeVisible();
  await submit(code);
  await expect(guest.getByText("Let's set up your account")).toBeVisible();
  await guest.close();

  await page.reload();
  await flip();
  await expect(page.getByRole("button", { name: "Generate new code" })).toHaveCount(0);
  await expect(toggle).not.toBeChecked();
});
