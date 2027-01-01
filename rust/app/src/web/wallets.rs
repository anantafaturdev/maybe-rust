//! The wallets of a Bitcoin account: the part of its page, and the dialogs to add one and to say what a transaction
//! was.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use rusqlite::Connection;

use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use super::{ui, wallets_job};
use crate::bitcoin::Key;
use crate::error::Result;
use crate::id::Id;
use crate::model::account::Account;
use crate::model::bitcoin::{self, Event, Kind, Other, Position, Wallet};
use crate::model::family::Family;
use crate::model::{job, okx, period, valuation};
use crate::money::{Amount, Currency};

const BREADCRUMBS: &[&str] = &["Home", "Accounts"];
const USUAL_NAME: &str = "Wallet";

/// Whether an account can have wallets. Their coins only have a price in rupiah.
pub fn has_wallets(account: &Account) -> bool {
    account.kind.name == "Crypto" && account.currency == bitcoin::CURRENCY
}

#[derive(Template)]
#[template(path = "accounts/wallets.html")]
pub struct Panel {
    account: Id,
    currency: Currency,
    timezone: Option<String>,
    wallets: Vec<Wallet>,
    pub position: Position,
    /// The wallets decide about the amount of the account.
    pub is_active: bool,
    is_reading: bool,
    /// What the account counts with now, in satoshi.
    stored: i64,
    /// What the coins are worth. None if there is no price yet.
    worth: Option<Amount>,
    /// OKX can be connected.
    offers_okx: bool,
    /// Files with older trades that OKX still has to make.
    missing_files: i64,
    /// When the price behind the profit or loss was looked up.
    price_at: Option<i64>,
}

impl Panel {
    pub fn load(
        db: &Connection,
        account: &Account,
        family: &Family,
        has_okx: bool,
    ) -> Result<Self> {
        let is_active = bitcoin::is_active(db, account.id)?;
        let position = bitcoin::position(db, account.id, family)?;
        Ok(Self {
            account: account.id,
            currency: Currency::new(&account.currency, &family.locale),
            timezone: family.timezone.clone(),
            wallets: bitcoin::wallets(db, account.id)?,
            is_active,
            is_reading: job::is_waiting(db, family.id, &format!(r#"["{}"]"#, wallets_job::KIND))?,
            stored: bitcoin::stored_amount(db, account)?,
            worth: match is_active {
                true => Some(account.balance),
                false => bitcoin::worth(db, position.amount, family.today())?,
            },
            position,
            offers_okx: has_okx && okx::is_offered(db, family.id)?,
            missing_files: okx::missing_files(db, account.id)?,
            // Before the account follows its wallets, the price is the one of a past day.
            price_at: match is_active {
                true => valuation::price_time(db, account.id)?,
                false => None,
            },
        })
    }

    /// When the transactions of all wallets were read: the one that was read the longest ago.
    fn transactions_checked(&self) -> Option<String> {
        let oldest = self
            .wallets
            .iter()
            .filter_map(|wallet| wallet.read_at)
            .min()?;
        ui::moment(oldest, self.timezone.as_deref())
    }

    fn price_updated(&self) -> Option<String> {
        ui::moment(self.price_at?, self.timezone.as_deref())
    }

    fn has_problem(&self) -> bool {
        self.wallets.iter().any(|wallet| wallet.problem.is_some())
    }

    fn was_read(&self) -> bool {
        self.wallets.iter().any(|wallet| wallet.read_at.is_some())
    }

    fn coins(&self, satoshi: &i64) -> String {
        format!("{} BTC", bitcoin::coins(*satoshi))
    }

    fn money(&self, amount: &Amount) -> String {
        amount.shown(&self.currency)
    }

    fn average(&self) -> String {
        self.position
            .average()
            .round_to_whole()
            .shown(&self.currency)
    }

    fn profit(&self) -> Option<crate::model::series::Trend<'_>> {
        let trend =
            |worth| crate::model::series::Trend::new(self.position.cost, worth, &self.currency);
        self.worth.map(trend)
    }

    fn read_at(&self, wallet: &Wallet) -> String {
        let time = wallet
            .read_at
            .and_then(|at| jiff::Timestamp::from_second(at).ok());
        time.map_or(String::new(), |time| {
            let day = period::day_of(time, self.timezone.as_deref());
            format!("Checked {}", ui::long_date(day))
        })
    }

    fn day(&self, event: &Event) -> String {
        ui::long_date(event.date)
    }

    fn title(&self, event: &Event) -> &'static str {
        let is_order = event.txid.starts_with("okx-o");
        match event.kind {
            _ if event.txid == okx::REST => "Not explained by OKX",
            Kind::Bought if is_order => "Bought at OKX",
            Kind::Gone(_) if is_order => "Sold at OKX",
            Kind::Bought => "Received",
            Kind::Returned => "From your other wallet",
            Kind::Gone(_) => "Sent",
            Kind::Away => "Moved to your other wallet",
            Kind::Passed(_) => "Moved to your other account",
            Kind::Inherited => "From your other account",
            Kind::Internal => "Between your wallets",
        }
    }

