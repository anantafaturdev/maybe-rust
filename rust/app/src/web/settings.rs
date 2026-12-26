//! The settings pages that signing in and signing up need. The rest of the settings comes later.

use askama::Template;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use super::request::{Current, Request, redirect};
use super::ui::{self, Page, confirm, show};
use super::{access, invitations};
use crate::error::Result;
use crate::id::Id;
use crate::model::invitation::Invitation;
use crate::model::options::{self, Options};
use crate::model::setting;
use crate::model::user::{self, Changes, User};

#[derive(Template)]
#[template(path = "settings/profile.html")]
struct Profile<'a> {
    page: Page<'a>,
    current: &'a Current,
    members: &'a [User],
    invitations: &'a [Invitation],
    base_url: &'a str,
}

#[derive(Template)]
#[template(path = "settings/preferences.html")]
struct Preferences<'a> {
    page: Page<'a>,
    current: &'a Current,
}

#[derive(Template)]
#[template(path = "settings/security.html")]
struct Security<'a> {
    page: Page<'a>,
    is_enabled: bool,
    confirm_disable: String,
}

#[derive(Template)]
#[template(path = "settings/hosting.html")]
struct Hosting<'a> {
    page: Page<'a>,
    is_admin: bool,
    require_invite: bool,
    require_confirmation: bool,
}

pub fn profile(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let (members, invitations) = request.app.db.read(|db| {
        Ok((
            User::all_in(db, family)?,
            Invitation::pending_in(db, family)?,
        ))
    })?;
    show(&Profile {
        page: request.page(Some(current)),
        current,
        members: &members,
        invitations: &invitations,
        base_url: &request.app.config.base_url,
    })
}

pub fn preferences(request: &mut Request, current: &Current) -> Result<Response> {
    let page = request.page(Some(current));
    show(&Preferences { page, current })
}

pub fn security(request: &mut Request, current: &Current) -> Result<Response> {
    let question = "Are you sure you want to disable two-factor authentication? \
                    This will make your account less secure.";
    show(&Security {
        page: request.page(Some(current)),
        is_enabled: current.user.otp_required,
        confirm_disable: confirm(question, question, "Disable 2FA", "outline-destructive"),
    })
}

pub fn hosting(request: &mut Request, current: &Current) -> Result<Response> {
    let default = request.app.config.require_email_confirmation;
    let (require_invite, require_confirmation) = request.app.db.read(|db| {
        Ok((
            setting::get(db, setting::REQUIRE_INVITE, false)?,
            setting::get(db, setting::REQUIRE_EMAIL_CONFIRMATION, default)?,
        ))
    })?;
    show(&Hosting {
        page: request.page(Some(current)),
        is_admin: current.user.is_admin(),
        require_invite,
        require_confirmation,
    })
}

/// These settings decide who can sign up, so only admins can change them. In the Rails app every member can
/// (question 5 of the checklist).
pub fn update_hosting(request: &mut Request, current: &Current) -> Result<Response> {
    if !current.user.is_admin() {
        return invitations::not_allowed(request);
    }
    for name in [setting::REQUIRE_INVITE, setting::REQUIRE_EMAIL_CONFIRMATION] {
        if let Some(value) = request.param(&format!("setting[{name}]")) {
            let value = value == "1";
            request.app.db.write(|db| setting::set(db, name, value))?;
        }
    }
    request.notice("Settings updated");
    redirect("/settings/hosting")
}

pub fn remove_member(request: &mut Request, current: &Current) -> Result<Response> {
    if !current.user.is_admin() {
        request.alert("You are not authorized to remove members.");
        return redirect("/settings/profile");
    }
    let id = request.text("user_id").parse::<Id>().ok();
    if id == Some(current.user.id) {
        request.alert("You cannot remove yourself from the account.");
        return redirect("/settings/profile");
    }
    let family = current.family.id;
    let is_removed = request.app.db.write(|db| {
        let user = match id {
            Some(id) => User::find(db, id)?,
            None => None,
        };
        let Some(user) = user.filter(|user| user.family_id == family) else {
            return Ok(false);
        };
        // So that they can be invited again.
        Invitation::delete_for(db, &user.email, family)?;
        user.delete(db)?;
        Ok(true)
    })?;
    if is_removed {
        request.notice("Member removed successfully.");
    } else {
        request.alert("Failed to remove member.");
    }
    redirect("/settings/profile")
}

