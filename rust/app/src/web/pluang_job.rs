//! Reads Pluang once a day and when somebody asks for it.

use super::App;
use crate::clock;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::model::account::Account;
use crate::model::family::Family;
use crate::model::job::Job;
use crate::model::pluang;
use crate::model::{sync, telegram, valuation};
use crate::money::{Amount, Rate};
use crate::pluang::{self as client, DECIMALS, Failure};

pub const KIND: &str = "pluang";
const SIGN_IN_AGAIN: &str = "Sign in to Pluang again";

/// With a household in the job only that one.
pub fn run(app: &App, job: &Job) -> Result<()> {
    let families = match job.family {
        Some(family) => vec![family],
        None => app.db.read(pluang::families)?,
    };
    let mut problem = None;
    for family in families {
        let read = read(app, family);
        // Also if Pluang could not be read, so that the history does not stand still.
        let priced = prices(app, family);
        if let Err(error) = read.and(priced) {
            problem = Some(error);
        }
        apply(app, family)?;
        app.live.changed(family);
    }
    problem.map_or(Ok(()), Err)
}

fn read(app: &App, family: Id) -> Result<()> {
    let Some(link) = app.db.read(|db| pluang::connection(db, family))? else {
        return Ok(());
    };
    let url = &app.config.pluang_url;
    let tokens = match client::renew(url, &link.client, &link.secret, &link.refresh) {
        Ok(tokens) => tokens,
        Err(Failure::SignedOut) => {
            app.db.write(|db| {
                // Told once, not every day.
                if !link.is_signed_out {
                    tell(app, db)?;
                }
                pluang::save_problem(db, family, SIGN_IN_AGAIN, true)
            })?;
            return Ok(());
        }
        Err(Failure::Other(error)) => return fail(app, family, error),
    };
    // At once, because the old one does not work any more.
    app.db
        .write(|db| pluang::save_refresh(db, family, &link.client, &tokens.refresh))?;
    let reading = match client::read(url, &tokens.access) {
        Ok(reading) => reading,
        Err(error) => return fail(app, family, error),
    };
    let at = i64::try_from(clock::unix(clock::now())).unwrap_or(i64::MAX);
    app.db
        .write(|db| pluang::save_reading(db, family, &reading, at))
}

/// The past prices of the shares that were traded.
fn prices(app: &App, family: Id) -> Result<()> {
    for (symbol, from) in app.db.read(|db| pluang::traded(db, family))? {
        let prices = app.prices.share_history(&symbol, from)?;
        app.db
            .write(|db| pluang::save_prices(db, &symbol, &prices))?;
    }
    Ok(())
}

fn fail(app: &App, family: Id, error: Error) -> Result<()> {
    app.db
        .write(|db| pluang::save_problem(db, family, &error.to_string(), false))?;
    Err(error)
}

/// Through the bot, if there is one.
fn tell(app: &App, db: &rusqlite::Connection) -> Result<()> {
    let Ok(Some(settings)) = &app.config.telegram else {
        return Ok(());
    };
    for &chat in &settings.allowed {
        let text = "Pluang signed the finance app out. Your shares stay as they are until you sign in again, \
                    in the tab \"Pluang\" of the ETF account.";
        telegram::announce(db, settings.bot, chat, text, None)?;
    }
    Ok(())
}

/// Gives the accounts that follow Pluang their shares, their value soon after, and everybody their right past.
pub fn apply(app: &App, family: Id) -> Result<()> {
    let is_new = app.db.write(|db| {
        let family = Family::find(db, family)?;
        let mut is_new = false;
        for account in Account::all_in(db, family.id)? {
            if account.kind.name != "Etf" {
                continue;
            }
            if pluang::is_following(db, account.id)? {
                let symbol = pluang::symbol(db, &account)?;
                if let Some(position) = pluang::position(db, &family, &symbol)? {
                    // Cut to six decimals, which is what the app keeps.
                    let micro = position.units / 10_i64.pow(DECIMALS - 6);
                    let changed = db.execute(
                        "UPDATE etfs SET shares = ?2 WHERE id = ?1 AND shares IS NOT ?2",
                        rusqlite::params![account.detail, micro],
                    )?;
                    is_new |= changed > 0;
                    if micro == 0 && !account.balance.is_zero() {
                        valuation::set_current(db, &account, Amount::ZERO, family.today())?;
                    }
                }
            }
            sync::update_and_match(db, account.id, &family)?;
        }
        Ok(is_new)
    })?;
    if is_new {
        app.later(
            "etf_prices",
            None,
            Some("etf_prices"),
            &serde_json::Value::Null,
        )?;
    }
    Ok(())
}

/// What the form of an account shows for so many shares.
pub fn shares(units: i64) -> Rate {
    Rate::of_units(units / 10_i64.pow(DECIMALS - 6), 6)
}

impl App {
    pub fn read_pluang_later(&self, family: Id) -> Result<()> {
        let key = format!("{KIND} {family}");
        self.later(KIND, Some(family), Some(&key), &serde_json::Value::Null)
    }
}
