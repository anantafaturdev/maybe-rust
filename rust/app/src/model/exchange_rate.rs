//! Exchange rates that were fetched earlier.

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::to_date;
use crate::error::Result;
use crate::money::Rate;

/// The rate of exactly this day. Without one the amount counts as if it were in the other currency, like in the
/// Rails app.
pub fn on(db: &Connection, from: &str, to: &str, date: Date) -> Result<Rate> {
    if from == to {
        return Ok(Rate::ONE);
    }
    let found = db
        .query_row(
            "SELECT rate FROM exchange_rates WHERE from_currency = ? AND to_currency = ? AND date = ?",
            params![from, to, date.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(found.unwrap_or(Rate::ONE))
}

/// The rates that are needed to know the latest one on every day of a period.
pub fn during(
    db: &Connection,
    from: &str,
    to: &str,
    start: Date,
    end: Date,
) -> Result<Vec<(Date, Rate)>> {
    if from == to {
        return Ok(Vec::new());
    }
    let mut statement = db.prepare(
        "SELECT date, rate FROM exchange_rates
         WHERE from_currency = ?1 AND to_currency = ?2 AND date <= ?4 AND date >= coalesce(
             (SELECT max(date) FROM exchange_rates WHERE from_currency = ?1 AND to_currency = ?2 AND date <= ?3), ?3)
         ORDER BY date",
    )?;
    let rows = statement.query_map(
        params![from, to, start.to_string(), end.to_string()],
        |row| Ok((to_date(row, 0)?, row.get(1)?)),
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
