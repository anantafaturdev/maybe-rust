// Signs in to the mobile site of BCA once and leaves the session cookies for bca_fetch.
//
// It does this in a browser (Blood Browser, which Playwright drives over the DevTools protocol), because the login form needs fields that only the scripts of the page add.
// The cookies are a secret of the run: they are written to a private file and the browser is closed,
// so bca_fetch can fetch the statement with them and then log out. It never prints or saves the user ID, the PIN or a page.
'use strict';
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');
const { chromium } = require('playwright-core');

const SITE = 'https://m.klikbca.com/login.jsp';
const LOCK = 'login.lock';
const PORT = 9222;
const ENDED = { ok: 0, failed: 1, locked: 3 };
const USER_AGENT =
  'Mozilla/5.0 (Linux; Android 14; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/130.0 Mobile Safari/537.36';

class Problem extends Error {}

/** The file has another name until it is complete, so the app never reads half of it. */
function leave(inbox, content, now = new Date()) {
  fs.mkdirSync(inbox, { recursive: true });
  const name = `${now.toISOString().replace(/[-:.]/g, '')}.json`;
  const unfinished = path.join(inbox, `.${name}`);
  const file = fs.openSync(unfinished, 'w', 0o600);
  fs.writeSync(file, JSON.stringify({ version: 1, made_at: now.toISOString(), ...content }));
  fs.fsyncSync(file);
  fs.closeSync(file);
  fs.renameSync(unfinished, path.join(inbox, name));
}

/** Writes a private file atomically. */
function writePrivate(file, text) {
  const unfinished = `${file}.tmp-${process.pid}`;
  const fd = fs.openSync(unfinished, 'w', 0o600);
  try {
    fs.writeSync(fd, text);
    fs.fsyncSync(fd);
  } finally {
    fs.closeSync(fd);
  }
  fs.renameSync(unfinished, file);
}

/** What the page said in a dialog, without the user ID, the PIN or any number. */
function clean(text, secrets) {
  let shown = text;
  for (const secret of secrets) shown = shown.replaceAll(new RegExp(RegExp.escape(secret), 'gi'), '***');
  return shown.replace(/\d+/g, '#').replace(/\s+/g, ' ').trim().slice(0, 200);
}

/** Starts the browser, which listens only inside the container, and connects to it. Closing ends both. */
async function openBrowser() {
  // Without the environment of the run, which has no business in the browser.
  const server = spawn('blood-browser', ['serve', '--cdp', '--host', '127.0.0.1', '--port', String(PORT)], {
    stdio: 'ignore',
    env: { PATH: process.env.PATH, HOME: '/tmp' },
  });
  let isGone = false;
  const gone = new Promise((resolve) => {
    const end = () => {
      isGone = true;
      resolve();
    };
    server.once('exit', end);
    server.once('error', end);
  });
  const stop = async () => {
    server.kill('SIGKILL');
    await gone;
  };
  for (let i = 0; i < 100 && !isGone; i++) {
    try {
      const browser = await chromium.connectOverCDP(`http://127.0.0.1:${PORT}`);
      return {
        newContext: (options) => browser.newContext(options),
        close: () => browser.close().finally(stop),
      };
    } catch {
      await new Promise((resolve) => setTimeout(resolve, 100));
    }
  }
  await stop();
  throw new Error('the browser did not start');
}