    /// The amount with its direction. Of a transaction between known wallets only the fee is worth telling.
    fn change(&self, event: &Event) -> String {
        match event.kind {
            Kind::Internal => format!("Fee {}", self.coins(&event.fee)),
            _ if event.is_incoming() => format!("+{}", self.coins(&event.amount)),
            _ => format!("-{}", self.coins(&event.amount)),
        }
    }

    /// The money of coins that were bought or sold.
    fn value(&self, event: &Event) -> String {
        match (event.kind, event.paid.or(event.told), event.worth) {
            (Kind::Bought | Kind::Gone(_), Some(paid), _) => self.money(&paid),
            (Kind::Bought | Kind::Gone(_), None, Some(worth)) => {
                format!("{} (estimated)", self.money(&worth))
            }
            (Kind::Bought | Kind::Gone(_), None, None) => "No price yet".into(),
            _ => String::new(),
        }
    }
}

/// The account in the address, if it can have wallets.
fn find(db: &Connection, request: &Request, family: Id) -> Result<Option<Account>> {
    let Ok(id) = request.text("id").parse::<Id>() else {
        return Ok(None);
    };
    Ok(Account::find(db, family, id)?.filter(has_wallets))
}

fn page_of(account: Id) -> String {
    format!("/accounts/{account}?tab=wallets")
}

#[derive(Template)]
#[template(path = "accounts/new_wallet.html")]
struct NewWallet {
    account: Id,
    name: String,
    problem: &'static str,
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let account = request
        .app
        .db
        .read(|db| find(db, request, current.family.id))?;
    let Some(account) = account else {
        return missing(request, current);
    };
    let form = NewWallet {
        account: account.id,
        name: String::new(),
        problem: "",
    };
    show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form)
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let Some(account) = request.app.db.read(|db| find(db, request, family))? else {
        return missing(request, current);
    };
    let name: String = request
        .text("wallet[name]")
        .trim()
        .chars()
        .take(80)
        .collect();
    let key = request.text("wallet[key]").trim();
    let problem = match Key::parse(key) {
        Err(problem) => problem,
        Ok(_) => {
            let name = if name.is_empty() { USUAL_NAME } else { &name };
            let is_new = request
                .app
                .db
                .write(|db| bitcoin::add_wallet(db, account.id, name, key))?;
            if is_new {
                ""
            } else {
                "This wallet is there already"
            }
        }
    };
    if !problem.is_empty() {
        // The key is not sent back, because it could be a private one.
        let form = NewWallet {
            account: account.id,
            name,
            problem,
        };
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return show_dialog(request, current, status, BREADCRUMBS, &form);
    }
    request.app.read_wallets_later(family, account.id)?;
    request.notice("Wallet added. Reading its transactions can take a few minutes");
    redirect(&page_of(account.id))
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let account = request.app.db.read(|db| find(db, request, family))?;
    let (Some(account), Ok(wallet)) = (account, request.text("wallet").parse::<Id>()) else {
        return missing(request, current);
    };
    request
        .app
        .db
        .write(|db| bitcoin::remove_wallet(db, account.id, wallet))?;
    wallets_job::apply(&request.app, family)?;
    request.notice("Wallet removed");
    redirect(&page_of(account.id))
}

/// Follows the account at OKX whose key is in the settings.
pub fn connect_okx(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let Some(account) = request.app.db.read(|db| find(db, request, family))? else {
        return missing(request, current);
    };
    let is_added = request.app.config.okx.is_some()
        && request.app.db.write(|db| {
            Ok(okx::is_offered(db, family)?
                && bitcoin::add_wallet(db, account.id, "OKX", okx::KEY)?)
        })?;
    if !is_added {
        return missing(request, current);
    }
    request.app.read_wallets_later(family, account.id)?;
    request.notice("OKX connected. Reading your trades can take a few minutes");
    redirect(&page_of(account.id))
}

/// Reads the wallets again.
pub fn read(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let Some(account) = request.app.db.read(|db| find(db, request, family))? else {
        return missing(request, current);
    };
    request.app.read_wallets_later(family, account.id)?;
    request.notice("Reading your wallets. This can take a few minutes");
    redirect(&page_of(account.id))
}

