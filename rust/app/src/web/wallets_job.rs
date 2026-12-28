//! Reads what Bitcoin wallets hold, once a week and when somebody asks for it.

use super::{App, okx_job};
use crate::bitcoin::Key;
use crate::clock;
use crate::error::Result;
use crate::explorer;
use crate::id::Id;
use crate::model::account::Account;
use crate::model::bitcoin;
use crate::model::family::Family;
use crate::model::job::Job;
use crate::model::okx;
use crate::model::sync;

pub const KIND: &str = "bitcoin_wallets";
/// How old a reading gets before the schedule reads the wallet again. A little less than a week, so that the same time
/// a week later counts.
const AGE: i64 = 7 * 86_400 - 43_200;

/// With an account in the job only that one, and all kinds of addresses that its keys can have.
pub fn run(app: &App, job: &Job) -> Result<()> {
    let accounts = match job.family {
        Some(family) => vec![(family, job.id_of("account")?)],
        None => app.db.read(bitcoin::accounts)?,
    };
    let is_asked = job.family.is_some();
    let mut problem = None;
    for (_, account) in &accounts {
        for wallet in app.db.read(|db| bitcoin::wallets(db, *account))? {
            // The schedule tries again the next day after a problem, or while files from OKX are not there yet.
            let now = i64::try_from(clock::unix(clock::now())).unwrap_or(i64::MAX);
            let is_due = is_asked
                || wallet.problem.is_some()
                || wallet.read_at.is_none_or(|at| now - at > AGE)
                || (wallet.key == okx::KEY
                    && app.db.read(|db| okx::missing_files(db, *account))? > 0);
            if !is_due {
                continue;
            }
            // Outside of the database, because this takes a while.
            if wallet.key == okx::KEY {
                let read = okx_job::read(app, wallet.id);
                app.db.write(|db| match &read {
                    Ok((scan, partly)) => {
                        bitcoin::save_scan(db, wallet.id, scan)?;
                        match partly {
                            Some(problem) => bitcoin::save_problem(db, wallet.id, problem),
                            None => Ok(()),
                        }
                    }
                    Err(error) => bitcoin::save_problem(db, wallet.id, &error.to_string()),
                })?;
                problem = match read {
                    Ok((_, partly)) => partly.map(Into::into),
                    Err(error) => Some(error),
                }
                .or(problem);
                continue;
            }
            let scan = Key::parse(&wallet.key).map_err(Into::into).and_then(|key| {
                let scripts = match is_asked || wallet.scripts.is_empty() {
                    true => key.scripts,
                    false => &wallet.scripts,
                };
                explorer::scan(&app.config.explorer_url, &key, scripts)
            });
            app.db.write(|db| match &scan {
                Ok(scan) => bitcoin::save_scan(db, wallet.id, scan),
                Err(error) => bitcoin::save_problem(db, wallet.id, &error.to_string()),
            })?;
            problem = scan.err().or(problem);
        }
    }
    if let Some(from) = app.db.read(bitcoin::prices_needed)? {
        match app.prices.bitcoin_history(from) {
            Ok(prices) => app.db.write(|db| bitcoin::save_prices(db, &prices))?,
            Err(message) => problem = Some(message.into()),
        }
    }
    let mut families: Vec<Id> = Vec::new();
    for (family, _) in accounts {
        if !families.contains(&family) {
            apply(app, family)?;
            app.live.changed(family);
            families.push(family);
        }
    }
    problem.map_or(Ok(()), Err)
}

/// Gives the accounts of a household the amount of their wallets, if those decide about it, and their value soon after.
/// All of them, because what is known about one can show that coins of another are not there any more.
pub fn apply(app: &App, family: Id) -> Result<()> {
    let is_new = app.db.write(|db| {
        let family = Family::find(db, family)?;
        let mut is_new = false;
        for account in Account::all_in(db, family.id)? {
            if account.kind.name == "Crypto" {
                is_new |= bitcoin::apply(db, &account, &family)?;
                // Also without another amount, because the past can have changed, or the account follows nothing now.
                sync::update_and_match(db, account.id, &family)?;
            }
        }
        Ok(is_new)
    })?;
    if is_new {
        app.later(
            "bitcoin_prices",
            None,
            Some("bitcoin_prices"),
            &serde_json::Value::Null,
        )?;
    }
    Ok(())
}

impl App {
    pub fn read_wallets_later(&self, family: Id, account: Id) -> Result<()> {
        let key = format!("{KIND} {account}");
        let payload = serde_json::json!({ "account": account.to_string() });
        self.later(KIND, Some(family), Some(&key), &payload)
    }
}
