//! Signing in and out, signing up, a forgotten password, and confirming a new email address.

use std::time::Duration;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;

use super::request::{Current, Request, redirect};
use super::ui::{Page, sentence, show, show_problems, show_with};
use crate::auth::{password, token::Purpose};
use crate::clock;
use crate::error::Result;
use crate::id::Id;
use crate::model::family::Family;
use crate::model::invitation::{self, Invitation};
use crate::model::user::{self, User};
use crate::model::{session, setting};

const RESET_LINK_VALID_FOR: Duration = Duration::from_secs(15 * 60);
const CONFIRMATION_VALID_FOR: Duration = Duration::from_secs(24 * 60 * 60);
/// Wrong passwords in a minute, from one network and for one email address. The second also stops somebody who guesses
/// from many networks. While that goes on, the owner of the address cannot sign in either, but stays signed in where
/// they are.
const WRONG_PASSWORDS: u32 = 10;
const MINUTE: u64 = 60;
/// Emails with a reset link to one address while a link is valid, and asked for by one network in an hour.
const RESET_EMAILS: u32 = 3;
const RESETS_PER_NETWORK: u32 = 20;
const TAKEN: &str = "Email has already been taken";

#[derive(Template)]
#[template(path = "missing.html")]
struct Missing;

#[derive(Template)]
#[template(path = "auth/sign_in.html")]
struct SignIn<'a> {
    page: Page<'a>,
    email: &'a str,
    /// Next to the form, not a message at the top of the page.
    problem: &'a str,
}

#[derive(Template)]
#[template(path = "auth/sign_up.html")]
struct SignUp<'a> {
    page: Page<'a>,
    email: &'a str,
    invitation: Option<&'a Invitation>,
    /// The first visit to a new installation.
    is_first: bool,
    needs_code: bool,
    code: &'a str,
    problems: String,
}

#[derive(Template)]
#[template(path = "auth/forgot_password.html")]
struct ForgotPassword<'a> {
    page: Page<'a>,
    is_sent: bool,
}

#[derive(Template)]
#[template(path = "auth/reset_password.html")]
struct ResetPassword<'a> {
    page: Page<'a>,
    token: &'a str,
    problems: String,
}

/// Any address without a page. Only signed-in users find out that it does not exist.
pub fn missing(_: &mut Request, _: &Current) -> Result<Response> {
    show_with(StatusCode::NOT_FOUND, &Missing)
}

pub fn sign_in_page(request: &mut Request) -> Result<Response> {
    let page = request.page(None);
    show(&SignIn {
        page,
        email: "",
        problem: "",
    })
}

/// Runs for one request at a time, so that nobody gets more guesses by sending them all at once.
pub fn sign_in(request: &mut Request) -> Result<Response> {
    let app = request.app.clone();
    let email = request.text("email");
    let time = clock::unix(clock::now());
    // Not the address itself, because it can be long and is private.
    let counters = [
        format!("sign in {}", request.network()),
        format!(
            "sign in as {}",
            app.secret.fingerprint(&user::normalize_email(email))
        ),
    ];
    let is_blocked = |key: &String| app.limits.used(key, time) >= WRONG_PASSWORDS;
    if counters.iter().any(is_blocked) {
        return refuse(request, "Too many attempts. Please try again in a minute.");
    }
    let user = app.db.read(|db| User::find_by_email(db, email))?;
    let hash = user.as_ref().and_then(|user| user.password_hash.as_deref());
    let is_right = password::verify(request.text("password"), hash);
    match user.filter(|_| is_right) {
        Some(user) if user.otp_required => {
            request.start_two_factor(user.id);
            redirect("/mfa/verify")
        }
        Some(user) => start_session(request, user.id),
        None => {
            for key in &counters {
                app.limits.hit(key, WRONG_PASSWORDS, MINUTE, time);
            }
            show_problems(&SignIn {
                page: request.page(None),
                email: request.text("email"),
                problem: "Invalid email or password.",
            })
        }
    }
}

/// The sign-in page again, for somebody who guessed too often.
pub fn refuse(request: &mut Request, why: &str) -> Result<Response> {
    show_with(
        StatusCode::TOO_MANY_REQUESTS,
        &SignIn {
            page: request.page(None),
            email: request.text("email"),
            problem: why,
        },
    )
}

