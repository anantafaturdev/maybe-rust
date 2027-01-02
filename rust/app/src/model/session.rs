//! Signed-in browsers. They are rows in the database, so a restart signs nobody out.

use rusqlite::{Connection, params};

use super::now;
use crate::error::Result;
use crate::id::Id;

pub fn start(db: &Connection, user: Id, user_agent: Option<&str>, ip: &str) -> Result<Id> {
    Ok(db.query_row(
        "INSERT INTO sessions (user_id, user_agent, ip_address, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?4) RETURNING id",
        params![user, user_agent, ip, now()],
        |row| row.get(0),
    )?)
}

pub fn end(db: &Connection, id: Id, user: Id) -> Result<()> {
    db.execute(
        "DELETE FROM sessions WHERE id = ? AND user_id = ?",
        params![id, user],
    )?;
    Ok(())
}

/// Signs a user out everywhere.
pub fn end_all(db: &Connection, user: Id) -> Result<()> {
    db.execute("DELETE FROM sessions WHERE user_id = ?", [user])?;
    Ok(())
}

/// The filters and the page of the transaction list that was open last, as in its address. Empty if there were none.
pub fn transaction_query(db: &Connection, id: Id) -> Result<String> {
    Ok(db.query_row(
        "SELECT coalesce(prev_transaction_page_params ->> '$.query', '') FROM sessions WHERE id = ?",
        [id],
        |row| row.get(0),
    )?)
}

pub fn set_transaction_query(db: &Connection, id: Id, query: &str) -> Result<()> {
    db.execute(
        "UPDATE sessions SET updated_at = ?3, prev_transaction_page_params = json_object('query', ?2) WHERE id = ?1",
        params![id, query, now()],
    )?;
    Ok(())
}

/// The tab of the account list that was open last.
pub fn account_tab(db: &Connection, id: Id) -> Result<Option<String>> {
    Ok(db.query_row(
        "SELECT data ->> '$.tab_preferences.account_sidebar_tab' FROM sessions WHERE id = ?",
        [id],
        |row| row.get(0),
    )?)
}

pub fn set_account_tab(db: &Connection, id: Id, tab: &str) -> Result<()> {
    db.execute(
        "UPDATE sessions SET updated_at = ?3, data = json_patch(coalesce(data, '{}'),
             json_object('tab_preferences', json_object('account_sidebar_tab', ?2))) WHERE id = ?1",
        params![id, tab, now()],
    )?;
    Ok(())
}

/// The account of the last transaction that was added with the form.
pub fn last_account(db: &Connection, id: Id) -> Result<Option<Id>> {
    let account: Option<String> = db.query_row(
        "SELECT data ->> '$.last_account' FROM sessions WHERE id = ?",
        [id],
        |row| row.get(0),
    )?;
    Ok(account.and_then(|account| account.parse().ok()))
}

pub fn set_last_account(db: &Connection, id: Id, account: Id) -> Result<()> {
    db.execute(
        "UPDATE sessions SET updated_at = ?3, data = json_patch(coalesce(data, '{}'),
             json_object('last_account', ?2)) WHERE id = ?1",
        params![id, account.to_string(), now()],
    )?;
    Ok(())
}

/// The account that money left with the last transfer, or else the one of the last transaction.
pub fn last_transfer_account(db: &Connection, id: Id) -> Result<Option<Id>> {
    let account: Option<String> = db.query_row(
        "SELECT coalesce(data ->> '$.last_transfer_account', data ->> '$.last_account') FROM sessions WHERE id = ?",
        [id],
        |row| row.get(0),
    )?;
    Ok(account.and_then(|account| account.parse().ok()))
}

/// Apart from the account of transactions: who moves money from the bank still pays with the card.
pub fn set_last_transfer_account(db: &Connection, id: Id, account: Id) -> Result<()> {
    db.execute(
        "UPDATE sessions SET updated_at = ?3, data = json_patch(coalesce(data, '{}'),
             json_object('last_transfer_account', ?2)) WHERE id = ?1",
        params![id, account.to_string(), now()],
    )?;
    Ok(())
}
