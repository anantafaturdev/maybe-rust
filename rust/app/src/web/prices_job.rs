//! The hourly new value of Bitcoin and ETF accounts, from the stored amount and the price of now.

use rusqlite::Connection;

use super::App;
use crate::clock;
use crate::db::Pool;
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{Account, Kind};
use crate::model::details::Details;
use crate::model::family::Family;
use crate::model::{sync, valuation};
use crate::money::Amount;
use crate::prices::Prices;

pub fn run(app: &App, kind: &str) -> Result<()> {
    let prices: &Prices = &app.prices;
    let changed = revalue(&app.db, kind, |details| {
        let count = |column| {
            details
                .number(column)
                .ok_or_else(|| "The amount is not a number".to_owned())
        };
        match kind {
            "Crypto" => prices.bitcoin(count("bitcoin_amount")?),
            _ => prices.fund(details.get("symbol"), count("shares")?),
        }
    })?;
    for family in changed {
        app.live.changed(family);
    }
    Ok(())
}

/// The accounts of one kind, in every household, with something in them.
fn accounts(db: &Connection, kind: &str) -> Result<Vec<(Id, Id)>> {
    let (table, column) = match kind {
        "Crypto" => ("cryptos", "bitcoin_amount"),
        _ => ("etfs", "shares"),
    };
    let mut statement = db.prepare(&format!(
        "SELECT a.family_id, a.id FROM accounts a JOIN {table} d ON d.id = a.accountable_id
         WHERE a.accountable_type = ?1 AND d.{column} <> 0 AND coalesce(a.status, '') <> 'pending_deletion'"
    ))?;
    let rows = statement.query_map([kind], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Returns the households in which a value changed. An account without a price keeps its value, the others are
/// still done, and then the job fails.
fn revalue(
    db: &Pool,
    kind: &str,
    price: impl Fn(&Details) -> Result<Amount, String>,
) -> Result<Vec<Id>> {
    let kind = Kind::by_name(kind).ok_or("no such kind of account")?;
    let mut changed: Vec<Id> = Vec::new();
    let mut problem = None;
    for (family_id, id) in db.read(|db| accounts(db, kind.name))? {
        let found = db.read(|db| {
            let Some(account) = Account::find(db, family_id, id)? else {
                return Ok(None);
            };
            let details = Details::load(db, account.kind, account.detail)?;
            Ok(Some((details, Family::find(db, family_id)?)))
        })?;
        let Some((details, family)) = found else {
            continue;
        };
        // Outside of the database, because a site can be slow.
        let value = match price(&details) {
            Ok(value) => value,
            Err(message) => {
                problem = Some(message);
                continue;
            }
        };
        let is_new = db.write(|db| {
            let Some(account) = Account::find(db, family_id, id)? else {
                return Ok(false);
            };
            // Also without a new value, so that today has a balance.
            let is_new = account.balance != value;
            if is_new {
                valuation::set_current(db, &account, value, family.today())?;
            }
            sync::update_and_match(db, account.id, &family)?;
            let now = i64::try_from(clock::unix(clock::now())).unwrap_or(i64::MAX);
            valuation::save_price_time(db, account.id, now)?;
            Ok(is_new)
        })?;
        if is_new && !changed.contains(&family_id) {
            changed.push(family_id);
        }
    }
    match problem {
        Some(problem) => Err(problem.into()),
        None => Ok(changed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::Database;
    use crate::model::account::{self, New};

    #[test]
    fn accounts_follow_the_price() {
        let file = std::env::temp_dir().join(format!("app-prices-{}.sqlite3", std::process::id()));
        let db = Pool::new(Database::create(&file).unwrap());
        let kind = Kind::by_name("Crypto").unwrap();
        let (family, id) = db
            .write(|db| {
                let family = Family::create(db)?;
                let mut details = Details::empty(kind);
                details.change(|column| (column == "bitcoin_amount").then_some("0.5"));
                assert_eq!(details.get("bitcoin_amount"), "0.5");
                let new = New {
                    kind,
                    name: "Coins",
                    subtype: None,
                    currency: "IDR",
                    balance: Amount::plain("100").unwrap(),
                    details: &details,
                };
                let today = Family::find(db, family)?.today();
                Ok((family, account::create(db, family, today, &new)?))
            })
            .unwrap();
        let balance = || {
            let found = db.read(|db| Account::find(db, family, id)).unwrap();
            found.unwrap().balance.to_string()
        };

        let changed = revalue(&db, "Crypto", |details| {
            assert_eq!(details.get("bitcoin_amount"), "0.5");
            Ok(Amount::plain("800").unwrap())
        });
        assert_eq!(changed.unwrap(), [family]);
        assert_eq!(balance(), "800.0");

        let failed = revalue(&db, "Crypto", |_| Err("no price".into()));
        assert_eq!(failed.unwrap_err().to_string(), "no price");
        assert_eq!(balance(), "800.0", "the last value stays");
        drop(db);
        std::fs::remove_file(file).unwrap();
    }
}