/// Saves the forms of the profile, preferences and first-time setup pages. It always changes the user who is
/// signed in, whoever's id is in the address.
pub fn update_user(request: &mut Request, current: &Current) -> Result<Response> {
    let user = &current.user;
    let Some(changes) = changes(request, user) else {
        let text = "One of the choices in this form does not exist.";
        return Ok((StatusCode::UNPROCESSABLE_ENTITY, text).into_response());
    };
    request.app.db.write(|db| changes.save(db, user))?;

    let email = user::normalize_email(request.text("user[email]"));
    if !email.is_empty() && email != user.email {
        return change_email(request, current, &email);
    }
    if request.wants_json() {
        return Ok(StatusCode::OK.into_response());
    }
    let to = match request.text("user[redirect_to]") {
        "onboarding_preferences" => "/onboarding/preferences",
        "goals" => "/onboarding/goals",
        "home" => "/",
        "preferences" => "/settings/preferences",
        _ => "/settings/profile",
    };
    if to.starts_with("/settings") {
        request.notice("Your profile has been updated.");
    }
    redirect(to)
}

/// Closes the offer to make a rule. It comes back after a day, unless somebody never wants to see it again.
pub fn answer_rule_offer(request: &mut Request, current: &Current) -> Result<Response> {
    let is_last = request.text("user[rule_prompts_disabled]") == "1";
    let user = &current.user;
    request
        .app
        .db
        .write(|db| user.dismiss_rule_offer(db, is_last))?;
    if request.wants_stream() {
        return Ok(ui::stream(
            r#"<turbo-stream action="replace" target="cta"><template><div id="cta"></div></template></turbo-stream>"#,
        ));
    }
    redirect(&request.back_or("/transactions"))
}

fn change_email(request: &mut Request, current: &Current, email: &str) -> Result<Response> {
    let user = &current.user;
    let default = request.app.config.require_email_confirmation;
    let problem = if !user::is_email(email) {
        Some("Email is invalid")
    } else if user.unconfirmed_email.as_deref() == Some(email) {
        Some("Failed to change email address.")
    } else {
        None
    };
    if let Some(problem) = problem {
        request.alert(problem);
        return redirect("/settings/profile");
    }

    enum Done {
        Changed,
        Taken,
        NeedsConfirmation(Box<User>),
    }
    let done = request.app.db.write(|db| {
        if setting::get(db, setting::REQUIRE_EMAIL_CONFIRMATION, default)? {
            // Whether somebody has the address already is checked when it is confirmed.
            user.set_unconfirmed_email(db, email)?;
            let user = User::find(db, user.id)?.ok_or("the user is gone")?;
            return Ok(Done::NeedsConfirmation(Box::new(user)));
        }
        if User::find_by_email(db, email)?.is_some() {
            return Ok(Done::Taken);
        }
        user.set_email(db, email)?;
        Ok(Done::Changed)
    })?;
    match done {
        Done::Changed => request.notice("Your profile has been updated."),
        Done::Taken => request.alert("Email has already been taken"),
        Done::NeedsConfirmation(user) => {
            access::send_confirmation(request, &user)?;
            request.notice("Please check your new email address for confirmation instructions.");
        }
    }
    redirect("/settings/profile")
}

/// None if a choice is not on its list, which only happens when somebody changes the form.
fn changes(request: &Request, user: &User) -> Option<Changes> {
    let mut changes = Changes::default();
    for column in ["first_name", "last_name"] {
        if let Some(name) = request.param(&format!("user[{column}]")) {
            changes.user.push((column, not_blank(name)));
        }
    }
    if let Some(theme) = request.param("user[theme]") {
        changes
            .user
            .push(("theme", listed(theme, &options::THEMES)?));
    }
    for column in ["show_sidebar", "show_ai_sidebar"] {
        if let Some(value) = request.param(&format!("user[{column}]")) {
            let value = if value == "true" { "1" } else { "0" };
            changes.user.push((column, Some(value.to_owned())));
        }
    }
    if request.param("user[goals][]").is_some() {
        let chosen: Vec<&str> = request.all("user[goals][]").collect();
        let goals = options::GOALS.iter().map(|(value, ..)| *value);
        let goals: Vec<&str> = goals.filter(|value| chosen.contains(value)).collect();
        let goals = serde_json::Value::from(goals).to_string();
        changes.user.push(("goals", Some(goals)));
    }
    if let Some(name) = request.param("user[family_attributes][name]")
        && user.is_admin()
    {
        changes.family.push(("name", not_blank(name)));
    }
    for (column, list) in [
        ("country", &options::COUNTRIES),
        ("currency", &options::CURRENCIES),
        ("locale", &options::LANGUAGES),
        ("date_format", &options::DATE_FORMATS),
    ] {
        if let Some(value) = request.param(&format!("user[family_attributes][{column}]")) {
            changes.family.push((column, listed(value, list)?));
        }
    }
    for column in [
        "onboarded_at",
        "set_onboarding_preferences_at",
        "set_onboarding_goals_at",
    ] {
        if request.param(&format!("user[{column}]")).is_some() {
            changes.done.push(column);
        }
    }
    Some(changes)
}

fn not_blank(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn listed(value: &str, list: &Options) -> Option<Option<String>> {
    list.contains(value).then(|| Some(value.to_owned()))
}
