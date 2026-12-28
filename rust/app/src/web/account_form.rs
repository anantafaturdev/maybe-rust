//! The forms to add and change an account of every kind that can be added.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use super::settings;
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{self, Account, Kind};
use crate::model::attachment;
use crate::model::details::Details;
use crate::model::{bitcoin, options, pluang, sync, valuation};
use crate::money::{Amount, Currency};

/// Prices of coins and shares are only looked up in this one.
const PRICE_CURRENCY: &str = "IDR";

#[derive(Template)]
#[template(path = "accounts/new.html")]
struct Kinds {
    kinds: Vec<&'static Kind>,
    /// Further fields for the next address.
    back: String,
}

#[derive(Template)]
#[template(path = "accounts/method.html")]
struct Method {
    kind: &'static Kind,
    back: String,
}

#[derive(Template)]
#[template(path = "accounts/form.html")]
struct Form {
    kind: &'static Kind,
    /// None for a new account.
    id: Option<Id>,
    is_linked: bool,
    problem: String,
    return_to: String,
    name: String,
    balance: String,
    currency: Currency,
    subtype: String,
    details: Details,
    has_logo: bool,
    /// Wallets decide about the amount of coins, so it cannot be typed.
    has_wallets: bool,
}

impl Form {
    fn title(&self) -> String {
        if self.id.is_some() {
            return format!("Edit {}", self.name);
        }
        match self.kind.name {
            "CreditCard" => "Enter credit card details",
            "Etf" => "New ETF",
            _ => "Enter account balance",
        }
        .into()
    }

    fn action(&self) -> String {
        let path = self.kind.path;
        self.id
            .map_or_else(|| format!("/{path}"), |id| format!("/{path}/{id}"))
    }

    fn name_label(&self) -> &'static str {
        if has_price(self.kind) {
            "Name"
        } else {
            "Account name"
        }
    }

    fn name_more(&self) -> &'static str {
        "placeholder='Example account name' maxlength='200'"
    }

    /// The others are worth what a coin or a share costs.
    fn has_balance(&self) -> bool {
        !has_price(self.kind)
    }

    fn has_subtype(&self) -> bool {
        has_subtype(self.kind)
    }

    fn subtypes(&self) -> Vec<(&'static str, &'static str)> {
        let known = self
            .kind
            .subtypes
            .iter()
            .map(|(key, _, label)| (*key, *label));
        [("", "None")].into_iter().chain(known).collect()
    }

    fn hint(&self) -> &'static str {
        match self.kind.name {
            "Crypto" if self.has_wallets => "The amount follows the wallets of this account.",
            "Crypto" => "The IDR value is calculated automatically from the current BTC price.",
            "Etf" if self.has_wallets => "The shares follow Pluang.",
            "Etf" => {
                "The IDR value is calculated from the latest delayed market price (USD converted to IDR)."
            }
            _ => "",
        }
    }

    /// Takes over what was typed.
    fn change(&mut self, request: &Request) {
        if let Some(name) = request.param("account[name]") {
            self.name = name.trim().to_owned();
        }
        if let Some(balance) = request
            .param("account[balance]")
            .filter(|_| !self.is_linked)
        {
            self.balance = balance.trim().to_owned();
        }
        if let Some(subtype) = request
            .param("account[subtype]")
            .filter(|_| self.has_subtype())
        {
            self.subtype = subtype.to_owned();
        }
        self.return_to = own_path(request.text("account[return_to]")).to_owned();
        if self.has_wallets {
            return;
        }
        self.details
            .change(|column| request.param(&format!("account[accountable_attributes][{column}]")));
    }

    fn known_subtype(&self) -> Option<&str> {
        Some(self.subtype.as_str()).filter(|subtype| !subtype.is_empty())
    }

    /// Everything that is wrong, or the balance. It is zero if it has to be looked up.
    fn check(&self) -> Result<Amount, String> {
        let mut problems = Vec::new();
        if self.name.is_empty() {
            problems.push("Name can't be blank".to_owned());
        }
        let is_known = self.subtypes().iter().any(|(key, _)| *key == self.subtype);
        if self.has_subtype() && !is_known {
            problems.push("Subtype is not valid".to_owned());
        }
        let balance = if self.has_balance() {
            Amount::plain(&self.balance)
        } else {
            Some(Amount::ZERO)
        };
        if balance.is_none() {
            problems.push("Balance is not a number".to_owned());
        }
        problems.extend(self.details.problems());
        match balance {
            Some(balance) if problems.is_empty() => Ok(balance),
            _ => Err(problems.join(", ")),
        }
    }

    /// What it is worth now, from another site.
    fn price(&self, request: &Request) -> Result<Amount, String> {
        let prices = &request.app.prices;
        let count = |column| {
            self.details
                .number(column)
                .ok_or("The amount is not a number")
        };
        match self.kind.name {
            "Crypto" => prices.bitcoin(count("bitcoin_amount")?),
            _ => prices.fund(self.details.get("symbol"), count("shares")?),
        }
    }
}

