//! Questions to the database and changes to it, by subject. Everything that changes more than one row must be
//! called inside `Pool::write`, so that it happens completely or not at all.

pub mod account;
pub mod activity;
pub mod assistant;
pub mod attachment;
pub mod balance;
pub mod balance_sheet;
pub mod bca;
pub mod bill;
pub mod bitcoin;
pub mod budget;
pub mod cashflow;
pub mod category;
pub mod chat;
pub mod claims;
pub mod comparison;
pub mod deleted;
pub mod details;
pub mod edited;
pub mod enrich;
pub mod entry;
pub mod exchange_rate;
pub mod expense;
pub mod family;
pub mod gmail;
pub mod health;
pub mod holding;
pub mod household;
pub mod insight;
pub mod invitation;
pub mod job;
pub mod label;
pub mod merchant;
pub mod notification;
pub mod okx;
pub mod options;
pub mod period;
pub mod pluang;
pub mod rule;
pub mod series;
pub mod session;
pub mod setting;
pub mod sync;
pub mod syncs;
pub mod telegram;
pub mod telegram_tools;
pub mod transaction;
pub mod transfer;
pub mod typical_month;
pub mod user;
pub mod valuation;

use jiff::civil::Date;
use rusqlite::Row;
use rusqlite::types::{FromSqlError, Type};

use crate::clock;

/// The current time, in the form that the database stores.
fn now() -> String {
    clock::timestamp(clock::now())
}

fn to_date(row: &Row<'_>, column: usize) -> rusqlite::Result<Date> {
    let text = row.get_ref(column)?.as_str()?;
    text.parse().map_err(|_| {
        let error = Box::new(FromSqlError::InvalidType);
        rusqlite::Error::FromSqlConversionFailure(column, Type::Text, error)
    })
}
