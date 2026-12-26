//! The pages of merchants. They have a name and a color.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use rusqlite::Connection;

use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use super::transaction_form::leave;
use super::ui::{self, Page};
use crate::error::Result;
use crate::id::Id;
use crate::model::category::{COLORS, is_color, random_color};
use crate::model::label::Label;
use crate::model::merchant;

const LIST: &str = "/family_merchants";
const BREADCRUMBS: &[&str] = &["Home", "Merchants"];

#[derive(Template)]
#[template(path = "merchants/index.html")]
struct Merchants<'a> {
    page: Page<'a>,
    merchants: Vec<Label>,
}

#[derive(Template)]
#[template(path = "merchants/form.html")]
struct Form {
    /// None for a new one.
    id: Option<Id>,
    name: String,
    color: String,
    problem: &'static str,
}

impl Form {
    fn title(&self) -> &'static str {
        match self.id {
            None => "New merchant",
            Some(_) => "Edit merchant",
        }
    }

    fn button(&self) -> &'static str {
        match self.id {
            None => "Create Family merchant",
            Some(_) => "Update Family merchant",
        }
    }

    fn action(&self) -> String {
        match self.id {
            None => LIST.into(),
            Some(id) => format!("{LIST}/{id}"),
        }
    }
}

fn address_id(request: &Request) -> Option<Id> {
    request.text("id").parse().ok()
}

fn find(db: &Connection, family: Id, id: Option<Id>) -> Result<Option<Label>> {
    let all = merchant::list(db, family)?;
    Ok(all.into_iter().find(|label| Some(label.id) == id))
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let merchants = request.app.db.read(|db| merchant::list(db, family))?;
    ui::show(&Merchants {
        page: request.page(Some(current)),
        merchants,
    })
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let color = request.app.db.read(random_color)?;
    let form = Form {
        id: None,
        name: String::new(),
        color: color.to_owned(),
        problem: "",
    };
    show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form)
}

pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    let id = address_id(request);
    let family = current.family.id;
    let found = request.app.db.read(|db| find(db, family, id))?;
    let Some(found) = found else {
        return missing(request, current);
    };
    let form = Form {
        id: Some(found.id),
        name: found.name,
        color: found.color,
        problem: "",
    };
    show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form)
}

/// Saves what was typed, or shows it again with what is wrong. A field that was not sent stays as it is.
fn save(request: &mut Request, current: &Current, id: Option<Id>) -> Result<Response> {
    let family = current.family.id;
    let done = request.app.db.write(|db| {
        let old = match id {
            None => None,
            Some(id) => match find(db, family, Some(id))? {
                Some(old) => Some(old),
                None => return Ok(None),
            },
        };
        let name = request
            .param("family_merchant[name]")
            .or(old.as_ref().map(|old| old.name.as_str()))
            .unwrap_or("");
        let color = request
            .param("family_merchant[color]")
            .or(old.as_ref().map(|old| old.color.as_str()))
            .unwrap_or(COLORS[0]);
        let saved = merchant::save(db, family, id, name, color)?;
        Ok(Some(saved.map(|_| ()).map_err(|problem| {
            Form {
                id,
                name: name.to_owned(),
                // What is not a color must not get into the page.
                color: Some(color)
                    .filter(|color| is_color(color))
                    .unwrap_or(COLORS[0])
                    .to_owned(),
                problem,
            }
        })))
    })?;
    match done {
        None => missing(request, current),
        Some(Err(form)) => {
            let status = StatusCode::UNPROCESSABLE_ENTITY;
            show_dialog(request, current, status, BREADCRUMBS, &form)
        }
        Some(Ok(())) => {
            request.notice(match id {
                None => "New merchant created successfully",
                Some(_) => "Merchant updated successfully",
            });
            leave(request, &request.page_behind_or(LIST))
        }
    }
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    save(request, current, None)
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(id) = address_id(request) else {
        return missing(request, current);
    };
    save(request, current, Some(id))
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(id) = address_id(request) else {
        return missing(request, current);
    };
    let family = current.family.id;
    let is_deleted = request
        .app
        .db
        .write(|db| merchant::delete(db, family, id))?;
    if !is_deleted {
        return missing(request, current);
    }
    request.notice("Merchant deleted successfully");
    redirect(&request.page_behind_or(LIST))
}
