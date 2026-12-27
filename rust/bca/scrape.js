// Reads the statement of the last days from the mobile site of BCA, and leaves it as one JSON file for the app.
//
// It signs in ONCE per run. The lock file is written before that and removed when it worked, so after a login that was
// refused, or whose end nobody saw, no later run signs in until somebody removes the file. Nothing of a page is saved or
// printed, and messages of Playwright are not passed on, because they can contain what was typed.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { parse, Problem } = require('./parse.js');

const SITE = 'https://m.klikbca.com/login.jsp';
const LOCK = 'login.lock';
/** The bank shows at most 7 days at a time. */
const DAYS = 7;
const DAY = 86400e3;
const ENDED = { ok: 0, failed: 1, locked: 3 };

/** The file has another name until it is complete, so the app never reads half of it. */
function leave(inbox, content, now = new Date()) {
  const name = `${now.toISOString().replace(/[-:.]/g, '')}.json`;
  const unfinished = path.join(inbox, `.${name}`);
  const file = fs.openSync(unfinished, 'w', 0o600);
  fs.writeSync(file, JSON.stringify({ version: 1, made_at: now.toISOString(), ...content }));
  fs.fsyncSync(file);
  fs.closeSync(file);
  fs.renameSync(unfinished, path.join(inbox, name));
}

/** What the page said in a dialog, without the user ID, the PIN or any number. */
function clean(text, secrets) {
  let shown = text;
  for (const secret of secrets) shown = shown.replaceAll(new RegExp(RegExp.escape(secret), 'gi'), '***');
  return shown.replace(/\d+/g, '#').replace(/\s+/g, ' ').trim().slice(0, 200);
}

/**
 * Signs in, reads and signs out. `pace` makes the pauses shorter in tests.
 */
async function read({ page, url, user, pin, lock, now, pace = 1, until }) {
  let step = 'opening the login page';
  const pause = (ms) => page.waitForTimeout(ms * pace);
  const said = [];
  page.on('dialog', async (dialog) => {
    said.push(dialog.message());
    await dialog.accept().catch(() => {});
  });

  const find = async (pattern) => {
    for (const frame of page.frames()) {
      const link = frame.locator('a').filter({ hasText: pattern }).first();
      if (await link.count()) return link;
      const buttons = frame.locator('input[type=submit], input[type=button], button');
      for (let i = 0; i < (await buttons.count()); i++) {
        const button = buttons.nth(i);
        const label = (await button.getAttribute('value')) || (await button.textContent()) || '';
        if (pattern.test(label)) return button;
      }
    }
    return null;
  };
  /** Pages load in frames, so a frame can go away while it is searched. */
  const appears = async (pattern, seconds) => {
    for (let i = 0; i < seconds * 2; i++) {
      const found = await find(pattern).catch(() => null);
      if (found) return found;
      await pause(500);
    }
    return null;
  };
  const press = async (pattern, name) => {
    step = name;
    const found = await appears(pattern, 10);
    if (!found) throw new Problem(`the site is unfamiliar: nothing to press for ${name}`);
    await found.click();
    await pause(3000);
  };

  const statement = async () => {
    await press(/informasi rekening|account information/i, 'the account information');
    await press(/mutasi rekening|account statement/i, 'the statement form');
    step = 'filling in the statement form';
    // The days of Jakarta, which is always 7 hours ahead.
    const to = new Date(now.getTime() + 7 * 3600e3);
    const from = new Date(to.getTime() - (DAYS - 1) * DAY);
    const fields = { startDt: from.getUTCDate(), startMt: from.getUTCMonth() + 1, endDt: to.getUTCDate(), endMt: to.getUTCMonth() + 1 };
    for (const [name, wanted] of Object.entries(fields)) {
      let isSet = false;
      for (const frame of page.frames()) {
        const select = frame.locator(`select[name="value(${name})"]`);
        if (!(await select.count())) continue;
        const values = await select.locator('option').evaluateAll((all) => all.map((one) => one.value));
        const value = values.find((one) => one.trim() !== '' && Number(one) === wanted);
        if (value === undefined) continue;
        await select.selectOption(value);
        isSet = true;
      }
      if (!isSet) throw new Problem('the site is unfamiliar: the days of the statement cannot be chosen');
    }
    await press(/lihat mutasi|view account statement/i, 'the statement');
    step = 'reading the statement';
    const rows = [];
    for (const frame of page.frames()) {
      // Only the innermost tables: a row around another table has the text of all of it.
      const found = await frame.locator('tr').evaluateAll((all) =>
        all
          .filter((row) => !row.querySelector('table'))
          .map((row) => [...row.cells].map((cell) => cell.innerText.split('\n').map((line) => line.trim()).filter(Boolean))),
      );
      rows.push(...found);
    }
    const day = (date) => date.toISOString().slice(0, 10);
    return parse(rows, day(from), day(to));
  };

  let isSent = false;
  let isIn = false;
  const work = async () => {
    await page.goto(url, { waitUntil: 'load' });
    await pause(4000); // for the scripts of the page
    step = 'the login form';
    await page.locator('#txt_user_id').fill(user);
    await page.locator('#txt_pswd').fill(pin);
    const submit = page.locator('input[type=submit], button[type=submit], #btnSubmit').first();
    if (!(await submit.count())) throw new Problem('the site is unfamiliar: the login form has no button');
    fs.writeFileSync(lock, `Login sent ${now.toISOString()}. It did not work, or nobody saw how it ended.\n`, { mode: 0o600 });
    step = 'signing in';
    isSent = true;
    await submit.click();
    for (let i = 0; i < 40 && !isIn && said.length === 0; i++) {
      await pause(500);
      isIn = Boolean(await find(/log\s?out/i).catch(() => null));
    }
    // A dialog can also be a greeting.
    isIn ||= Boolean(await appears(/log\s?out/i, 15));
    if (!isIn) {
      const reason = said.length ? `The site said: ${clean(said.join(' '), [user, pin])}. ` : '';
      throw new Problem(
        `BCA did not accept the login. ${reason}Nothing signs in again until you remove the lock file ${LOCK}. ` +
          'Check first that the user ID and PIN work, because BCA blocks them after a few wrong ones',
      );
    }
    fs.rmSync(lock);
    return statement();
  };

  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Problem(`it took too long, at this step: ${step}`)), until);
    process.once('SIGTERM', () => reject(new Problem(`it was stopped, at this step: ${step}`)));
  });
  try {
    return await Promise.race([work(), late]);
  } catch (error) {
    throw error instanceof Problem ? error : new Problem(`the browser failed (${error.name}) at this step: ${step}`);
  } finally {
    clearTimeout(timer);
    if (isSent) {
      const out = await appears(/log\s?out/i, isIn ? 10 : 1);
      const isOut = out ? await out.click().then(() => true, () => false) : false;
      if (isOut) await pause(3000);
      else if (isIn) console.error('The logout failed. The session ends by itself after some minutes.');
    }
  }
}

