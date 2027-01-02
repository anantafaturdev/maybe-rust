//! Notifications of the Honest card app, which a program on the phone sends, and the transactions that they are about.

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use crate::error::Result;
use crate::id::Id;
use crate::money::Amount;

/// How many days a transaction from somewhere else can be away from its notification.
const NEARBY: i64 = 1;

/// Where the card was used and how much was paid, from a notification such as "✅ Toko" with "Transaksi Rp45.600
/// sukses.". None for every other one, also for a payment that did not work.
pub fn payment(title: &str, text: &str) -> Option<(String, Amount)> {
    let merchant = title.trim().strip_prefix('✅')?;
    let merchant = merchant.trim_start_matches('\u{fe0f}').trim();
    let number = text.trim().strip_prefix("Transaksi Rp")?;
    let number = number.strip_suffix(" sukses.")?;
    // Dots are between thousands.
    let mut groups = number.split('.');
    let first = groups.next().filter(|group| !group.is_empty())?;
    let mut digits = first.to_owned();
    for group in groups {
        if group.len() != 3 {
            return None;
        }
        digits.push_str(group);
    }
    if merchant.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let amount = Amount::plain(&digits).filter(|amount| *amount > Amount::ZERO)?;
    Some((merchant.to_owned(), amount))
}

/// Whether this notification was here before. The record stays when its transaction is deleted.
pub fn is_known(db: &Connection, posted: i64, title: &str, text: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM app_notifications WHERE posted = ? AND title = ? AND text = ?)",
        params![posted, title, text],
        |row| row.get(0),
    )?)
}

/// Without an entry if nothing was added for it.
pub fn remember(
    db: &Connection,
    posted: i64,
    title: &str,
    text: &str,
    entry: Option<Id>,
) -> Result<()> {
    db.execute(
        "INSERT INTO app_notifications (posted, title, text, entry_id) VALUES (?, ?, ?, ?)",
        params![posted, title, text, entry],
    )?;
    Ok(())
}

/// A transaction that somebody typed in or that an email added, which no notification stands for yet.
pub fn recorded(db: &Connection, account: Id, amount: Amount, date: Date) -> Result<Option<Id>> {
    Ok(db
        .query_row(
            "SELECT e.id FROM entries e
             WHERE e.account_id = ?1 AND e.entryable_type = 'Transaction' AND e.amount = ?2
               AND abs(julianday(e.date) - julianday(?3)) <= ?4
               AND NOT EXISTS (SELECT 1 FROM app_notifications n WHERE n.entry_id = e.id)
             ORDER BY abs(julianday(e.date) - julianday(?3)), e.created_at, e.id LIMIT 1",
            params![account, amount, date.to_string(), NEARBY],
            |row| row.get(0),
        )
        .optional()?)
}

/// A transaction that a notification added or took, which no email is about yet, and its entry.
pub fn without_email(
    db: &Connection,
    account: Id,
    amount: Amount,
    date: Date,
) -> Result<Option<(Id, Id)>> {
    Ok(db
        .query_row(
            "SELECT e.id, e.entryable_id FROM entries e
             WHERE e.account_id = ?1 AND e.entryable_type = 'Transaction' AND e.amount = ?2
               AND abs(julianday(e.date) - julianday(?3)) <= ?4
               AND EXISTS (SELECT 1 FROM app_notifications n WHERE n.entry_id = e.id)
               AND NOT EXISTS (SELECT 1 FROM gmail_messages g WHERE g.entry_id = e.id)
             ORDER BY abs(julianday(e.date) - julianday(?3)), e.created_at, e.id LIMIT 1",
            params![account, amount, date.to_string(), NEARBY],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_payments_that_worked() {
        let read = |title: &str, text: &str| {
            payment(title, text).map(|(name, amount)| (name, amount.to_string()))
        };
        for (text, amount) in [
            ("Transaksi Rp45.600 sukses.", "45600.0"),
            ("Transaksi Rp900 sukses.", "900.0"),
            ("Transaksi Rp1.250.000 sukses.", "1250000.0"),
        ] {
            let found = read("✅ Warung Satu", text);
            assert_eq!(found, Some(("Warung Satu".into(), amount.into())));
        }
        for (title, text) in [
            ("❌ Toko", "Transaksi Rp45.600 sukses."),
            ("✅ ", "Transaksi Rp45.600 sukses."),
            ("✅ Toko", "Transaksi Rp45.600 gagal."),
            ("✅ Toko", "Transaksi Rp107,50 sukses."),
            ("✅ Toko", "Transaksi Rp1.00 sukses."),
            ("✅ Toko", "Transaksi Rp0 sukses."),
            ("✅ Toko", "Cashback Rp5.000"),
        ] {
            assert_eq!(read(title, text), None, "{title} {text}");
        }
    }
}
