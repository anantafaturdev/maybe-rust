'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { test } = require('node:test');
const { parse } = require('../parse.js');
const { run, LOCK } = require('../scrape.js');
const { site, statement, ROWS, USER, PIN } = require('./site.js');

// 3 January 2027 in Jakarta, still the 2nd in London.
const now = new Date('2027-01-02T18:00:00Z');

/** One run against an invented site. */
async function once(settings = {}, { pin = PIN, state, until } = {}) {
  const folder = fs.mkdtempSync(path.join(os.tmpdir(), 'bca-'));
  const inbox = path.join(folder, 'inbox');
  fs.mkdirSync(inbox);
  state ??= folder;
  const output = [];
  const real = { log: console.log, error: console.error };
  console.log = console.error = (...text) => output.push(text.join(' '));
  const fake = await site(settings);
  let code;
  try {
    code = await run({ user: USER, pin, inbox, state, url: fake.url, now, pace: 0.02, until });
  } finally {
    Object.assign(console, real);
    fake.close();
  }
  const files = fs.readdirSync(inbox);
  const text = files.map((name) => fs.readFileSync(path.join(inbox, name), 'utf8')).join('');
  const everything = `${output.join()}${text}${fs.readdirSync(state).filter((name) => name === LOCK).map((name) => fs.readFileSync(path.join(state, name)))}`;
  for (const secret of [USER, pin]) assert(!everything.includes(secret), 'a secret was written');
  const visits = (place) => fake.visits.filter((visit) => visit.path === place);
  return { code, files, text, visits, state, all: fake.visits, inbox, isLocked: fs.existsSync(path.join(state, LOCK)) };
}

test('a statement becomes one file', async () => {
  const done = await once();
  assert.equal(done.code, 0, done.text);
  assert.deepEqual(done.files, ['20270102T180000000Z.json']);
  assert.equal(fs.statSync(path.join(done.inbox, done.files[0])).mode & 0o777, 0o600);
  const { rows, ...rest } = JSON.parse(done.text);
  assert.deepEqual(rest, {
    version: 1, made_at: now.toISOString(), from: '2026-12-28', to: '2027-01-03', opening: '100000.00', closing: '1312500.50',
  });
  const row = (date, amount, direction, description) => ({ date, amount, direction, description });
  assert.deepEqual(rows, [
    row(null, '7000.00', 'DB', 'QR PAYMENT SHOP ONE'),
    row('2026-12-31', '1250000.50', 'CR', 'TRSF E-BANKING CR 3112/ABCDE/WS00001 MONTHLY & BONUS'),
    row('2027-01-02', '15000.00', 'DB', 'QR PAYMENT COFFEE'),
    row('2027-01-02', '15000.00', 'DB', 'QR PAYMENT COFFEE'),
    row('2027-01-03', '500.00', 'DB', 'ADMIN FEE'),
  ]);
  const [asked] = done.visits('/statement');
  assert.deepEqual(Object.fromEntries(asked.sent), {
    'value(startDt)': '28', 'value(startMt)': '12', 'value(endDt)': '03', 'value(endMt)': '01',
  });
  assert.equal(done.visits('/login').length, 1);
  assert.equal(done.visits('/logout').length, 1);
  assert(!done.isLocked);
});

test('a refused login is tried once and then never again', async () => {
  const done = await once({}, { pin: '000111' });
  assert.equal(done.code, 1);
  assert.equal(done.visits('/login').length, 1);
  assert(done.isLocked);
  assert.match(JSON.parse(done.text).error, /did not accept the login.*User ID \*\*\* \/ PIN salah #.*login\.lock/);

  const later = await once({}, { state: done.state });
  assert.equal(later.code, 3);
  assert.deepEqual([later.files, later.all], [[], []]);
  fs.rmSync(path.join(done.state, LOCK));
  assert.equal((await once({}, { state: done.state })).code, 0);
});

test('whatever is unfamiliar is a failure, and it still logs out', async () => {
  const wrong = {
    'do not add up': { page: statement(ROWS, '1,312,500.51') },
    'does not have one opening': { page: '<p>Come back later</p>' },
    'has not all of': { page: statement(ROWS.replace('<br>7,000.00', '')) },
    'cannot be chosen': { form: false },
  };
  for (const [reason, settings] of Object.entries(wrong)) {
    const done = await once(settings);
    assert.equal(done.code, 1);
    const file = JSON.parse(done.text);
    assert(file.error.includes(reason), file.error);
    assert.equal(file.rows, undefined);
    assert.equal(done.visits('/logout').length, 1, reason);
    assert(!done.isLocked);
  }
});

test('a run that takes too long ends, and nothing is printed of the browser', async () => {
  const done = await once({}, { until: 1 });
  assert.equal(done.code, 1);
  assert.match(JSON.parse(done.text).error, /took too long/);
});

test('rows and balances in other forms', () => {
  const balances = [[['SALDO AWAL : Rp 1,000.00']], [['ENDING BALANCE'], ['900.00']]];
  const read = (...rows) => parse([...rows, ...balances], '2026-12-28', '2027-01-03').rows;
  assert.equal(read([['02/01/2027'], ['A', '100.00 DB']])[0].amount, '100.00');
  assert.equal(read([['02/01'], ['A'], ['100.00'], ['DB']])[0].description, 'A');
  // Pending rows that the bank does not count yet.
  assert.equal(read([['02/01'], ['A', '100.00'], ['DB']], [['PEND'], ['B', '5.00'], ['DB']]).length, 2);
  for (const row of [
    [['20/12'], ['A', '100.00'], ['DB']],
    [['31/02/2027'], ['A', '100.00'], ['DB']],
    [['02/01'], ['A', '100,00'], ['DB']],
    [['02/01'], ['A', '100.00']],
    [['A', '100.00'], ['DB']],
    [['02/01'], ['1.00'], ['100.00'], ['DB']],
  ]) assert.throws(() => read(row), undefined, JSON.stringify(row));
});
