'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');
const { run, LOCK } = require('../session.cjs');
const { site, USER, PIN } = require('./site.js');

// 3 January 2027 in Jakarta, still the 2nd in London.
const now = new Date('2027-01-02T18:00:00Z');

/** One sign-in against the invented site. */
async function once({ pin = PIN, state, until } = {}) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'bca-'));
  const inbox = path.join(folder, 'inbox');
  fs.mkdirSync(inbox);
  state ??= folder;
  const cookies = path.join(folder, 'cookies.json');
  const output = [];
  const real = { log: console.log, error: console.error };
  console.log = console.error = (...text) => output.push(text.join(' '));
  const fake = await site();
  let code;
  try {
    code = await run({ user: USER, pin, inbox, state, cookies, url: fake.url, now, until, pace: 0.02 });
  } finally {
    Object.assign(console, real);
    fake.close();
  }
  const files = fs.readdirSync(inbox);
  const text = files.map((name) => fs.readFileSync(path.join(inbox, name), 'utf8')).join('');
  const lock = path.join(state, LOCK);
  const everything = `${output.join()}${text}${fs.existsSync(lock) ? fs.readFileSync(lock, 'utf8') : ''}`;
  for (const secret of [USER, pin]) assert(!everything.includes(secret), 'a secret was written');
  return {
    code,
    files,
    text,
    all: fake.visits,
    visits: (place) => fake.visits.filter((visit) => visit.path === place),
    state,
    inbox,
    cookies: fs.existsSync(cookies) ? fs.readFileSync(cookies, 'utf8') : null,
    isLocked: fs.existsSync(lock),
  };
}

test('a sign-in leaves private session cookies and no lock', async () => {
  const done = await once();
  assert.equal(done.code, 0, done.text);
  assert.deepEqual(done.files, []);
  assert.equal(done.visits('/login').length, 1);
  assert.equal(done.visits('/logout').length, 0, 'bca_fetch logs out after reading');
  assert(!done.isLocked);
  assert(done.cookies, 'the cookies were written');
  const jar = JSON.parse(done.cookies);
  assert(jar.some((cookie) => cookie.name === 'sid' && cookie.value === 'INVENTED'));
});

test('a refused login is tried once and then never again', async () => {
  const done = await once({ pin: '000111' });
  assert.equal(done.code, 1);
  assert.equal(done.visits('/login').length, 1);
  assert(done.isLocked);
  assert.match(JSON.parse(done.text).error, /did not accept the login.*User ID \*\*\* \/ PIN salah #.*login\.lock/);
  assert.equal(done.cookies, null);

  const later = await once({ state: done.state });
  assert.equal(later.code, 3);
  assert.deepEqual([later.files, later.all], [[], []]);
  fs.rmSync(path.join(done.state, LOCK));
  assert.equal((await once({ state: done.state })).code, 0);
});

test('a run that takes too long ends', async () => {
  const done = await once({ until: 1 });
  assert.equal(done.code, 1);
  assert.match(JSON.parse(done.text).error, /took too long/);
});
