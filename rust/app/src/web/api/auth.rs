//! `/api/v1/auth`: the mobile app signs up and in, and gets tokens for its device.

use axum::http::StatusCode;
use axum::response::Response;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::super::request::Request;
use super::{HOUR, PER_HOUR, answer, throttle};
use crate::auth::{password, totp};
use crate::clock;
use crate::error::Result;
use crate::id::Id;
use crate::model::family::Family;
use crate::model::user::{self, User};
use crate::model::{invitation, oauth, setting};

/// How long the tokens of a device last, in seconds: 30 days.
const DEVICE_TOKEN_LIFE: i64 = 30 * 24 * 60 * 60;
const DEVICE_FIELDS: [&str; 5] = [
    "device_id",
    "device_name",
    "device_type",
    "os_version",
    "app_version",
];

/// A field that was sent as JSON or in a form, such as `user` `email`.
fn field(request: &Request, path: &[&str]) -> String {
    match request.json() {
        Some(body) => {
            let found = path.iter().try_fold(body, |value, name| value.get(name));
            match found {
                Some(Value::String(text)) => text.clone(),
                Some(Value::Number(number)) => number.to_string(),
                _ => String::new(),
            }
        }
        None => {
            let mut parts = path.iter();
            let mut name = parts
                .next()
                .map_or_else(String::new, |&part| part.to_owned());
            for part in parts {
                name = format!("{name}[{part}]");
            }
            request.text(&name).to_owned()
        }
    }
}

fn refused(status: StatusCode, error: &str) -> Response {
    answer(status, &json!({ "error": error }))
}

fn invalid(errors: &[&str]) -> Response {
    answer(
        StatusCode::UNPROCESSABLE_ENTITY,
        &json!({ "errors": errors }),
    )
}

/// The limits for requests without a token.
fn limited(request: &Request) -> Option<Response> {
    let key = format!("api {}", request.ip());
    throttle(request, &[(key, PER_HOUR, HOUR)])
}

/// The device that is described in the request, if nothing is missing.
struct Device {
    fields: Vec<String>,
}

impl Device {
    fn of(request: &Request) -> Option<Self> {
        let fields: Vec<String> = DEVICE_FIELDS
            .iter()
            .map(|name| field(request, &["device", name]))
            .collect();
        let is_whole = fields.iter().all(|value| !value.trim().is_empty());
        is_whole.then_some(Self { fields })
    }

    fn is_known_type(&self) -> bool {
        self.fields
            .get(2)
            .is_some_and(|kind| ["ios", "android"].contains(&kind.as_str()))
    }

    /// Saves the device of this person, ends its earlier tokens and gives new ones.
    fn sign_in(&self, db: &Connection, user: Id) -> Result<oauth::Tokens> {
        let [id, name, kind, os, app] = self.fields.as_slice() else {
            return Err("a device has five fields".into());
        };
        let time = clock::timestamp(clock::now());
        db.execute(
            "INSERT INTO mobile_devices (user_id, device_id, device_name, device_type, os_version, app_version,
                                         last_seen_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?7)
             ON CONFLICT (user_id, device_id) DO UPDATE SET device_name = ?3, device_type = ?4, os_version = ?5,
                 app_version = ?6, last_seen_at = ?7, updated_at = ?7",
            params![user, id, name, kind, os, app, time],
        )?;
        let known: Option<i64> = db
            .query_row(
                "SELECT oauth_application_id FROM mobile_devices WHERE user_id = ?1 AND device_id = ?2",
                params![user, id],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        let client = match known {
            Some(client) => client,
            None => {
                let (client, ..) = oauth::register(
                    db,
                    &format!("Mobile App - {id}"),
                    "maybe://oauth/callback",
                    "read_write",
                    false,
                    None,
                )?;
                db.execute(
                    "UPDATE mobile_devices SET oauth_application_id = ?3 WHERE user_id = ?1 AND device_id = ?2",
                    params![user, id, client],
                )?;
                client
            }
        };
        oauth::revoke_all(db, client, user)?;
        oauth::issue(db, client, user, "read_write", DEVICE_TOKEN_LIFE)
    }
}

fn tokens(tokens: &oauth::Tokens) -> Value {
    json!({
        "access_token": tokens.access,
        "refresh_token": tokens.refresh,
        "token_type": "Bearer",
        "expires_in": tokens.expires_in,
        "created_at": tokens.created_at,
    })
}

fn signed_in(db: &Connection, user: Id, device: &Device) -> Result<Value> {
    let mut body = tokens(&device.sign_in(db, user)?);
    let person = db.query_row(
        "SELECT email, first_name, last_name FROM users WHERE id = ?",
        [user],
        |row| {
            Ok(json!({
                "id": user.to_string(),
                "email": row.get::<_, String>(0)?,
                "first_name": row.get::<_, Option<String>>(1)?,
                "last_name": row.get::<_, Option<String>>(2)?,
            }))
        },
    )?;
    if let Value::Object(fields) = &mut body {
        fields.insert("user".to_owned(), person);
    }
    Ok(body)
}