/// From now on, the wallets decide about the amount of the account.
pub fn activate(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let Some(account) = request.app.db.read(|db| find(db, request, family))? else {
        return missing(request, current);
    };
    let is_ready = request.app.db.write(|db| {
        let wallets = bitcoin::wallets(db, account.id)?;
        // One that was never read would be missing in the amount.
        let is_ready = !wallets.is_empty() && wallets.iter().all(|wallet| wallet.read_at.is_some());
        if is_ready {
            bitcoin::activate(db, account.id)?;
        }
        Ok(is_ready)
    })?;
    if is_ready {
        wallets_job::apply(&request.app, family)?;
        request.notice("This account now follows your wallets");
    } else {
        request.alert("Wait until all wallets were read");
    }
    redirect(&page_of(account.id))
}

#[derive(Template)]
#[template(path = "accounts/bitcoin_event.html")]
struct Form {
    account: Id,
    event: Event,
    currency: Currency,
    other: Other,
    paid: String,
    problem: &'static str,
}

impl Form {
    fn title(&self) -> &'static str {
        match self.event.is_incoming() {
            true => "Received bitcoin",
            false => "Sent bitcoin",
        }
    }

    fn options(&self) -> Vec<(&'static str, &'static str)> {
        let (stranger, own) = match self.event.is_incoming() {
            true => (
                "Bought, or from somebody else",
                "Came back from a wallet that is not in this app",
            ),
            false => (
                "Sold, spent or given away",
                "Moved to a wallet of mine that is not in this app",
            ),
        };
        let mut options = vec![(Other::Stranger.name(), stranger), (Other::Own.name(), own)];
        if !self.event.is_incoming() {
            let account = "Moved to another Bitcoin account in this app";
            options.push((Other::Account.name(), account));
        }
        options
    }

    fn selected(&self) -> &'static str {
        self.other.name()
    }

    fn paid_label(&self) -> &'static str {
        match self.event.is_incoming() {
            true => "What you paid, with fees",
            false => "What you got for it",
        }
    }

    fn about(&self) -> String {
        format!(
            "{} BTC on {}",
            bitcoin::coins(self.event.amount),
            ui::long_date(self.event.date)
        )
    }

    /// Where the amount comes from if nothing is typed.
    fn source(&self) -> &'static str {
        match self.event.told {
            Some(_) => "what OKX says",
            None => "the price of that day",
        }
    }

    fn is_on_chain(&self) -> bool {
        !self.event.txid.starts_with("okx-")
    }

    fn estimate(&self) -> String {
        self.event
            .told
            .or(self.event.worth)
            .map_or(String::new(), |worth| worth.shown(&self.currency))
    }
}

/// The transaction in the address, with what is known about it. None if there is nothing to say about it.
fn load(request: &Request, current: &Current) -> Result<Option<Form>> {
    let family = &current.family;
    request.app.db.read(|db| {
        let Some(account) = find(db, request, family.id)? else {
            return Ok(None);
        };
        let events = bitcoin::position(db, account.id, family)?.events;
        let event = bitcoin::find(events, request.text("txid"));
        let Some(event) = event.filter(Event::is_open) else {
            return Ok(None);
        };
        let currency = Currency::new(&account.currency, &family.locale);
        Ok(Some(Form {
            account: account.id,
            other: match event.kind {
                Kind::Returned | Kind::Away => Other::Own,
                Kind::Passed(_) => Other::Account,
                _ => Other::Stranger,
            },
            paid: event
                .paid
                .map_or(String::new(), |paid| paid.in_field(&currency)),
            event,
            currency,
            problem: "",
        }))
    })
}

pub fn edit_event(request: &mut Request, current: &Current) -> Result<Response> {
    match load(request, current)? {
        Some(form) => show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form),
        None => missing(request, current),
    }
}

pub fn update_event(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(mut form) = load(request, current)? else {
        return missing(request, current);
    };
    form.other = Other::by_name(request.text("event[other]")).unwrap_or(Other::Stranger);
    form.paid = request.text("event[paid]").trim().to_owned();
    // Coins that only move are not paid for.
    let is_typed = form.other == Other::Stranger && !form.paid.is_empty();
    let paid = Amount::plain(&form.paid).filter(|paid| is_typed && *paid >= Amount::ZERO);
    if is_typed && paid.is_none() {
        form.problem = "The amount is not a number";
        let status = StatusCode::UNPROCESSABLE_ENTITY;
        return show_dialog(request, current, status, BREADCRUMBS, &form);
    }
    request
        .app
        .db
        .write(|db| bitcoin::save_note(db, form.account, &form.event.txid, form.other, paid))?;
    wallets_job::apply(&request.app, current.family.id)?;
    request.notice("Saved");
    redirect(&page_of(form.account))
}
