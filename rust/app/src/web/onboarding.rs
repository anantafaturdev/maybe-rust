//! The first-time setup: name, preferences, goals. Each step sends its form to `settings::update_user`.

use askama::Template;
use axum::response::Response;

use super::request::{Current, Request};
use super::ui::{Page, show};
use crate::error::Result;
use crate::model::invitation::Invitation;
use crate::model::options::{self, Options};

#[derive(Template)]
#[template(path = "onboarding/profile.html")]
struct Profile<'a> {
    page: Page<'a>,
    current: &'a Current,
    /// Joined an existing household, so there is nothing else to set up.
    is_invited: bool,
}

#[derive(Template)]
#[template(path = "onboarding/preferences.html")]
struct Preferences<'a> {
    page: Page<'a>,
    current: &'a Current,
    locale: &'a str,
    currency: &'a str,
    date_format: &'a str,
}

#[derive(Template)]
#[template(path = "onboarding/goals.html")]
struct Goals<'a> {
    page: Page<'a>,
    current: &'a Current,
}

impl Current {
    /// Number, name and address of each step, and whether it is done.
    fn steps(&self) -> [(u8, &'static str, &'static str, bool); 3] {
        let user = &self.user;
        [
            (1, "Setup", "/onboarding", user.first_name.is_some()),
            (
                2,
                "Preferences",
                "/onboarding/preferences",
                user.preferences_done,
            ),
            (3, "Goals", "/onboarding/goals", user.goals_done),
        ]
    }
}

pub fn profile(request: &mut Request, current: &Current) -> Result<Response> {
    let (email, family) = (&current.user.email, current.family.id);
    let is_invited = request
        .app
        .db
        .read(|db| Invitation::was_accepted_by(db, email, family))?;
    show(&Profile {
        page: request.page(Some(current)),
        current,
        is_invited,
    })
}

/// Choosing something loads the page again with the choice in the address.
pub fn preferences(request: &mut Request, current: &Current) -> Result<Response> {
    let choice =
        |name, saved: &'static Options| request.param(name).filter(|value| saved.contains(value));
    let family = &current.family;
    show(&Preferences {
        page: request.page(Some(current)),
        current,
        locale: choice("locale", &options::LANGUAGES).unwrap_or(&family.locale),
        currency: choice("currency", &options::CURRENCIES).unwrap_or(&family.currency),
        date_format: choice("date_format", &options::DATE_FORMATS).unwrap_or(&family.date_format),
    })
}

pub fn goals(request: &mut Request, current: &Current) -> Result<Response> {
    let page = request.page(Some(current));
    show(&Goals { page, current })
}
