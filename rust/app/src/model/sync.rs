//! Everything that is calculated for an account, in the order in which it depends on each other.

use jiff::civil::Date;
use rusqlite::Connection;

use super::account::Account;
use super::family::Family;
use super::{balance, holding, transfer};
use crate::db::Pool;
use crate::error::Result;
use crate::id::Id;

#[derive(Debug, Default, PartialEq)]
pub struct Done {
    pub holdings: holding::Changes,
    pub balances: balance::Changes,
    /// Transfers that were found.
    pub transfers: usize,
}

pub fn update(db: &Connection, account: Id, today: Date) -> Result<Done> {
    Ok(Done {
        holdings: holding::update(db, account, today)?,
        balances: balance::update(db, account, today)?,
        transfers: 0,
    })
}

/// After something in an account of a household was changed, and when somebody asks for it. Also finds transfers, like
/// Rails after every sync.
pub fn update_and_match(db: &Connection, account: Id, family: &Family) -> Result<()> {
    update(db, account, family.today())?;
    transfer::match_all(db, family.id)?;
    Ok(())
}

/// Every account of a household, each saved on its own, and then the transfers.
pub fn update_family(db: &Pool, family: &Family) -> Result<()> {
    let accounts = db.read(|db| Account::all_in(db, family.id))?;
    for account in accounts {
        db.write(|db| update(db, account.id, family.today()))?;
    }
    db.write(|db| transfer::match_all(db, family.id))?;
    Ok(())
}

/// Only accounts that were never calculated, each saved on its own, and then the transfers between accounts, like
/// Rails after every sync. `None` if there are no such accounts.
///
/// A linked account with trades but without holdings is left alone: only the bank knows what is in it.
pub fn update_missing(db: &Pool, today: Date) -> Result<Option<Done>> {
    let accounts: Vec<Id> = db.read(|db| {
        let mut statement = db.prepare(
            "SELECT id FROM accounts a
             WHERE NOT EXISTS (SELECT 1 FROM balances WHERE account_id = a.id)
                OR (plaid_account_id IS NULL
                    AND EXISTS (SELECT 1 FROM entries WHERE account_id = a.id AND entryable_type = 'Trade')
                    AND NOT EXISTS (SELECT 1 FROM holdings WHERE account_id = a.id))",
        )?;
        let rows = statement.query_map([], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    })?;
    if accounts.is_empty() {
        return Ok(None);
    }
    let mut done = Done::default();
    for account in accounts {
        let more = db.write(|db| update(db, account, today))?;
        done.holdings += more.holdings;
        done.balances += more.balances;
    }
    done.transfers = transfer::match_everywhere(db)?;
    Ok(Some(done))
}