/// The value of the account follows from a price that is looked up.
fn has_price(kind: &Kind) -> bool {
    matches!(kind.name, "Crypto" | "Etf")
}

fn has_subtype(kind: &Kind) -> bool {
    matches!(kind.name, "Depository" | "Investment")
}

/// Empty if the text could lead to another site.
fn own_path(text: &str) -> &str {
    let is_own = text.starts_with('/')
        && !text.starts_with("//")
        && !text.contains(['\\', '\r', '\n', '\t']);
    if is_own { text } else { "" }
}

fn back_query(request: &Request) -> String {
    let path = own_path(request.text("return_to"));
    if path.is_empty() {
        return String::new();
    }
    let escaped: String = form_urlencoded::byte_serialize(path.as_bytes()).collect();
    format!("&return_to={escaped}")
}

/// The routes exist only for the kinds that we know.
fn kind(request: &Request) -> Result<&'static Kind> {
    let path = request.path.split('/').nth(1).unwrap_or("");
    Kind::by_path(path).ok_or_else(|| "a form for an unknown kind of account".into())
}

const BREADCRUMBS: &[&str] = &["Home", "Accounts"];

fn show(request: &Request, current: &Current, form: &impl Template) -> Result<Response> {
    show_dialog(request, current, StatusCode::OK, BREADCRUMBS, form)
}

fn show_problem(
    request: &Request,
    current: &Current,
    mut form: Form,
    problem: String,
) -> Result<Response> {
    form.problem = problem;
    show_dialog(
        request,
        current,
        StatusCode::UNPROCESSABLE_ENTITY,
        BREADCRUMBS,
        &form,
    )
}

pub fn kinds(request: &mut Request, current: &Current) -> Result<Response> {
    let wanted = match request.text("classification") {
        "asset" => Some(false),
        "liability" => Some(true),
        _ => None,
    };
    let kinds =
        Kind::offered().filter(|kind| wanted.is_none_or(|wanted| kind.is_liability == wanted));
    show(
        request,
        current,
        &Kinds {
            kinds: kinds.collect(),
            back: back_query(request),
        },
    )
}

fn empty_form(kind: &'static Kind, current: &Current) -> Form {
    Form {
        kind,
        id: None,
        is_linked: false,
        problem: String::new(),
        return_to: String::new(),
        name: String::new(),
        balance: String::new(),
        currency: Currency::new(&current.family.currency, &current.family.locale),
        subtype: String::new(),
        details: Details::empty(kind),
        has_logo: false,
        has_wallets: false,
    }
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let kind = kind(request)?;
    if request.text("step") == "method_select" {
        let back = back_query(request);
        let method = Method { kind, back };
        return show(request, current, &method);
    }
    let mut form = empty_form(kind, current);
    form.return_to = own_path(request.text("return_to")).to_owned();
    show(request, current, &form)
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let mut form = empty_form(kind(request)?, current);
    form.change(request);
    let code = request
        .param("account[currency]")
        .unwrap_or(&family.currency);
    if !options::CURRENCIES.iter().any(|(known, _)| known == code) {
        return show_problem(request, current, form, "Currency is not valid".into());
    }
    form.currency = Currency::new(code, &family.locale);
    let mut balance = match form.check() {
        Ok(balance) => balance,
        Err(problem) => return show_problem(request, current, form, problem),
    };
    if has_price(form.kind) {
        // Before anything is saved, so that nothing is left behind if there is no price.
        form.currency = Currency::new(PRICE_CURRENCY, &family.locale);
        balance = match form.price(request) {
            Ok(price) => price,
            Err(problem) => return show_problem(request, current, form, problem),
        };
    }
    let new = account::New {
        kind: form.kind,
        name: &form.name,
        subtype: form.known_subtype(),
        currency: &form.currency.code,
        balance,
        details: &form.details,
    };
    let id = request.app.db.write(|db| {
        let id = account::create(db, family.id, family.today(), &new)?;
        sync::update_and_match(db, id, family)?;
        Ok(id)
    })?;
    request.notice(&format!("{} account created", form.kind.in_message()));
    if form.return_to.is_empty() {
        redirect(&format!("/accounts/{id}"))
    } else {
        redirect(&form.return_to)
    }
}

