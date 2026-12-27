// Logs in with the browser, then lets bca_fetch read the statement with the session cookies.
'use strict';
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const { run, leave } = require('./session.cjs');

/** One run: login, fetch, cleanup. Also writes the error of a run that was stopped from outside. */
async function main() {
  if (process.argv[2] === '--report') {
    try {
      leave(process.env.INBOX || '/inbox', { error: process.argv[3] || 'the program failed' });
      return 0;
    } catch {
      console.error('Failed: the result cannot be saved');
      return 1;
    }
  }
  const user = process.env.BCA_USER_ID;
  const pin = process.env.BCA_PIN;
  delete process.env.BCA_USER_ID;
  delete process.env.BCA_PIN;
  const cookies = path.join(os.tmpdir(), `bca_cookies_${process.pid}.json`);
  try {
    const code = await run({
      user,
      pin,
      inbox: process.env.INBOX || '/inbox',
      state: process.env.STATE || '/state',
      cookies,
      url: process.env.BCA_URL,
      now: process.env.BCA_NOW ? new Date(process.env.BCA_NOW) : new Date(),
    });
    if (code !== 0) return code;
    const child = spawnSync('/bca/bca_fetch', [], {
      stdio: 'inherit',
      env: { ...process.env, BCA_COOKIES: cookies },
    });
    return child.status ?? 1;
  } catch {
    console.error('Failed: the program failed');
    return 1;
  } finally {
    try {
      fs.rmSync(cookies, { force: true });
    } catch {
      // Nothing more can be done for a file in the throwaway container.
    }
  }
}

main().then(
  (code) => process.exit(code),
  () => {
    console.error('Failed: the result cannot be saved');
    process.exit(1);
  },
);
