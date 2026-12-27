//! The settings pages: profile, household, preferences, security and self-hosting.

use std::fs::File;
use std::io::Read;

use askama::Template;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use super::request::{Current, Request, redirect};
use super::ui::{self, Page, confirm, show};
use super::{access, files, invitations};
use crate::error::Result;
use crate::id::Id;
use crate::model::attachment::{self, PROFILE_IMAGE};
use crate::model::family::Family;
use crate::model::invitation::Invitation;
use crate::model::options::{self, Options};
use crate::model::user::{self, Changes, User};
use crate::model::{household, setting, sync};
use crate::storage;

#[derive(Template)]
#[template(path = "settings/profile.html")]
struct Profile<'a> {
    page: Page<'a>,
    current: &'a Current,
    members: &'a [User],
    invitations: &'a [Invitation],
    base_url: &'a str,
    has_picture: bool,
    /// The people with a picture.
    pictured: Vec<Id>,
    confirm_reset: String,
    confirm_account: String,
}

#[derive(Template)]
#[template(path = "settings/preferences.html")]
struct Preferences<'a> {
    page: Page<'a>,
    current: &'a Current,
    timezones: Vec<(String, String)>,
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
    /// Of the household, who can calculate its accounts again.
    is_admin: bool,
    /// Of the whole installation. See `User::runs_the_app`.
    is_host: bool,
    require_invite: bool,
    require_confirmation: bool,
    confirm_clear: String,
}

pub fn profile(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let (members, invitations, pictured) = request.app.db.read(|db| {
        let members = User::all_in(db, family)?;
        let mut pictured = Vec::new();
        for member in &members {
            if attachment::find(db, "User", member.id, PROFILE_IMAGE)?.is_some() {
                pictured.push(member.id);
            }
        }
        Ok((members, Invitation::pending_in(db, family)?, pictured))
    })?;
    show(&Profile {
        page: request.page(Some(current)),
        current,
        members: &members,
        invitations: &invitations,
        base_url: &request.app.config.base_url,
        has_picture: pictured.contains(&current.user.id),
        pictured,
        confirm_reset: confirm(
            "Reset account?",
            "This will delete all data associated with your account. Your user profile will remain active.",
            "Reset account",
            "destructive",
        ),
        confirm_account: ui::confirm_delete("your account"),
    })
}

pub fn preferences(request: &mut Request, current: &Current) -> Result<Response> {
    show(&Preferences {
        page: request.page(Some(current)),
        current,
        timezones: timezones(),
    })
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
    let (is_host, require_invite, require_confirmation) = request.app.db.read(|db| {
        Ok((
            current.user.runs_the_app(db)?,
            setting::get(db, setting::REQUIRE_INVITE, false)?,
            setting::get(db, setting::REQUIRE_EMAIL_CONFIRMATION, default)?,
        ))
    })?;
    show(&Hosting {
        page: request.page(Some(current)),
        is_admin: current.user.is_admin(),
        is_host,
        require_invite,
        require_confirmation,
        confirm_clear: confirm(
            "Clear data cache?",
            "The balances and holdings of your accounts are removed and calculated again. Prices and exchange rates are kept.",
            "Clear data cache",
            "destructive",
        ),
    })
}

/// Every time zone with its distance from UTC today, the earliest first.
fn timezones() -> Vec<(String, String)> {
    let now = jiff::Timestamp::now();
    let db = jiff::tz::db();
    let mut zones: Vec<_> = db
        .available()
        .filter_map(|name| {
            let name = name.to_string();
            // Without the old and the special names.
            if !name.contains('/') || name.starts_with("Etc/") {
                return None;
            }
            let zone = db.get(&name).ok()?;
            Some((zone.to_offset(now).seconds(), name))
        })
        .collect();
    zones.sort();
    zones
        .into_iter()
        .map(|(seconds, name)| {
            let sign = if seconds < 0 { '-' } else { '+' };
            let minutes = seconds.unsigned_abs() / 60;
            let label = format!("(GMT{sign}{:02}:{:02}) {name}", minutes / 60, minutes % 60);
            (name, label)
        })
        .collect()
}

/// The picture of somebody in the household.
pub fn profile_image(request: &mut Request, current: &Current) -> Result<Response> {
    let id = request.text("id").parse::<Id>().ok();
    let family = current.family.id;
    let blob = request.app.db.read(|db| {
        let user = match id {
            Some(id) => User::find(db, id)?.filter(|user| user.family_id == family),
            None => None,
        };
        match user {
            Some(user) => attachment::find(db, "User", user.id, PROFILE_IMAGE),
            None => Ok(None),
        }
    })?;
    let Some(blob) = blob else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    send_picture(request, &blob)
}

fn save_picture(request: &Request, user: &User) -> Result<bool> {
    save_attached_picture(
        request,
        ("User", user.id, PROFILE_IMAGE),
        "user[profile_image]",
        "user[delete_profile_image]",
    )
}

