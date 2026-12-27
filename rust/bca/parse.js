// Makes a statement of the rows of its page, or fails. No message repeats anything of the page.
'use strict';

/** An error whose message can be shown, because it is written here and holds nothing of the page. */
class Problem extends Error {}

const AMOUNT = /^(-?)(?:Rp\.?\s*)?(-?)(\d{1,3}(?:,\d{3})+|\d+)\.(\d{2})$/i;
const DATE = /^(\d{2})\/(\d{2})(?:\/(\d{4}))?$/;
const OPENING = /^(?:saldo awal|(?:opening|starting|beginning) balance)\s*:?\s*/i;
const CLOSING = /^(?:saldo akhir|(?:closing|ending) balance)\s*:?\s*/i;

/** Cents, or null if this is not exactly one amount such as 1,250,000.00. */
function cents(text) {
  const [, minus, other, whole, decimals] = AMOUNT.exec(text.trim()) || [];
  if (whole === undefined) return null;
  const value = BigInt(whole.replaceAll(',', '') + decimals);
  return minus || other ? -value : value;
}

function plain(value) {
  const digits = String(value < 0n ? -value : value).padStart(3, '0');
  return `${value < 0n ? '-' : ''}${digits.slice(0, -2)}.${digits.slice(-2)}`;
}

/** 2026-12-31 for 31/12, in the year in which it is not after the last day. */
function day(match, from, to) {
  const [, date, month, year] = match;
  const inYear = (y) => `${y}-${month}-${date}`;
  let found = inYear(year ?? to.slice(0, 4));
  if (!year && found > to) found = inYear(Number(to.slice(0, 4)) - 1);
  const isReal = !Number.isNaN(Date.parse(found)) && new Date(found).toISOString().startsWith(found);
  if (!isReal || found < from || found > to) throw new Problem('a row of the statement has a day outside of the week that was asked for');
  return found;
}

/** DB or CR behind the amount, as in "10,000.00 DB", becomes a cell of its own. */
function apart(cells) {
  const end = cells.at(-1) ?? [];
  const both = /^(\S+\.\d{2})\s*(DB|CR)$/i.exec(end.at(-1) ?? '');
  return both ? [...cells.slice(0, -1), [...end.slice(0, -1), both[1]], [both[2]]] : cells;
}

function balance(rows, label) {
  const found = new Set();
  for (const cells of rows) {
    const text = cells.flat().join(' ').replace(/\s+/g, ' ').trim();
    if (!label.test(text)) continue;
    const value = cents(text.replace(label, ''));
    if (value === null) throw new Problem('a balance on the statement page cannot be read');
    found.add(value);
  }
  if (found.size !== 1) throw new Problem('the statement page is unfamiliar: it does not have one opening and one closing balance');
  return [...found][0];
}

/**
 * `rows` are the rows of all tables, each a list of cells, each a list of lines. A transaction begins with its day or
 * PEND and ends with DB or CR. Its amount is a cell of its own, or the last line of the description. `from` and `to` are
 * days like 2026-12-31.
 */
function parse(rows, from, to) {
  const transactions = [];
  for (const row of rows) {
    const cells = apart(row.filter((cell) => cell.length > 0));
    if (cells.length === 0) continue;
    const first = cells[0].join(' ').toUpperCase();
    const last = cells.at(-1).join(' ').toUpperCase();
    const date = DATE.exec(first);
    const direction = /^(?:DB|CR)$/.test(last) ? last : null;
    if (!date && first !== 'PEND' && !direction) continue;
    const strange = new Problem('the statement page is unfamiliar: a row has not all of a day, a description, one amount and DB or CR');
    if ((!date && first !== 'PEND') || !direction || cells.length < 3) throw strange;
    const middle = cells.slice(1, -1);
    const own = middle.filter((cell) => cell.length === 1 && cents(cell[0]) !== null);
    let lines;
    let amount;
    if (own.length === 1 && middle.length > 1) {
      amount = cents(own[0][0]);
      lines = middle.filter((cell) => cell !== own[0]).flat();
    } else if (own.length <= 1) {
      lines = middle.flat();
      amount = cents(lines.pop());
    }
    if (amount === null || amount === undefined || amount <= 0n) throw strange;
    transactions.push({
      date: date ? day(date, from, to) : null,
      amount,
      direction,
      description: lines.join(' ').replace(/\s+/g, ' ').trim(),
    });
  }
  const opening = balance(rows, OPENING);
  const closing = balance(rows, CLOSING);
  const after = (some) => some.reduce((sum, { amount, direction }) => (direction === 'CR' ? sum + amount : sum - amount), opening);
  // The bank may or may not count what is pending.
  if (after(transactions) !== closing && after(transactions.filter(({ date }) => date)) !== closing) {
    throw new Problem('the rows of the statement do not add up to its closing balance');
  }
  return {
    from,
    to,
    opening: plain(opening),
    closing: plain(closing),
    rows: transactions.map((row) => ({ ...row, amount: plain(row.amount) })),
  };
}

module.exports = { parse, Problem };
