//! The page for the API key of the signed-in user.

use askama::Template;
use axum::response::Response;

use super::request::{Current, Request, redirect};
use super::ui::{self, Page, show, show_problems};
use crate::error::Result;
use crate::model::api_key::{ApiKey, SCOPES};

#[derive(Template)]
#[template(path = "settings/api_key.html")]
struct Show<'a> {
    page: Page<'a>,
    key: Option<&'a ApiKey>,
    /// Only right after it was made.
    plain: Option<&'a str>,
    created: String,
    confirm_revoke: String,
}

#[derive(Template)]
#[template(path = "settings/api_key_new.html")]
struct New<'a> {
    page: Page<'a>,
    typed: &'a str,
    scope: &'a str,
    problems: &'a str,
}

fn page_of(request: &mut Request, current: &Current, plain: Option<&str>) -> Result<Response> {
    let key = request.app.db.read(|db| ApiKey::of(db, current.user.id))?;
    let day = |time: &str| time.get(..10).unwrap_or("").to_owned();
    show(&Show {
        page: request.page(Some(current)),
        key: key.as_ref(),
        plain,
        created: key
            .as_ref()
            .map_or_else(String::new, |key| day(&key.created_at)),
        confirm_revoke: ui::confirm(
            "Revoke API key?",
            "Are you sure you want to revoke this API key?",
            "Revoke Key",
            "destructive",
        ),
    })
}

pub fn show_key(request: &mut Request, current: &Current) -> Result<Response> {
    page_of(request, current, None)
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let has_key = request
        .app
        .db
        .read(|db| ApiKey::of(db, current.user.id))?
        .is_some();
    if has_key && request.param("regenerate").is_none() {
        return redirect("/settings/api_key");
    }
    show(&New {
        page: request.page(Some(current)),
        typed: "",
        scope: "",
        problems: "",
    })
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let name = request.text("api_key[name]").trim();
    let scope = request.text("api_key[scopes]");
    let problem = if name.is_empty() {
        Some("Name can't be blank")
    } else if !SCOPES.contains(&scope) {
        Some("Scopes must include at least one permission")
    } else {
        None
    };
    if let Some(problems) = problem {
        return show_problems(&New {
            page: request.page(Some(current)),
            typed: name,
            scope,
            problems,
        });
    }
    let key = request
        .app
        .db
        .write(|db| ApiKey::create(db, current.user.id, name, scope))?;
    // The page with the key is the answer itself, so the form is sent without Turbo.
    page_of(request, current, Some(&key))
}

pub fn revoke(request: &mut Request, current: &Current) -> Result<Response> {
    let is_revoked = request
        .app
        .db
        .write(|db| ApiKey::revoke(db, current.user.id))?;
    if is_revoked {
        request.notice("API key has been revoked successfully");
    } else {
        request.alert("Failed to revoke API key");
    }
    redirect("/settings/api_key")
}
