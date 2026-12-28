//! What was read from the exchange OKX. It is a wallet of an account with a name instead of a key, because the real key
//! is in the settings.

use rusqlite::{Connection, params};

use super::user::User;
use crate::error::Result;
use crate::id::Id;
use crate::money::Rate;
use crate::okx::{FROM_FILE, Trade};

/// In place of a public key.
pub const KEY: &str = "okx";
/// In place of a transaction, for what nothing explains.
pub const REST: &str = "okx-rest";

pub struct Stored {
    pub order: String,
    /// From a file instead of the list of the last three months.
    pub is_from_file: bool,
    pub at: i64,
    pub amount: i64,
    pub money: Option<(String, Rate)>,
}

pub struct Quarter {
    pub name: String,
    pub asked_at: Option<i64>,
}

/// Whether an account of this household can follow OKX. The key belongs to whoever runs the app, and counts once.
pub fn is_offered(db: &Connection, family: Id) -> Result<bool> {
    let is_owner = User::owner(db)?.is_some_and(|owner| owner.family_id == family);
    let sql = "SELECT NOT EXISTS (SELECT 1 FROM app_bitcoin_wallets WHERE key = ?)";
    Ok(is_owner && db.query_row(sql, [KEY], |row| row.get(0))?)
}

pub fn save_trades(db: &Connection, wallet: Id, trades: &[Trade]) -> Result<()> {
    let mut insert = db.prepare(
        "INSERT INTO app_okx_trades (wallet_id, id, order_id, at, amount, currency, money)
         SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7 WHERE EXISTS (SELECT 1 FROM app_bitcoin_wallets WHERE id = ?1)
         ON CONFLICT DO NOTHING",
    )?;
    for trade in trades {
        let currency = trade.money.as_ref().map(|(currency, _)| currency);
        let money = trade.money.as_ref().map(|(_, money)| money.to_string());
        insert.execute(params![
            wallet,
            trade.id,
            trade.order,
            trade.at,
            trade.amount,
            currency,
            money
        ])?;
    }
    Ok(())
}

pub fn trades(db: &Connection, wallet: Id) -> Result<Vec<Stored>> {
    let mut statement = db.prepare(
        "SELECT order_id, at, amount, currency, money, id FROM app_okx_trades WHERE wallet_id = ? ORDER BY at, id",
    )?;
    let rows = statement.query_map([wallet], |row| {
        let currency: Option<String> = row.get(3)?;
        Ok(Stored {
            order: row.get(0)?,
            is_from_file: row.get::<_, String>(5)?.starts_with(FROM_FILE),
            at: row.get(1)?,
            amount: row.get(2)?,
            money: currency.zip(row.get(4)?),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn has_quarters(db: &Connection, wallet: Id) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM app_okx_quarters WHERE wallet_id = ?)";
    Ok(db.query_row(sql, [wallet], |row| row.get(0))?)
}

pub fn add_quarters(db: &Connection, wallet: Id, names: &[String]) -> Result<()> {
    for name in names {
        db.execute(
            "INSERT INTO app_okx_quarters (wallet_id, quarter)
             SELECT ?1, ?2 WHERE EXISTS (SELECT 1 FROM app_bitcoin_wallets WHERE id = ?1) ON CONFLICT DO NOTHING",
            params![wallet, name],
        )?;
    }
    Ok(())
}

pub fn open_quarters(db: &Connection, wallet: Id) -> Result<Vec<Quarter>> {
    let mut statement = db.prepare(
        "SELECT quarter, asked_at FROM app_okx_quarters WHERE wallet_id = ? AND NOT is_done",
    )?;
    let rows = statement.query_map([wallet], |row| {
        Ok(Quarter {
            name: row.get(0)?,
            asked_at: row.get(1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn ask_quarter(db: &Connection, wallet: Id, name: &str, at: i64) -> Result<()> {
    db.execute(
        "UPDATE app_okx_quarters SET asked_at = ?3 WHERE wallet_id = ?1 AND quarter = ?2",
        params![wallet, name, at],
    )?;
    Ok(())
}

pub fn finish_quarter(db: &Connection, wallet: Id, name: &str) -> Result<()> {
    db.execute(
        "UPDATE app_okx_quarters SET is_done = 1 WHERE wallet_id = ?1 AND quarter = ?2",
        params![wallet, name],
    )?;
    Ok(())
}

/// How many files with older trades are not there yet, for any wallet of an account.
pub fn missing_files(db: &Connection, account: Id) -> Result<i64> {
    Ok(db.query_row(
        "SELECT count(*) FROM app_okx_quarters q JOIN app_bitcoin_wallets w ON w.id = q.wallet_id
         WHERE w.account_id = ? AND NOT q.is_done",
        [account],
        |row| row.get(0),
    )?)
}