/** Signs in and returns the cookies of the context. Leaves login.lock on a refused login. */
async function login({ user, pin, state, url = SITE, now = new Date(), until = 120e3, pace = 1 }) {
  const lock = path.join(state, LOCK);
  if (fs.existsSync(lock)) throw new Problem(`locked: remove ${lock} to try again`);
  let browser;
  let stopped = false;
  let step = 'opening the login page';
  let isSent = false;
  let isIn = false;
  let timer;
  const late = new Promise((_, reject) => {
    timer = setTimeout(() => reject(new Problem(`it took too long, at this step: ${step}`)), until);
    process.once('SIGTERM', () => reject(new Problem(`it was stopped, at this step: ${step}`)));
  });

  const work = async () => {
    const launched = await openBrowser();
    if (stopped) {
      await launched.close().catch(() => {});
      throw new Problem(`it was stopped, at this step: ${step}`);
    }
    browser = launched;
    const context = await browser.newContext({
      userAgent: USER_AGENT,
      viewport: { width: 412, height: 900 },
      isMobile: true,
      hasTouch: true,
      locale: 'id-ID',
      timezoneId: 'Asia/Jakarta',
    });
    const page = await context.newPage();
    page.setDefaultTimeout(25000);
    const said = [];
    page.on('dialog', async (dialog) => {
      said.push(dialog.message());
      await dialog.accept().catch(() => {});
    });

    const isInPage = async () => {
      for (const frame of page.frames()) {
        try {
          const link = frame.locator('a').filter({ hasText: /log\s?out/i }).first();
          if (await link.count()) return true;
          const text = await frame.locator('body').innerText({ timeout: 1000 });
          if (/MENU\s+UTAMA/i.test(text)) return true;
        } catch {
          // A frame can go away while it is read.
        }
      }
      return false;
    };

    await page.goto(url, { waitUntil: 'load' });
    await page.waitForTimeout(4000 * pace); // for the scripts of the page
    step = 'the login form';
    await page.locator('#txt_user_id').fill(user);
    await page.locator('#txt_pswd').fill(pin);
    const submit = page.locator('input[type=submit], button[type=submit], #btnSubmit').first();
    if (!(await submit.count())) throw new Problem('the site is unfamiliar: the login form has no button');
    fs.mkdirSync(state, { recursive: true });
    fs.writeFileSync(lock, `Login sent ${now.toISOString()}. It did not work, or nobody saw how it ended.\n`, {
      mode: 0o600,
    });
    step = 'signing in';
    isSent = true;
    await submit.click();
    for (let i = 0; i < 60 && !isIn; i++) {
      await page.waitForTimeout(500 * pace);
      isIn = await isInPage();
    }
    if (!isIn) {
      const reason = said.length ? `The site said: ${clean(said.join(' '), [user, pin])}. ` : '';
      throw new Problem(
        `BCA did not accept the login. ${reason}Nothing signs in again until you remove the lock file ${LOCK}. ` +
          'Check first that the user ID and PIN work, because BCA blocks them after a few wrong ones',
      );
    }
    fs.rmSync(lock, { force: true });
    step = 'saving the session';
    return await context.cookies();
  };

  try {
    return await Promise.race([work(), late]);
  } catch (error) {
    throw error instanceof Problem ? error : new Problem(`the browser failed (${error.name}) at this step: ${step}`);
  } finally {
    stopped = true;
    clearTimeout(timer);
    process.removeAllListeners('SIGTERM');
    await browser?.close().catch(() => {});
  }
}

/** One run. Returns the exit code. */
async function run({
  user,
  pin,
  inbox = '/inbox',
  state = '/state',
  cookies,
  url = SITE,
  now = new Date(),
  until = 120e3,
  pace = 1,
}) {
  const lock = path.join(state, LOCK);
  if (fs.existsSync(lock)) {
    console.error(`Nothing was done, because the last login did not work. Remove ${LOCK} to try again.`);
    return ENDED.locked;
  }
  try {
    if (!user || !pin) throw new Problem('BCA_USER_ID and BCA_PIN are not set');
    if (!cookies) throw new Problem('no path for the session cookies was given');
    const jar = await login({ user, pin, state, url, now, until, pace });
    fs.mkdirSync(path.dirname(cookies), { recursive: true });
    writePrivate(cookies, JSON.stringify(jar));
    console.log('The session is ready.');
    return ENDED.ok;
  } catch (error) {
    const message = error instanceof Problem ? error.message : 'the program failed';
    try {
      leave(inbox, { error: message }, now);
    } catch {
      console.error('Failed: the result cannot be saved');
      return ENDED.failed;
    }
    console.error(`Failed: ${message}`);
    return ENDED.failed;
  }
}

module.exports = { run, login, leave, LOCK, USER_AGENT };

if (require.main === module) {
  const {
    BCA_USER_ID: user,
    BCA_PIN: pin,
    INBOX: inbox = '/inbox',
    STATE: state = '/state',
    BCA_URL: url = SITE,
  } = process.env;
  delete process.env.BCA_USER_ID;
  delete process.env.BCA_PIN;
  const cookies = process.argv[2];
  run({ user, pin, inbox, state, cookies, url }).then(
    (code) => process.exit(code),
    () => {
      console.error('Failed: the result cannot be saved');
      process.exit(ENDED.failed);
    },
  );
}