/// The account in the address, with the form as it is before anything is typed. None if it is of another kind.
fn load(request: &Request, current: &Current) -> Result<Option<(Account, Form)>> {
    let (kind, family) = (kind(request)?, &current.family);
    let Ok(id) = request.text("id").parse::<Id>() else {
        return Ok(None);
    };
    request.app.db.read(|db| {
        let account = Account::find(db, family.id, id)?;
        let Some(account) = account.filter(|account| account.kind == kind) else {
            return Ok(None);
        };
        let currency = Currency::new(&account.currency, &family.locale);
        let form = Form {
            kind,
            id: Some(id),
            is_linked: account.is_linked,
            problem: String::new(),
            return_to: String::new(),
            name: account.name.clone(),
            balance: account.balance.in_field(&currency),
            currency,
            subtype: account.subtype.clone().unwrap_or_default(),
            details: Details::load(db, kind, account.detail)?,
            has_logo: account.has_logo,
            has_wallets: bitcoin::is_active(db, id)? || pluang::is_following(db, id)?,
        };
        Ok(Some((account, form)))
    })
}

pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    match load(request, current)? {
        Some((_, form)) => show(request, current, &form),
        None => missing(request, current),
    }
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let Some((account, mut form)) = load(request, current)? else {
        return missing(request, current);
    };
    let shown_before = form.balance.clone();
    form.change(request);
    let typed = match form.check() {
        Ok(balance) => balance,
        Err(problem) => return show_problem(request, current, form, problem),
    };
    let (balance, problem) = if has_price(form.kind) {
        match form.price(request) {
            Ok(price) => (Some(price), None),
            Err(problem) => (None, Some(problem)),
        }
    } else {
        // The field rounds the balance, so an unchanged one would change it.
        let is_new = form.balance != shown_before && !account.is_linked;
        (is_new.then_some(typed), None)
    };
    let logo = ("Account", account.id, attachment::LOGO);
    if !settings::save_attached_picture(request, logo, "account[logo]", "account[delete_logo]")? {
        return show_problem(
            request,
            current,
            form,
            "Logo must be a PNG or JPEG picture".into(),
        );
    }
    request.app.db.write(|db| {
        // Again, because it can have changed while the price was looked up.
        let Some(account) = Account::find(db, family.id, account.id)? else {
            return Ok(());
        };
        account.update(db, &form.name, form.known_subtype(), &form.details)?;
        if let Some(balance) = balance.filter(|balance| *balance != account.balance) {
            valuation::set_current(db, &account, balance, family.today())?;
        }
        sync::update_and_match(db, account.id, family)
    })?;
    match problem {
        Some(problem) => {
            let what = if form.kind.name == "Etf" {
                "shares"
            } else {
                "BTC amount"
            };
            request.alert(&format!(
                "Saved {what}, but the value could not be updated: {problem}"
            ));
        }
        None => request.notice(&format!("{} account updated", form.kind.in_message())),
    }
    redirect(&request.page_behind_or(&format!("/accounts/{}", account.id)))
}

pub fn logo(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("id").parse::<Id>().ok();
    let family = current.family.id;
    let blob = request.app.db.read(|db| {
        let account = match id {
            Some(id) => Account::find(db, family, id)?,
            None => None,
        };
        match account {
            Some(account) => attachment::find(db, "Account", account.id, attachment::LOGO),
            None => Ok(None),
        }
    })?;
    match blob {
        Some(blob) => settings::send_picture(request, &blob),
        None => missing(request, current),
    }
}

#[cfg(test)]
mod tests {
    use super::own_path;

    #[test]
    fn only_addresses_of_this_app() {
        assert_eq!(own_path("/accounts?a=b"), "/accounts?a=b");
        for text in [
            "",
            "accounts",
            "//evil.test",
            "/\\evil.test",
            "https://evil.test",
            "/\t/evil.test",
        ] {
            assert_eq!(own_path(text), "", "{text}");
        }
    }
}
