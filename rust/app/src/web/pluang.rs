//! The tab of an ETF account that follows Pluang.

use askama::Template;
use axum::response::Response;
use rusqlite::Connection;

use super::access::missing;
use super::request::{Current, Request, redirect};
use super::{pluang_job, ui};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::Account;
use crate::model::family::Family;
use crate::model::pluang::{self, Event, Link, Position};
use crate::model::{bitcoin, job, valuation};
use crate::money::{Amount, Currency};
use crate::pluang::{self as client, Failure};

/// Whether an account can follow Pluang. Shares only have a price in rupiah.
pub fn has_pluang(account: &Account) -> bool {
    account.kind.name == "Etf" && account.currency == bitcoin::CURRENCY
}

#[derive(Template)]
#[template(path = "accounts/pluang.html")]
pub struct Panel {
    account: Id,
    currency: Currency,
    timezone: Option<String>,
    symbol: String,
    link: Option<Link>,
    /// The page of Pluang, while a sign-in is not finished.
    sign_in_page: Option<String>,
    pub position: Option<Position>,
    pub is_following: bool,
    is_reading: bool,
    /// When the price behind the value was looked up.
    price_at: Option<i64>,
    /// The shares that the account counts with now.
    stored: String,
    balance: Amount,
}

impl Panel {
    pub fn load(db: &Connection, account: &Account, family: &Family, url: &str) -> Result<Self> {
        let details = crate::model::details::Details::load(db, account.kind, account.detail)?;
        let symbol = details.get("symbol").to_owned();
        let signin = pluang::signin(db, family.id)?;
        Ok(Self {
            account: account.id,
            currency: Currency::new(&account.currency, &family.locale),
            timezone: family.timezone.clone(),
            link: pluang::connection(db, family.id)?,
            sign_in_page: signin.map(|signin| client::sign_in_page(url, &signin)),
            position: pluang::position(db, family, &symbol)?,
            is_following: pluang::is_following(db, account.id)?,
            is_reading: job::is_waiting(db, family.id, &format!(r#"["{}"]"#, pluang_job::KIND))?,
            price_at: match pluang::is_following(db, account.id)? {
                true => valuation::price_time(db, account.id)?,
                false => None,
            },
            stored: details.get("shares").to_owned(),
            balance: account.balance,
            symbol,
        })
    }

    fn shares(&self, units: &i64) -> String {
        pluang_job::shares(*units).to_string()
    }

    fn money(&self, amount: &Amount) -> String {
        amount.shown(&self.currency)
    }

    /// What one share cost.
    fn average(&self, position: &Position) -> String {
        let per_share = match position.units {
            0 => Amount::ZERO,
            units => position.cost.part(1_000_000_000, units).round_to_whole(),
        };
        self.money(&per_share)
    }

    fn profit(&self, position: &Position) -> crate::model::series::Trend<'_> {
        // What the account shows only counts these shares once it follows them.
        crate::model::series::Trend::new(position.cost, self.balance, &self.currency)
    }

    fn transactions_checked(&self, link: &Link) -> Option<String> {
        ui::moment(link.read_at?, self.timezone.as_deref())
    }

    fn price_updated(&self) -> Option<String> {
        ui::moment(self.price_at?, self.timezone.as_deref())
    }

    fn day(&self, event: &Event) -> String {
        ui::long_date(event.date)
    }

    fn change(&self, event: &Event) -> String {
        let sign = if event.units < 0 { "-" } else { "+" };
        format!("{sign}{}", self.shares(&event.units.abs()))
    }
}

/// The account in the address, if it can follow Pluang.
fn find(request: &Request, family: Id) -> Result<Option<Account>> {
    let Ok(id) = request.text("id").parse::<Id>() else {
        return Ok(None);
    };
    let found = request.app.db.read(|db| Account::find(db, family, id))?;
    Ok(found.filter(has_pluang))
}

fn page_of(account: Id) -> String {
    format!("/accounts/{account}?tab=pluang")
}

/// Starts a sign-in. The page then has the link to Pluang.
pub fn connect(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let Some(account) = find(request, family)? else {
        return missing(request, current);
    };
    match client::register(&request.app.config.pluang_url) {
        Ok(signin) => request
            .app
            .db
            .write(|db| pluang::save_signin(db, family, &signin))?,
        Err(error) => request.alert(&error.to_string()),
    }
    redirect(&page_of(account.id))
}

/// Takes the address that Pluang sent the browser to.
pub fn finish(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let Some(account) = find(request, family)? else {
        return missing(request, current);
    };
    let Some(signin) = request.app.db.read(|db| pluang::signin(db, family))? else {
        return missing(request, current);
    };
    let Some(code) = client::code_in(request.text("pluang[address]"), &signin) else {
        request.alert(
            "That is not the address of this sign-in. Copy the whole address after signing in",
        );
        return redirect(&page_of(account.id));
    };
    match client::finish(&request.app.config.pluang_url, &signin, &code) {
        Ok(tokens) => {
            request
                .app
                .db
                .write(|db| pluang::save_connection(db, family, &signin, &tokens.refresh))?;
            request.app.read_pluang_later(family)?;
            request.notice("Pluang connected. Reading your shares takes a moment");
        }
        Err(Failure::SignedOut) => {
            request.alert("Pluang did not accept this address. It works only once, and not for long. Sign in again");
        }
        Err(Failure::Other(error)) => request.alert(&error.to_string()),
    }
    redirect(&page_of(account.id))
}

pub fn read(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let Some(account) = find(request, family)? else {
        return missing(request, current);
    };
    request.app.read_pluang_later(family)?;
    redirect(&page_of(account.id))
}

/// From now on the shares of the account are those at Pluang.
pub fn follow(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let Some(account) = find(request, family.id)? else {
        return missing(request, current);
    };
    let is_ready = request.app.db.write(|db| {
        let symbol = pluang::symbol(db, &account)?;
        let is_ready = pluang::position(db, family, &symbol)?.is_some();
        if is_ready {
            pluang::follow(db, account.id)?;
        }
        Ok(is_ready)
    })?;
    if is_ready {
        pluang_job::apply(&request.app, family.id)?;
        request.notice("This account now follows Pluang");
    } else {
        request.alert("Pluang has not told about these shares yet");
    }
    redirect(&page_of(account.id))
}

/// For the whole household. Every account keeps the shares that it has.
pub fn disconnect(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let Some(account) = find(request, family)? else {
        return missing(request, current);
    };
    if let Some(link) = request.app.db.read(|db| pluang::connection(db, family))? {
        let url = &request.app.config.pluang_url;
        client::revoke(url, &link.client, &link.secret, &link.refresh);
    }
    request.app.db.write(|db| pluang::disconnect(db, family))?;
    pluang_job::apply(&request.app, family)?;
    request.notice("Pluang disconnected");
    redirect(&page_of(account.id))
}