/** One run. Returns the exit code. */
async function run({ user, pin, inbox, state, url = SITE, now = new Date(), pace, until = 240e3 }) {
  const lock = path.join(state, LOCK);
  if (fs.existsSync(lock)) {
    console.error(`Nothing was done, because the last login did not work. Remove ${LOCK} to try again.`);
    return ENDED.locked;
  }
  let browser;
  try {
    if (!user || !pin) throw new Problem('BCA_USER_ID and BCA_PIN are not set');
    const { chromium } = require('@playwright/test');
    browser = await chromium.launch();
    const context = await browser.newContext({
      userAgent: 'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Mobile Safari/537.36',
      viewport: { width: 412, height: 900 }, isMobile: true, hasTouch: true, locale: 'id-ID', timezoneId: 'Asia/Jakarta',
    });
    const page = await context.newPage();
    page.setDefaultTimeout(25000);
    const statement = await read({ page, url, user, pin, lock, now, pace, until });
    leave(inbox, statement, now);
    console.log('The statement was read.');
    return ENDED.ok;
  } catch (error) {
    const message = error instanceof Problem ? error.message : `the program failed (${error.name})`;
    leave(inbox, { error: message }, now);
    console.error(`Failed: ${message}`);
    return ENDED.failed;
  } finally {
    await browser?.close().catch(() => {});
  }
}

module.exports = { run, LOCK };

if (require.main === module) {
  const { BCA_USER_ID: user, BCA_PIN: pin, INBOX: inbox = '/inbox', STATE: state = '/state' } = process.env;
  delete process.env.BCA_USER_ID;
  delete process.env.BCA_PIN;
  // run.sh says this when the container did not end by itself.
  if (process.argv[2] === '--report') leave(inbox, { error: process.argv[3] });
  else {
    run({ user, pin, inbox, state }).then(
      (code) => process.exit(code),
      (error) => {
        console.error(`Failed: the result cannot be saved (${error.code ?? error.name})`);
        process.exit(ENDED.failed);
      },
    );
  }
}