/// The last step of every way to sign in.
pub fn start_session(request: &mut Request, user: Id) -> Result<Response> {
    let (agent, ip) = (request.user_agent(), request.ip());
    let session = request
        .app
        .db
        .write(|db| session::start(db, user, agent, &ip))?;
    request.start_session(session);
    redirect("/")
}

pub fn sign_out(request: &mut Request, current: &Current) -> Result<Response> {
    let Ok(id) = request.text("id").parse::<Id>() else {
        return missing(request, current);
    };
    request
        .app
        .db
        .write(|db| session::end(db, id, current.user.id))?;
    if id == current.session {
        request.end_session();
    }
    request.notice("You have signed out successfully.");
    redirect("/sessions/new")
}

pub fn sign_up_page(request: &mut Request) -> Result<Response> {
    let (invitation, needs_code) = sign_up_conditions(request)?;
    let is_first = !request.app.db.read(User::any)?;
    show(&SignUp {
        page: request.page(None),
        email: "",
        invitation: invitation.as_ref(),
        is_first,
        needs_code,
        code: request.text("invite"),
        problems: String::new(),
    })
}

pub fn sign_up(request: &mut Request) -> Result<Response> {
    let (invitation, needs_code) = sign_up_conditions(request)?;
    let password = request.text("user[password]");
    let code = request.text("user[invite_code]");
    let email = match &invitation {
        Some(invitation) => invitation.email.clone(),
        None => user::normalize_email(request.text("user[email]")),
    };

    let mut problems = match password::unusable(password) {
        Some(problem) => vec![problem],
        None => password::weaknesses(password),
    };
    if email.is_empty() {
        problems.push("Email can't be blank");
    } else if !user::is_email(&email) {
        problems.push("Email is invalid");
    }

    if problems.is_empty() {
        let hash = password::hash(password)?;
        let (agent, ip) = (request.user_agent(), request.ip());
        let session = request.app.db.write(|db| {
            if User::find_by_email(db, &email)?.is_some() {
                return Ok(Err(TAKEN));
            }
            // Last, so that a code is only used up when the account is made.
            if needs_code && !invitation::claim_code(db, code)? {
                return Ok(Err("Invalid invite code, please try again."));
            }
            let user = match &invitation {
                Some(invitation) => {
                    invitation.accept(db)?;
                    User::create(db, invitation.family_id, &email, &hash, &invitation.role)?
                }
                None => User::create(db, Family::create(db)?, &email, &hash, "admin")?,
            };
            session::start(db, user, agent, &ip).map(Ok)
        })?;
        match session {
            Ok(session) => {
                request.start_session(session);
                request.notice("You have signed up successfully.");
                return redirect("/");
            }
            Err(problem) => problems.push(problem),
        }
    }
    let is_first = !request.app.db.read(User::any)?;
    show_problems(&SignUp {
        page: request.page(None),
        email: &email,
        invitation: invitation.as_ref(),
        is_first,
        needs_code,
        code: request.text("user[invite_code]"),
        problems: sentence(&problems),
    })
}

/// The invitation that this visitor uses, and whether they need an invite code instead.
fn sign_up_conditions(request: &Request) -> Result<(Option<Invitation>, bool)> {
    let token = request
        .param("user[invitation]")
        .or(request.param("invitation"))
        .unwrap_or("");
    request.app.db.read(|db| {
        let invitation = Invitation::pending(db, token)?;
        let needs_code = invitation.is_none() && setting::get(db, setting::REQUIRE_INVITE, false)?;
        Ok((invitation, needs_code))
    })
}

pub fn forgot_page(request: &mut Request) -> Result<Response> {
    show(&ForgotPassword {
        page: request.page(None),
        is_sent: request.text("step") == "pending",
    })
}

/// Answers the same whether or not somebody has this address.
pub fn forgot(request: &mut Request) -> Result<Response> {
    let app = &request.app;
    let email = request.text("email");
    let time = clock::unix(clock::now());
    let network = format!("reset {}", request.network());
    let address = format!(
        "reset for {}",
        app.secret.fingerprint(&user::normalize_email(email))
    );
    let valid_for = RESET_LINK_VALID_FOR.as_secs();
    // Counted also when nobody has this address. Whoever asks too often is not told, because the last email is
    // still there.
    let is_allowed = app
        .limits
        .hit(&network, RESETS_PER_NETWORK, 60 * MINUTE, time)
        && app.limits.hit(&address, RESET_EMAILS, valid_for, time);
    if !is_allowed {
        eprintln!("email not sent: too many password resets were asked for");
    } else if let Some(user) = app.db.read(|db| User::find_by_email(db, email))? {
        let purpose = Purpose::PasswordReset;
        let token = link_token(request, purpose, &user, RESET_LINK_VALID_FOR);
        let link = format!("{}/password_reset/edit?token={token}", app.config.base_url);
        if let Err(error) = app.mailer.password_reset(&user.email, &link) {
            eprintln!("email not sent: {error}");
        }
    }
    redirect("/password_reset/new?step=pending")
}

