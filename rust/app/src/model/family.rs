//! A household: the people who share their accounts.

use rusqlite::{Connection, params};

use super::now;
use crate::error::Result;
use crate::id::Id;

pub struct Family {
    pub id: Id,
    pub name: Option<String>,
    pub currency: String,
    pub locale: String,
    pub country: String,
    pub date_format: String,
}

impl Family {
    pub fn find(db: &Connection, id: Id) -> Result<Self> {
        Ok(db.query_row(
            "SELECT id, name, coalesce(currency, 'USD'), coalesce(locale, 'en'), coalesce(country, 'US'),
                    coalesce(date_format, '%m-%d-%Y')
             FROM families WHERE id = ?",
            [id],
            |row| {
                Ok(Self {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    currency: row.get(2)?,
                    locale: row.get(3)?,
                    country: row.get(4)?,
                    date_format: row.get(5)?,
                })
            },
        )?)
    }

    pub fn create(db: &Connection) -> Result<Id> {
        Ok(db.query_row(
            "INSERT INTO families (created_at, updated_at) VALUES (?1, ?1) RETURNING id",
            params![now()],
            |row| row.get(0),
        )?)
    }
}
