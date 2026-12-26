//! Adding what is in the rows of an import to the household, and taking it away again.

use std::collections::hash_map::Entry as Slot;
use std::collections::{HashMap, HashSet};

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::{Import, Row, Step, Type, parse_date};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{self, Account, Kind};
use crate::model::details::Details;
use crate::model::entry::{self, Entry};
use crate::model::family::Family;
use crate::model::{attachment, now};
use crate::money::{Amount, Rate};

impl Import {
    /// Adds everything to the household. The balances have to be calculated afterwards. Must run inside one write, so
    /// that it happens completely or not at all.
    pub fn publish(&self, db: &Connection, family: &Family) -> Result<()> {
        let today = family.today();
        if self.row_count(db)? > self.kind.max_rows() {
            return Err(self.too_many_rows());
        }
        if !self.is_publishable(db, today)? {
            return Err("The import has rows or assignments that are not finished.".into());
        }
        let ids = self.create_mappables(db, family)?;
        match self.kind {
            Type::Account => self.publish_accounts(db, family, today)?,
            _ => self.publish_entries(db, &ids)?,
        }
        Ok(())
    }

    /// Creates what the assignments say is new. Returns what each value of the file stands for.
    fn create_mappables(
        &self,
        db: &Connection,
        family: &Family,
    ) -> Result<HashMap<(&'static str, String), Id>> {
        let mut ids = HashMap::new();
        for mapping in self.mappings(db)? {
            let mut mappable = mapping.mappable;
            if mappable.is_none() && mapping.create_when_empty && !mapping.key.is_empty() {
                let existing = |table: &str| -> Result<Option<Id>> {
                    Ok(db
                        .query_row(
                            &format!(
                                "SELECT id FROM {table} WHERE family_id = ?1 AND name = ?2 LIMIT 1"
                            ),
                            params![self.family, mapping.key],
                            |row| row.get(0),
                        )
                        .optional()?)
                };
                mappable = match mapping.step {
                    Step::Category | Step::Tag => {
                        let table = if mapping.step == Step::Tag {
                            "tags"
                        } else {
                            "categories"
                        };
                        match existing(table)? {
                            Some(id) => Some(id),
                            None => Some(db.query_row(
                                &format!(
                                    "INSERT INTO {table} (family_id, name, created_at, updated_at)
                                          VALUES (?1, ?2, ?3, ?3) RETURNING id"
                                ),
                                params![self.family, mapping.key, now()],
                                |row| row.get(0),
                            )?),
                        }
                    }
                    Step::Account => match existing("accounts")? {
                        Some(id) => Some(id),
                        None => Some(self.new_account(db, family, &mapping.key)?),
                    },
                    Step::AccountType => None,
                };
                db.execute(
                    "UPDATE import_mappings SET mappable_id = ?2, mappable_type = ?3, updated_at = ?4 WHERE id = ?1",
                    params![mapping.id, mappable, mapping.step.table().map(|t| t.1), now()],
                )?;
            }
            if let Some(mappable) = mappable {
                ids.insert((mapping.step.name(), mapping.key), mappable);
            }
        }
        Ok(ids)
    }

    /// An empty cash account. Its balance follows from the transactions.
    fn new_account(&self, db: &Connection, family: &Family, name: &str) -> Result<Id> {
        let kind = Kind::by_name("Depository").ok_or("no cash accounts")?;
        let new = account::New {
            kind,
            name,
            subtype: None,
            currency: &family.currency,
            balance: Amount::ZERO,
            details: &Details::empty(kind),
            is_draft: false,
        };
        let id = account::create(db, self.family, family.today(), &new)?;
        db.execute(
            "UPDATE accounts SET import_id = ?2 WHERE id = ?1",
            params![id, self.id],
        )?;
        Ok(id)
    }

    fn publish_accounts(&self, db: &Connection, family: &Family, today: Date) -> Result<()> {
        let mappings = self.mappings(db)?;
        self.each_row(db, |row| {
            let key = row.get("entity_type");
            let kind = mappings
                .iter()
                .find(|m| m.step == Step::AccountType && m.key == key)
                .and_then(|m| Kind::by_name(&m.value))
                .ok_or("an account type is not assigned")?;
            let new = account::New {
                kind,
                name: row.get("name"),
                subtype: None,
                currency: row.get("currency"),
                balance: Amount::plain(row.get("amount")).unwrap_or(Amount::ZERO),
                details: &Details::empty(kind),
                is_draft: false,
            };
            let id = account::create(db, family.id, today, &new)?;
            db.execute(
                "UPDATE accounts SET import_id = ?2 WHERE id = ?1",
                params![id, self.id],
            )?;
            Ok(())
        })
    }