pub fn reset_page(request: &mut Request) -> Result<Response> {
    if user_of_link(request, Purpose::PasswordReset)?.is_none() {
        return broken_reset_link(request);
    }
    show(&ResetPassword {
        page: request.page(None),
        token: request.text("token"),
        problems: String::new(),
    })
}

pub fn reset(request: &mut Request) -> Result<Response> {
    let Some(user) = user_of_link(request, Purpose::PasswordReset)? else {
        return broken_reset_link(request);
    };
    let password = request.text("user[password]");
    let mut problems: Vec<&str> = password::unusable(password).into_iter().collect();
    if password != request.text("user[password_confirmation]") {
        problems.push("Password Confirmation doesn't match Password");
    }
    if !problems.is_empty() {
        return show_problems(&ResetPassword {
            page: request.page(None),
            token: request.text("token"),
            problems: sentence(&problems),
        });
    }
    let hash = password::hash(password)?;
    // Whoever knew the old password may still be signed in somewhere.
    request.app.db.write(|db| {
        user.set_password(db, &hash)?;
        session::end_all(db, user.id)
    })?;
    request.end_session();
    request.notice("Your password has been reset.");
    redirect("/sessions/new")
}

fn broken_reset_link(request: &mut Request) -> Result<Response> {
    request.alert("Invalid token.");
    redirect("/password_reset/new")
}

/// Sends the link that `confirm_email` waits for.
pub fn send_confirmation(request: &Request, user: &User) -> Result<()> {
    let app = &request.app;
    let token = link_token(
        request,
        Purpose::EmailConfirmation,
        user,
        CONFIRMATION_VALID_FOR,
    );
    let link = format!(
        "{}/email_confirmation/new?token={token}",
        app.config.base_url
    );
    let to = user.unconfirmed_email.as_deref().unwrap_or("");
    app.mailer.email_confirmation(to, &link)
}

pub fn confirm_email(request: &mut Request) -> Result<Response> {
    let is_confirmed = match user_of_link(request, Purpose::EmailConfirmation)? {
        Some(user) => request.app.db.write(|db| {
            let Some(email) = &user.unconfirmed_email else {
                return Ok(false);
            };
            // Somebody else may have taken the address in the meantime.
            if User::find_by_email(db, email)?.is_some() {
                return Ok(false);
            }
            user.set_email(db, email)?;
            Ok(true)
        })?,
        None => false,
    };
    if is_confirmed {
        request.notice("Your email has been confirmed. Please log in with your new email address.");
    } else {
        request.alert("Invalid or expired confirmation link.");
    }
    redirect("/sessions/new")
}

/// A link stops working when the thing that it changes was changed.
fn changes_with(purpose: Purpose, user: &User) -> &str {
    let state = match purpose {
        Purpose::EmailConfirmation => &user.unconfirmed_email,
        _ => &user.password_hash,
    };
    state.as_deref().unwrap_or("")
}

fn link_token(request: &Request, purpose: Purpose, user: &User, valid_for: Duration) -> String {
    let secret = &request.app.secret;
    let state = secret.fingerprint(changes_with(purpose, user));
    secret.sign(purpose, &format!("{} {state}", user.id), Some(valid_for))
}

fn user_of_link(request: &Request, purpose: Purpose) -> Result<Option<User>> {
    let secret = &request.app.secret;
    let value = secret.verify(purpose, request.text("token"));
    let Some((id, state)) = value.as_deref().and_then(|value| value.split_once(' ')) else {
        return Ok(None);
    };
    let Ok(id) = id.parse::<Id>() else {
        return Ok(None);
    };
    let user = request.app.db.read(|db| User::find(db, id))?;
    Ok(user.filter(|user| secret.fingerprint(changes_with(purpose, user)) == state))
}
