//! Two-factor login: turning it on and off, and asking for the code.

use askama::Template;
use axum::response::Response;
use qrcodegen::{QrCode, QrCodeEcc};

use super::access;
use super::request::{Current, Request, redirect};
use super::ui::{Page, show, show_problems};
use crate::auth::totp;
use crate::clock;
use crate::error::{Error, Result};
use crate::model::user::User;

#[derive(Template)]
#[template(path = "auth/two_factor_code.html")]
struct AskCode<'a> {
    page: Page<'a>,
}

#[derive(Template)]
#[template(path = "settings/two_factor_setup.html")]
struct Setup<'a> {
    page: Page<'a>,
    secret: &'a str,
    qr_code: String,
}

#[derive(Template)]
#[template(path = "settings/backup_codes.html")]
struct BackupCodes<'a> {
    page: Page<'a>,
    codes: &'a [String],
}

/// Codes that somebody with the right password can try. Of a million codes, two are right at a time.
const TRIES: u32 = 5;
const TEN_MINUTES: u64 = 600;

pub fn setup_page(request: &mut Request, current: &Current) -> Result<Response> {
    if current.user.otp_required {
        return redirect("/");
    }
    let secret = match &current.user.otp_secret {
        Some(secret) => secret.clone(),
        None => {
            let secret = totp::new_secret()?;
            let user = &current.user;
            request
                .app
                .db
                .write(|db| user.set_otp_secret(db, &secret))?;
            secret
        }
    };
    show(&Setup {
        page: request.page(Some(current)),
        qr_code: qr_code(&totp::address(&secret, &current.user.email))?,
        secret: &secret,
    })
}

pub fn enable(request: &mut Request, current: &Current) -> Result<Response> {
    let user = &current.user;
    if user.otp_required {
        return redirect("/settings/security");
    }
    if !is_current_code(user, request.text("code")) {
        request.app.db.write(|db| user.disable_two_factor(db))?;
        request.alert("Invalid verification code. Please try again.");
        return redirect("/mfa/new");
    }
    let codes = totp::new_backup_codes()?;
    request
        .app
        .db
        .write(|db| user.enable_two_factor(db, &codes))?;
    show(&BackupCodes {
        page: request.page(Some(current)),
        codes: &codes,
    })
}

pub fn disable(request: &mut Request, current: &Current) -> Result<Response> {
    let user = &current.user;
    request.app.db.write(|db| user.disable_two_factor(db))?;
    request.notice("Two-factor authentication has been disabled");
    redirect("/settings/security")
}

pub fn code_page(request: &mut Request) -> Result<Response> {
    if waiting_user(request)?.is_none() {
        return redirect("/sessions/new");
    }
    let page = request.page(None);
    show(&AskCode { page })
}

pub fn check_code(request: &mut Request) -> Result<Response> {
    let Some(user) = waiting_user(request)? else {
        return redirect("/sessions/new");
    };
    let app = request.app.clone();
    let counter = format!("code {}", user.id);
    // Counted before it is looked at, so that nobody gets more tries by sending them all at once.
    let time = clock::unix(clock::now());
    if !app.limits.hit(&counter, TRIES, TEN_MINUTES, time).allowed {
        return access::refuse(
            request,
            "Too many wrong codes. Please try again in ten minutes.",
        );
    }
    let code = request.text("code").trim();
    let is_right = is_current_code(&user, code)
        || request
            .app
            .db
            .write(|db| user.use_backup_code(db, &code.to_lowercase()))?;
    if is_right {
        app.limits.forget(&counter);
        request.end_two_factor();
        return access::start_session(request, user.id);
    }
    request.alert_now("Invalid authentication code. Please try again.");
    let page = request.page(None);
    show_problems(&AskCode { page })
}

/// Who gave the right password in this browser, in the last ten minutes.
fn waiting_user(request: &Request) -> Result<Option<User>> {
    match request.two_factor_user() {
        Some(id) => request.app.db.read(|db| User::find(db, id)),
        None => Ok(None),
    }
}

fn is_current_code(user: &User, code: &str) -> bool {
    let secret = user.otp_secret.as_deref().unwrap_or("");
    totp::verify(secret, code.trim(), clock::unix(clock::now()))
}

fn qr_code(text: &str) -> Result<String> {
    let code = QrCode::encode_text(text, QrCodeEcc::Medium)
        .map_err(|error| Error::Message(format!("cannot make the QR code: {error}")))?;
    let mut dots = String::new();
    for y in 0..code.size() {
        for x in 0..code.size() {
            if code.get_module(x, y) {
                dots.push_str(&format!("M{x} {y}h1v1h-1z"));
            }
        }
    }
    // Cameras need a white border of four dots, also in the dark theme.
    let size = code.size() + 8;
    Ok(format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="240" height="240" viewBox="-4 -4 {size} {size}" shape-rendering="crispEdges"><path fill="#fff" d="M-4 -4h{size}v{size}h-{size}z"/><path fill="#141414" d="{dots}"/></svg>"##
    ))
}