    fn publish_entries(
        &self,
        db: &Connection,
        ids: &HashMap<(&'static str, String), Id>,
    ) -> Result<()> {
        let mut accounts: HashMap<Id, Account> = HashMap::new();
        self.each_row(db, |row| {
            let account = match self.account {
                Some(account) => account,
                None => *ids
                    .get(&(Step::Account.name(), row.get("account").to_owned()))
                    .ok_or("an account is not assigned")?,
            };
            let account = match accounts.entry(account) {
                Slot::Occupied(known) => known.into_mut(),
                Slot::Vacant(empty) => {
                    let found = Account::find(db, self.family, account)?;
                    empty.insert(found.ok_or("the account is gone")?)
                }
            };
            let date = parse_date(row.get("date"), self.setting("date_format"))
                .ok_or("a date cannot be read")?;
            if self.kind == Type::Trade {
                return self.publish_trade(db, &row, account, date);
            }
            let amount = Amount::plain(row.get("amount")).ok_or("an amount cannot be read")?;
            let new = entry::New {
                account: account.id,
                date,
                name: row.get("name"),
                amount: self.signed(&row, amount),
                currency: row.get("currency"),
            };
            let (entry, transaction) = new.transaction(db, "standard")?;
            let notes = row.get("notes");
            db.prepare_cached("UPDATE entries SET import_id = ?2, notes = ?3 WHERE id = ?1")?
                .execute(params![entry, self.id, (!notes.is_empty()).then_some(notes)])?;
            let category = ids.get(&(Step::Category.name(), row.get("category").to_owned()));
            if let Some(category) = category {
                db.prepare_cached("UPDATE transactions SET category_id = ?2 WHERE id = ?1")?
                    .execute(params![transaction, category])?;
            }
            let mut added = HashSet::new();
            for tag in row.tags() {
                if let Some(tag) = ids.get(&(Step::Tag.name(), tag))
                    && added.insert(*tag)
                {
                    db.prepare_cached(
                        "INSERT INTO taggings (tag_id, taggable_type, taggable_id, created_at, updated_at)
                         VALUES (?1, 'Transaction', ?2, ?3, ?3)",
                    )?
                    .execute(params![tag, transaction, now()])?;
                }
            }
            Ok(())
        })
    }

    fn publish_trade(
        &self,
        db: &Connection,
        row: &Row,
        account: &Account,
        date: Date,
    ) -> Result<()> {
        let quantity = row.get("qty");
        let (is_negative, digits) = match quantity.strip_prefix('-') {
            Some(digits) => (true, digits),
            None => (false, quantity),
        };
        let count = Rate::parse(digits)
            .and_then(|count| count.units(4))
            .ok_or("a quantity cannot be read")?;
        let count = if is_negative { -count } else { count };
        let price = Amount::plain(row.get("price")).ok_or("a price cannot be read")?;
        let flipped = if self.setting("signage_convention") == "inflows_negative" {
            -count
        } else {
            count
        };
        let currency = match row.get("currency") {
            "" => &account.currency,
            currency => currency,
        };
        let ticker = row.get("ticker").to_uppercase();
        let new = entry::New {
            account: account.id,
            date,
            name: row.get("name"),
            amount: entry::value(flipped, price)?,
            currency,
        };
        let security = security(db, &ticker)?;
        let entry = new.trade(db, security, count, price)?;
        db.prepare_cached("UPDATE entries SET import_id = ?2 WHERE id = ?1")?
            .execute(params![entry, self.id])?;
        Ok(())
    }

    /// The amount of a transaction: money that comes in is negative.
    fn signed(&self, row: &Row, amount: Amount) -> Amount {
        if self.setting("amount_type_strategy") == "custom_column" {
            if row.get("entity_type") == self.setting("amount_type_inflow_value") {
                -amount
            } else {
                amount
            }
        } else if self.setting("signage_convention") == "inflows_positive" {
            -amount
        } else {
            amount
        }
    }

    /// Removes what publishing added: the accounts and the entries. Categories and tags stay, as in the Rails app.
    /// Returns the keys of stored files to remove.
    pub fn revert(&self, db: &Connection) -> Result<Vec<String>> {
        let mut files = Vec::new();
        let ids = |sql: &str| -> Result<Vec<Id>> {
            let mut statement = db.prepare(sql)?;
            let rows = statement.query_map([self.id], |row| row.get(0))?;
            Ok(rows.collect::<rusqlite::Result<_>>()?)
        };
        for account in ids("SELECT id FROM accounts WHERE import_id = ?")? {
            if let Some(account) = Account::find(db, self.family, account)? {
                files.extend(attachment::detach(db, "Account", account.id, None)?);
                account.delete(db)?;
            }
        }
        for entry in ids("SELECT id FROM entries WHERE import_id = ?")? {
            if let Some(entry) = Entry::find(db, self.family, entry)? {
                entry.delete(db)?;
            }
        }
        // The assignments to accounts that are gone are found again.
        self.sync_mappings(db)?;
        Ok(files)
    }
}

/// The security with this ticker. A new one is "offline": nobody looks for its prices.
fn security(db: &Connection, ticker: &str) -> Result<Id> {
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
