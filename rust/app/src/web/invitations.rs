//! Inviting somebody to a household, and the codes that allow signing up.

use askama::Template;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use super::layout::Layout;
use super::request::{Current, Request, redirect};
use super::ui::{Page, show};
use crate::error::Result;
use crate::id::Id;
use crate::model::invitation::{self, Invitation};
use crate::model::user;

#[derive(Template)]
#[template(path = "invitations/new.html")]
struct NewInvitation<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
}

/// Only the dialog, for the page that is already open.
#[derive(Template)]
#[template(path = "invitations/dialog.html")]
struct Dialog;

#[derive(Template)]
#[template(path = "invitations/codes.html")]
struct Codes {
    codes: Vec<String>,
}

pub fn form(request: &mut Request, current: &Current) -> Result<Response> {
    if request.frame() == Some("modal") {
        return show(&Dialog);
    }
    let breadcrumbs = &["Home", "Invitations"];
    let layout = request
        .app
        .db
        .read(|db| Layout::load(db, request, current, breadcrumbs))?;
    let page = request.page(Some(current));
    show(&NewInvitation { page, layout })
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let email = user::normalize_email(request.text("invitation[email]"));
    let role = request.text("invitation[role]");
    let is_allowed =
        current.user.is_admin() && user::is_email(&email) && matches!(role, "admin" | "member");
    let (family, inviter) = (current.family.id, current.user.id);
    let token = if is_allowed {
        request
            .app
            .db
            .write(|db| Invitation::create(db, family, inviter, &email, role))?
    } else {
        None
    };
    if let Some(token) = token {
        send_email(request, current, &email, &token);
        request.notice("Invitation sent successfully");
    } else {
        request.alert("Could not send invitation");
    }
    redirect("/settings/profile")
}

/// The invitation also stands if this fails. The settings show its link to pass on.
fn send_email(request: &Request, current: &Current, to: &str, token: &str) {
    let app = &request.app;
    let sent = app
        .db
        .read(|db| Invitation::pending(db, token))
        .and_then(|invitation| {
            let Some(invitation) = invitation else {
                return Ok(());
            };
            let family = current.family.name.as_deref().unwrap_or("");
            let link = invitation.link(&app.config.base_url);
            app.mailer
                .invitation(to, &invitation.inviter, family, &link)
        });
    if let Err(error) = sent {
        eprintln!("email not sent: {error}");
    }
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    if !current.user.is_admin() {
        request.alert("You are not authorized to manage invitations.");
        return redirect("/settings/profile");
    }
    let family = current.family.id;
    let is_deleted = match request.text("id").parse::<Id>() {
        Ok(id) => request
            .app
            .db
            .write(|db| Invitation::delete(db, id, family))?,
        Err(()) => false,
    };
    if is_deleted {
        request.notice("Invitation was successfully removed.");
    } else {
        request.alert("There was a problem removing the invitation.");
    }
    redirect("/settings/profile")
}

/// The link that an invited person opens.
pub fn accept(request: &mut Request) -> Result<Response> {
    let token = request.text("id");
    match request.app.db.read(|db| Invitation::pending(db, token))? {
        Some(invitation) => redirect(&format!(
            "/registration/new?invitation={}",
            invitation.token
        )),
        None => {
            let text = "This invitation does not exist, was already used, or has expired.";
            Ok((StatusCode::NOT_FOUND, text).into_response())
        }
    }
}

pub fn codes(request: &mut Request, current: &Current) -> Result<Response> {
    if !request.app.db.read(|db| current.user.runs_the_app(db))? {
        return not_allowed(request);
    }
    let codes = request.app.db.read(invitation::codes)?;
    show(&Codes { codes })
}

pub fn create_code(request: &mut Request, current: &Current) -> Result<Response> {
    if !request.app.db.read(|db| current.user.runs_the_app(db))? {
        return not_allowed(request);
    }
    request.app.db.write(invitation::create_code)?;
    request.notice("Code generated");
    redirect("/settings/hosting")
}

pub fn not_allowed(request: &mut Request) -> Result<Response> {
    request.alert("You are not authorized to perform this action");
    redirect("/settings/hosting")
}
