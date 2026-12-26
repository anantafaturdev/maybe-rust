//! The form for a property. A new one is only a draft until the value and the address are entered too.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{self, Account, Kind, Status};
use crate::model::details::{Address, Details};
use crate::model::{sync, valuation};
use crate::money::{Amount, Currency};

enum Step {
    Overview {
        name: String,
        subtype: String,
        details: Details,
    },
    Value {
        balance: String,
    },
    Address(Address),
}

impl Step {
    fn is_overview(&self) -> bool {
        matches!(self, Self::Overview { .. })
    }

    fn is_value(&self) -> bool {
        matches!(self, Self::Value { .. })
    }

    fn is_address(&self) -> bool {
        matches!(self, Self::Address(_))
    }
}

#[derive(Template)]
#[template(path = "properties/dialog.html")]
struct Dialog {
    /// None before the first step is saved.
    id: Option<Id>,
    is_draft: bool,
    kind: &'static Kind,
    currency: Currency,
    step: Step,
    /// That something was saved.
    notice: &'static str,
    problem: String,
}

impl Dialog {
    /// The address of a step. Empty if it is too early for it.
    fn path(&self, step: &str) -> String {
        self.id
            .map(|id| format!("/properties/{id}{step}"))
            .unwrap_or_default()
    }

    fn action(&self) -> String {
        let step = match self.step {
            _ if self.id.is_none() => return "/properties".into(),
            Step::Overview { .. } => "",
            Step::Value { .. } => "/update_balances",
            Step::Address(_) => "/update_address",
        };
        self.path(step)
    }

    fn is_new(&self) -> bool {
        self.id.is_none() || self.is_draft
    }

    fn subtypes(&self) -> Vec<(&'static str, &'static str)> {
        let known = self
            .kind
            .subtypes
            .iter()
            .map(|(key, _, label)| (*key, *label));
        // Nobody has chosen before the first step is saved.
        let none = self.id.is_none().then_some(("", "Select type"));
        none.into_iter().chain(known).collect()
    }

    fn show(&self, request: &Request, current: &Current) -> Result<Response> {
        let status = if self.problem.is_empty() {
            StatusCode::OK
        } else {
            StatusCode::UNPROCESSABLE_ENTITY
        };
        show_dialog(request, current, status, &["Home", "Accounts"], self)
    }
}

fn kind() -> Result<&'static Kind> {
    Kind::by_name("Property").ok_or_else(|| "there is no kind for properties".into())
}

fn find(request: &Request, current: &Current) -> Result<Option<Account>> {
    let Ok(id) = request.text("id").parse::<Id>() else {
        return Ok(None);
    };
    let account = request
        .app
        .db
        .read(|db| Account::find(db, current.family.id, id))?;
    Ok(account.filter(|account| account.kind.name == "Property"))
}

fn dialog(account: &Account, current: &Current, step: Step) -> Dialog {
    Dialog {
        id: Some(account.id),
        is_draft: account.status == Status::Draft,
        kind: account.kind,
        currency: Currency::new(&account.currency, &current.family.locale),
        step,
        notice: "",
        problem: String::new(),
    }
}

/// The name, the subtype and the details that were sent, and what is wrong with them.
fn typed_overview(request: &Request, mut details: Details, kind: &Kind) -> (Step, String) {
    details.change(|column| request.param(&format!("account[accountable_attributes][{column}]")));
    let name = request.text("account[name]").trim().to_owned();
    let subtype = request.text("account[subtype]").to_owned();
    let mut problems = details.problems();
    if name.is_empty() {
        problems.insert(0, "Name can't be blank".into());
    }
    if !kind.subtypes.iter().any(|(key, ..)| *key == subtype) {
        problems.push("Property type is not valid".into());
    }
    let step = Step::Overview {
        name,
        subtype,
        details,
    };
    (step, problems.join(", "))
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let kind = kind()?;
    let dialog = Dialog {
        id: None,
        is_draft: true,
        kind,
        currency: Currency::new(&current.family.currency, &current.family.locale),
        step: Step::Overview {
            name: String::new(),
            subtype: String::new(),
            details: Details::empty(kind),
        },
        notice: "",
        problem: String::new(),
    };
    dialog.show(request, current)
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let (kind, family) = (kind()?, &current.family);
    let (step, problem) = typed_overview(request, Details::empty(kind), kind);
    let dialog = Dialog {
        id: None,
        is_draft: true,
        kind,
        currency: Currency::new(&family.currency, &family.locale),
        step,
        notice: "",
        problem,
    };
    let Step::Overview {
        name,
        subtype,
        details,
    } = &dialog.step
    else {
        return missing(request, current);
    };
    if !dialog.problem.is_empty() {
        return dialog.show(request, current);
    }
    let new = account::New {
        kind,
        name,
        subtype: Some(subtype),
        currency: &family.currency,
        balance: Amount::ZERO,
        details,
        is_draft: true,
    };
    let id = request
        .app
        .db
        .write(|db| account::create(db, family.id, family.today(), &new))?;
    redirect(&format!("/properties/{id}/balances"))
}

pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(account) = find(request, current)? else {
        return missing(request, current);
    };
    let details = request
        .app
        .db
        .read(|db| Details::load(db, account.kind, account.detail))?;
    let step = Step::Overview {
        name: account.name.clone(),
        subtype: account.subtype.clone().unwrap_or_default(),
        details,
    };
    dialog(&account, current, step).show(request, current)
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(account) = find(request, current)? else {
        return missing(request, current);
    };
    let details = request
        .app
        .db
        .read(|db| Details::load(db, account.kind, account.detail))?;
    let (step, problem) = typed_overview(request, details, account.kind);
    let mut dialog = dialog(&account, current, step);
    dialog.problem = problem;
    let Step::Overview {
        name,
        subtype,
        details,
    } = &dialog.step
    else {
        return missing(request, current);
    };
    if !dialog.problem.is_empty() {
        return dialog.show(request, current);
    }
    request
        .app
        .db
        .write(|db| account.update(db, name, Some(subtype), details))?;
    if dialog.is_draft {
        return redirect(&dialog.path("/balances"));
    }
    dialog.notice = "Property details updated successfully.";
    dialog.show(request, current)
}

pub fn value(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(account) = find(request, current)? else {
        return missing(request, current);
    };
    let balance = String::new();
    let mut dialog = dialog(&account, current, Step::Value { balance });
    if !dialog.is_draft || !account.balance.is_zero() {
        let balance = account.balance.for_field(&dialog.currency);
        dialog.step = Step::Value { balance };
    }
    dialog.show(request, current)
}

pub fn update_value(request: &mut Request, current: &Current) -> Result<Response> {
    let family = &current.family;
    let Some(account) = find(request, current)? else {
        return missing(request, current);
    };
    let balance = request.text("account[balance]").trim().to_owned();
    let amount = Amount::plain(&balance);
    let mut dialog = dialog(&account, current, Step::Value { balance });
    let Some(amount) = amount else {
        dialog.problem = "The value is not a number".into();
        return dialog.show(request, current);
    };
    request.app.db.write(|db| {
        valuation::set_current(db, &account, amount, family.today())?;
        sync::update_and_match(db, account.id, family)
    })?;
    if dialog.is_draft {
        return redirect(&dialog.path("/address"));
    }
    dialog.notice = "Balance updated successfully.";
    dialog.show(request, current)
}

pub fn address(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(account) = find(request, current)? else {
        return missing(request, current);
    };
    let address = request
        .app
        .db
        .read(|db| Address::load(db, account.detail))?;
    dialog(&account, current, Step::Address(address)).show(request, current)
}

pub fn update_address(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(account) = find(request, current)? else {
        return missing(request, current);
    };
    let typed = |name| {
        let text = request.text(&format!("property[address_attributes][{name}]"));
        text.trim().to_owned()
    };
    let address = Address {
        line1: typed("line1"),
        locality: typed("locality"),
        region: typed("region"),
        country: typed("country"),
        postal_code: typed("postal_code"),
    };
    let problem = address.problem();
    if problem.is_none() {
        request.app.db.write(|db| {
            if let Some(detail) = account.detail {
                address.save(db, detail)?;
            }
            if account.status == Status::Draft {
                account.set_status(db, "active")?;
            }
            Ok(())
        })?;
    }
    let mut dialog = dialog(&account, current, Step::Address(address));
    match problem {
        Some(problem) => dialog.problem = problem.into(),
        None if dialog.is_draft => {
            request.notice("Property account created");
            return redirect(&format!("/accounts/{}", account.id));
        }
        None => dialog.notice = "Address updated successfully.",
    }
    dialog.show(request, current)
}
