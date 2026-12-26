//! What somebody enters by hand in an investment account: buying and selling securities, moving money in and out,
//! and interest.

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::account::{Account, lock};
use super::entry::{Entry, Kind, New, value};
use super::{now, transfer};
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};

pub enum Action<'a> {
    /// The shares are positive in both cases.
    Buy(Shares<'a>),
    Sell(Shares<'a>),
    /// From or to another account of the household, if there is one.
    Deposit(Amount, Option<&'a Account>),
    Withdrawal(Amount, Option<&'a Account>),
    Interest(Amount),
}

pub struct Shares<'a> {
    pub ticker: &'a str,
    pub count: Rate,
    pub price: Amount,
}

/// The balances of the account, and of the other one of a transfer, have to be calculated afterwards.
pub fn create(
    db: &Connection,
    account: &Account,
    date: Date,
    currency: &str,
    action: &Action<'_>,
) -> Result<()> {
    let transaction = |name: &str, amount| -> Result<()> {
        let new = New {
            account: account.id,
            date,
            name,
            amount,
            currency,
        };
        let (entry, _) = new.transaction(db, "standard")?;
        lock(
            db,
            "entries",
            entry,
            &["name", "date", "amount", "currency"],
        )
    };
    match action {
        Action::Buy(shares) => trade(db, account, date, currency, shares, false),
        Action::Sell(shares) => trade(db, account, date, currency, shares, true),
        Action::Interest(amount) => transaction("Interest payment", -*amount),
        Action::Deposit(amount, None) => {
            transaction(&format!("Deposit to {}", account.name), -*amount)
        }
        Action::Withdrawal(amount, None) => {
            transaction(&format!("Withdrawal from {}", account.name), *amount)
        }
        Action::Deposit(amount, Some(from)) => transfer::create(db, from, account, date, *amount),
        Action::Withdrawal(amount, Some(to)) => transfer::create(db, account, to, date, *amount),
    }
}

fn trade(
    db: &Connection,
    account: &Account,
    date: Date,
    currency: &str,
    shares: &Shares<'_>,
    is_sale: bool,
) -> Result<()> {
    let units = shares.count.units(4).ok_or("too many shares")?;
    let units = if is_sale { -units } else { units };
    let ticker = shares.ticker.trim().to_uppercase();
    let verb = if is_sale { "Sell" } else { "Buy" };
    let new = New {
        account: account.id,
        date,
        name: &format!("{verb} {} shares of {ticker}", with_decimal(shares.count)),
        amount: value(units, shares.price)?,
        currency,
    };
    let entry = new.trade(db, security(db, &ticker)?, units, shares.price)?;
    lock(
        db,
        "entries",
        entry,
        &["name", "date", "amount", "currency"],
    )
}

/// At least one decimal, as in the names that the Rails app wrote.
pub fn with_decimal(count: Rate) -> String {
    let text = count.to_string();
    if text.contains('.') {
        text
    } else {
        format!("{text}.0")
    }
}

/// The security with this ticker. A new one is "offline": nobody looks for its prices.
pub fn security(db: &Connection, ticker: &str) -> Result<Id> {
    let sql = "SELECT id FROM securities WHERE upper(ticker) = ? ORDER BY exchange_operating_mic IS NOT NULL, created_at, id LIMIT 1";
    if let Some(known) = db.query_row(sql, [ticker], |row| row.get(0)).optional()? {
        return Ok(known);
    }
    Ok(db.query_row(
        "INSERT INTO securities (ticker, offline, created_at, updated_at) VALUES (?1, 1, ?2, ?2) RETURNING id",
        params![ticker, now()],
        |row| row.get(0),
    )?)
}

/// Changes how many shares were traded, and for how much each.
pub fn change(
    db: &Connection,
    entry: &Entry,
    count: Rate,
    price: Amount,
    is_sale: bool,
) -> Result<()> {
    let units = count.units(4).ok_or("too many shares")?;
    let units = if is_sale { -units } else { units };
    let price = price.round();
    db.execute(
        "UPDATE trades SET qty = ?2, price = ?3, updated_at = ?4 WHERE id = ?1",
        params![entry.detail, units, price, now()],
    )?;
    db.execute(
        "UPDATE entries SET amount = ?2, updated_at = ?3 WHERE id = ?1",
        params![entry.id, value(units, price)?, now()],
    )?;
    Ok(())
}

/// The price of a security today, with its currency, if somebody looked it up.
pub fn price_today(db: &Connection, security: Id, today: Date) -> Result<Option<(Amount, String)>> {
    let found = db.query_row(
        "SELECT price, currency FROM security_prices WHERE security_id = ? AND date = ? ORDER BY created_at, id LIMIT 1",
        params![security, today.to_string()],
        |row| Ok((row.get(0)?, row.get(1)?)),
    );
    Ok(found.optional()?)
}

impl Entry {
    /// The shares of a trade, without the sign.
    pub fn shares(&self) -> Rate {
        match self.kind {
            Kind::Trade { shares, .. } => Rate::of_units(shares.saturating_abs(), 4),
            _ => Rate::of_units(0, 4),
        }
    }
}