pub fn signup(request: &mut Request) -> Result<Response> {
    if let Some(refusal) = limited(request) {
        return Ok(refusal);
    }
    let code = field(request, &["invite_code"]);
    let (needs_code, is_code) = request.app.db.read(|db| {
        let needs_code = setting::get(db, setting::REQUIRE_INVITE, false)?;
        let is_code: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM invite_codes WHERE token = ?)",
            [code.to_lowercase()],
            |row| row.get(0),
        )?;
        Ok((needs_code, is_code))
    })?;
    if code.is_empty() {
        if needs_code {
            return Ok(refused(StatusCode::FORBIDDEN, "Invite code is required"));
        }
    } else if !is_code {
        return Ok(refused(StatusCode::FORBIDDEN, "Invalid invite code"));
    }

    let password = field(request, &["user", "password"]);
    let problems = match password::unusable(&password) {
        Some(problem) => vec![problem],
        None => password::weaknesses(&password),
    };
    if !problems.is_empty() {
        return Ok(invalid(&problems));
    }
    let Some(device) = Device::of(request) else {
        let error = "Device information is required";
        return Ok(refused(StatusCode::BAD_REQUEST, error));
    };
    let email = user::normalize_email(&field(request, &["user", "email"]));
    if email.is_empty() {
        return Ok(invalid(&["Email can't be blank"]));
    }
    if !user::is_email(&email) {
        return Ok(invalid(&["Email is invalid"]));
    }
    if !device.is_known_type() {
        return Ok(invalid(&["Device type is not included in the list"]));
    }
    let names = ["first_name", "last_name"]
        .map(|name| Some(field(request, &["user", name])).filter(|name| !name.is_empty()));

    let hash = password::hash(&password)?;
    let made = request.app.db.write(|db| {
        if User::find_by_email(db, &email)?.is_some() {
            return Ok(Err("Email has already been taken"));
        }
        if !code.is_empty() && !invitation::claim_code(db, &code)? {
            return Ok(Err("Invalid invite code"));
        }
        let user = User::create(db, Family::create(db)?, &email, &hash, "admin")?;
        db.execute(
            "UPDATE users SET first_name = ?2, last_name = ?3 WHERE id = ?1",
            params![user, names[0], names[1]],
        )?;
        signed_in(db, user, &device).map(Ok)
    })?;
    Ok(match made {
        Ok(body) => answer(StatusCode::CREATED, &body),
        Err(problem) => invalid(&[problem]),
    })
}

pub fn login(request: &mut Request) -> Result<Response> {
    if let Some(refusal) = limited(request) {
        return Ok(refusal);
    }
    let email = field(request, &["email"]);
    let found = request.app.db.read(|db| User::find_by_email(db, &email))?;
    let hash = found
        .as_ref()
        .and_then(|user| user.password_hash.as_deref());
    let is_right = password::verify(&field(request, &["password"]), hash);
    let Some(user) = found.filter(|_| is_right) else {
        let error = "Invalid email or password";
        return Ok(refused(StatusCode::UNAUTHORIZED, error));
    };
    if user.otp_required {
        let code = field(request, &["otp_code"]);
        let secret = user.otp_secret.as_deref().unwrap_or("");
        let is_code = !code.is_empty()
            && (totp::verify(secret, code.trim(), clock::unix(clock::now()))
                || request
                    .app
                    .db
                    .write(|db| user.use_backup_code(db, &code.to_lowercase()))?);
        if !is_code {
            let body =
                json!({ "error": "Two-factor authentication required", "mfa_required": true });
            return Ok(answer(StatusCode::UNAUTHORIZED, &body));
        }
    }
    let Some(device) = Device::of(request).filter(Device::is_known_type) else {
        let error = "Device information is required";
        return Ok(refused(StatusCode::BAD_REQUEST, error));
    };
    let body = request.app.db.write(|db| signed_in(db, user.id, &device))?;
    Ok(answer(StatusCode::OK, &body))
}

pub fn refresh(request: &mut Request) -> Result<Response> {
    if let Some(refusal) = limited(request) {
        return Ok(refusal);
    }
    let token = field(request, &["refresh_token"]);
    if token.is_empty() {
        let error = "Refresh token is required";
        return Ok(refused(StatusCode::BAD_REQUEST, error));
    }
    let device = field(request, &["device", "device_id"]);
    let fresh = request.app.db.write(|db| {
        let Some((client, user, scopes)) = oauth::refreshable(db, &token)? else {
            return Ok(None);
        };
        let next = oauth::issue(db, client, user, &scopes, DEVICE_TOKEN_LIFE)?;
        oauth::revoke(db, None, &token)?;
        db.execute(
            "UPDATE mobile_devices SET last_seen_at = ?3 WHERE user_id = ?1 AND device_id = ?2",
            params![user, device, clock::timestamp(clock::now())],
        )?;
        Ok(Some(next))
    })?;
    Ok(match fresh {
        Some(fresh) => answer(StatusCode::OK, &tokens(&fresh)),
        None => refused(StatusCode::UNAUTHORIZED, "Invalid refresh token"),
    })
}