/// A stored picture as the answer.
pub(super) fn send_picture(request: &Request, blob: &attachment::Blob) -> Result<Response> {
    let content_type = match blob.content_type.as_str() {
        "image/png" => "image/png",
        _ => "image/jpeg",
    };
    let headers = [(axum::http::header::CONTENT_TYPE, content_type)];
    Ok((headers, files::send(request.app.storage.open(&blob.key)?)).into_response())
}

/// Saves a new picture from a form, or removes the old one if `delete` is ticked. Returns false if the file is not
/// a picture.
pub(super) fn save_attached_picture(
    request: &Request,
    (record_type, record, name): (&'static str, Id, &str),
    field: &str,
    delete: &str,
) -> Result<bool> {
    let app = &request.app;
    let old = match request.file(field) {
        Some(upload) => {
            // What the file says it is does not count, only what it starts with.
            let mut start = [0; 8];
            let length = File::open(&upload.path)?.read(&mut start)?;
            let content_type = match start.get(..length).unwrap_or_default() {
                bytes if bytes.starts_with(b"\x89PNG\r\n\x1a\n") => "image/png",
                [0xff, 0xd8, 0xff, ..] => "image/jpeg",
                _ => return Ok(false),
            };
            let key = storage::new_key()?;
            app.storage.put(&key, &upload.path)?;
            let new = attachment::New {
                service: storage::SERVICE,
                key: &key,
                filename: &upload.filename,
                content_type,
                size: upload.size,
            };
            app.db
                .write(|db| attachment::attach(db, record_type, record, name, &new))?
        }
        None if request.text(delete) == "1" => app
            .db
            .write(|db| attachment::detach(db, record_type, record, Some(name)))?,
        None => Vec::new(),
    };
    app.storage.delete_all(&old);
    Ok(true)
}

/// Deletes all data of the household, but not the people.
pub fn reset(request: &mut Request, current: &Current) -> Result<Response> {
    if !current.user.is_admin() {
        request.alert("You are not authorized to perform this action");
        return redirect("/settings/profile");
    }
    let family = current.family.id;
    let files = request.app.db.write(|db| household::reset(db, family))?;
    request.app.storage.delete_all(&files);
    request.notice("Your account has been reset.");
    redirect("/settings/profile")
}

/// Deletes the signed-in user, and the household if nobody else is in it.
pub fn delete_user(request: &mut Request, current: &Current) -> Result<Response> {
    let user = &current.user;
    let files = request.app.db.write(|db| {
        let others = User::all_in(db, user.family_id)?.len() > 1;
        Ok(match (others, user.is_admin()) {
            (true, true) => None,
            (true, false) => Some(household::delete_user(db, user)?),
            (false, _) => Some(household::delete(db, user.family_id)?),
        })
    })?;
    let Some(files) = files else {
        request.alert(
            "Admin cannot delete account while other users are present. Please delete all members first.",
        );
        return redirect("/settings/profile");
    };
    request.app.storage.delete_all(&files);
    request.end_session();
    request.notice("Your account has been deleted.");
    redirect("/sessions/new")
}

/// Calculates every account of the household from the start.
pub fn clear_cache(request: &mut Request, current: &Current) -> Result<Response> {
    if !current.user.is_admin() {
        return invitations::not_allowed(request);
    }
    let family = current.family.id;
    let family: Family = request.app.db.write(|db| {
        household::clear_calculated(db, family)?;
        Family::find(db, family)
    })?;
    sync::update_family(&request.app.db, &family)?;
    request.notice("Data cache has been cleared. Please reload the page.");
    redirect("/settings/hosting")
}

/// These settings decide who can sign up, for every household. In the Rails app every member can change them
/// (question 5 of the checklist). Whoever signs up is admin of a new household, so that is not enough here.
pub fn update_hosting(request: &mut Request, current: &Current) -> Result<Response> {
    if !request.app.db.read(|db| current.user.runs_the_app(db))? {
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
            return Ok(None);
        };
        // So that they can be invited again.
        Invitation::delete_for(db, &user.email, family)?;
        Ok(Some(household::delete_user(db, &user)?))
    })?;
    if let Some(files) = &is_removed {
        request.app.storage.delete_all(files);
    }
    if is_removed.is_some() {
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
    if !save_picture(request, user)? {
        request.alert("Profile image must be a JPEG or PNG");
        return redirect("/settings/profile");
    }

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
    for column in ["show_sidebar", "show_ai_sidebar", "ai_enabled"] {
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
    if let Some(value) = request.param("user[default_period]") {
        changes
            .user
            .push(("default_period", listed(value, &options::PERIODS)?));
    }
    if let Some(zone) = request.param("user[family_attributes][timezone]") {
        jiff::tz::db().get(zone).ok()?;
        changes.family.push(("timezone", Some(zone.to_owned())));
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
