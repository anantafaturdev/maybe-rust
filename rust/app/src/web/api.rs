//! The public API under `/api/v1`: who asks, how often, and the answers. Cookies count for nothing here.

pub mod chats;
mod transactions;

pub use transactions::{create, delete, index as transactions, show, update};

use axum::http::header::{CONTENT_TYPE, RETRY_AFTER};
use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::request::Request;
use crate::clock;
use crate::error::Result;
use crate::model::account::Account;
use crate::model::api_key::{ApiKey, SCOPES};
use crate::model::family::Family;
use crate::model::user::User;
use crate::money::Currency;

/// Requests in an hour with one key, or from one address without one: what a self-hosted Rails app allows.
const PER_HOUR: u32 = 10_000;
/// Requests in an hour from one address, however many keys it uses.
const PER_ADDRESS: u32 = 20_000;
const HOUR: u64 = 3600;

pub fn answer(status: StatusCode, body: &Value) -> Response {
    let headers = [(CONTENT_TYPE, "application/json; charset=utf-8")];
    (status, headers, body.to_string()).into_response()
}

pub fn problem(status: StatusCode, error: &str, message: &str) -> Response {
    answer(status, &json!({ "error": error, "message": message }))
}

pub fn not_found(what: &str) -> Response {
    problem(StatusCode::NOT_FOUND, "not_found", what)
}

/// Whoever sent the key.
pub struct Caller {
    pub user: User,
    pub family: Family,
    scopes: Vec<String>,
    key: ApiKey,
}

impl Caller {
    /// Reading is also allowed with `read_write`.
    pub fn may(&self, write: bool) -> std::result::Result<(), Box<Response>> {
        let has = |wanted: &str| self.scopes.iter().any(|scope| scope == wanted);
        if has("read_write") || (!write && has("read")) {
            return Ok(());
        }
        let needed = if write { "write" } else { "read" };
        Err(Box::new(problem(
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            &format!("This action requires the '{needed}' scope"),
        )))
    }
}

/// Counts the request against the limits of its address and of what else is named. The answer if one of
/// them is used up.
pub fn throttle(request: &Request, keys: &[(String, u32, u64)]) -> Option<Response> {
    let now = clock::unix(clock::now());
    for (key, limit, period) in keys {
        if !request.app.limits.hit(key, *limit, *period, now).allowed {
            let body = json!({ "error": "Rate limit exceeded. Try again later." });
            let mut response = answer(StatusCode::TOO_MANY_REQUESTS, &body);
            let after = HeaderValue::from_static("60");
            response.headers_mut().insert(RETRY_AFTER, after);
            return Some(response);
        }
    }
    None
}

/// Whose key this is.
fn identify(request: &Request) -> Result<Option<Caller>> {
    let Some(given) = request.header("x-api-key") else {
        return Ok(None);
    };
    let db = &request.app.db;
    let caller = db.read(|db| {
        let Some(key) = ApiKey::find(db, given)? else {
            return Ok(None);
        };
        let Some(user) = User::find(db, key.user_id)? else {
            return Ok(None);
        };
        let scopes = SCOPES.iter().filter(|scope| **scope == key.scope);
        Ok(Some(Caller {
            family: Family::find(db, user.family_id)?,
            scopes: scopes.map(|scope| (*scope).to_owned()).collect(),
            user,
            key,
        }))
    })?;
    if let Some(caller) = &caller
        && caller.key.is_use_unknown()
    {
        db.write(|db| caller.key.used(db))?;
    }
    Ok(caller)
}

/// Runs `handler` for whoever the key or token belongs to, within the limits.
pub fn handle(
    request: &mut Request,
    handler: impl FnOnce(&mut Request, &Caller) -> Result<Response>,
) -> Result<Response> {
    let ip = request.ip();
    let mut limits = vec![(format!("address {ip}"), PER_ADDRESS, HOUR)];
    if request.header("x-api-key").is_none() {
        limits.push((format!("api {ip}"), PER_HOUR, HOUR));
    }
    if let Some(refusal) = throttle(request, &limits) {
        return Ok(refusal);
    }
    let Some(caller) = identify(request)? else {
        let message = "API key is invalid, expired, or missing";
        return Ok(problem(StatusCode::UNAUTHORIZED, "unauthorized", message));
    };
    let now = clock::unix(clock::now());
    let name = format!("key {}", caller.key.id);
    let hit = request.app.limits.hit(&name, PER_HOUR, HOUR, now);
    let mut response = if hit.allowed {
        handler(request, &caller).unwrap_or_else(|error| {
            eprintln!("API {}: {error}", request.path);
            problem(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_server_error",
                "Something went wrong",
            )
        })
    } else {
        let message = format!("Rate limit exceeded. Try again in {} seconds.", hit.reset);
        let body = json!({
            "error": "rate_limit_exceeded",
            "message": message,
            "details": { "limit": PER_HOUR, "current": hit.used, "reset_in_seconds": hit.reset },
        });
        let mut response = answer(StatusCode::TOO_MANY_REQUESTS, &body);
        let after = HeaderValue::from(hit.reset);
        response.headers_mut().insert(RETRY_AFTER, after);
        response
    };
    for (name, value) in [
        ("x-ratelimit-limit", u64::from(PER_HOUR)),
        ("x-ratelimit-remaining", u64::from(hit.remaining)),
        ("x-ratelimit-reset", hit.reset),
    ] {
        response
            .headers_mut()
            .insert(name, HeaderValue::from(value));
    }
    Ok(response)
}

/// A stored time, such as `2026-01-02 10:11:12.000000`, as `2026-01-02T10:11:12Z`.
pub fn iso(stored: &str) -> String {
    match (stored.get(..10), stored.get(11..19)) {
        (Some(date), Some(time)) => format!("{date}T{time}Z"),
        _ => stored.to_owned(),
    }
}

/// The same with thousandths.
fn iso_thousandths(stored: &str) -> String {
    match (stored.get(..10), stored.get(11..23)) {
        (Some(date), Some(time)) => format!("{date}T{time}Z"),
        _ => stored.to_owned(),
    }
}

/// The page and the number per page that were asked for.
pub fn page_of(request: &Request, usual: usize) -> (usize, usize) {
    let number = |name| request.text(name).parse::<usize>().unwrap_or(0);
    let per_page = match number("per_page") {
        limit @ 1..=100 => limit,
        _ => usual,
    };
    (number("page").max(1), per_page)
}

/// A page after the last one is the last one, like in the Rails app.
pub fn within(page: usize, per_page: usize, total: usize) -> usize {
    page.min(total.div_ceil(per_page).max(1))
}

pub fn pagination(page: usize, per_page: usize, total: usize) -> Value {
    json!({
        "page": page,
        "per_page": per_page,
        "total_count": total,
        "total_pages": total.div_ceil(per_page).max(1),
    })
}

pub fn accounts(request: &mut Request) -> Result<Response> {
    handle(request, |request, caller| {
        if let Err(refusal) = caller.may(false) {
            return Ok(*refusal);
        }
        let family = &caller.family;
        let (page, per_page) = page_of(request, 25);
        let accounts = request
            .app
            .db
            .read(|db| Account::visible_in(db, family.id))?;
        let page = within(page, per_page, accounts.len());
        let shown: Vec<Value> = accounts
            .iter()
            .skip((page - 1).saturating_mul(per_page))
            .take(per_page)
            .map(|account| {
                let currency = Currency::new(&account.currency, &family.locale);
                json!({
                    "id": account.id.to_string(),
                    "name": account.name,
                    "balance": account.balance.format(&currency),
                    "currency": account.currency,
                    "classification": if account.kind.is_liability { "liability" } else { "asset" },
                    "account_type": account.kind.key,
                })
            })
            .collect();
        let pagination = pagination(page, per_page, accounts.len());
        Ok(answer(
            StatusCode::OK,
            &json!({ "accounts": shown, "pagination": pagination }),
        ))
    })
}

pub fn usage(request: &mut Request) -> Result<Response> {
    handle(request, |request, caller| {
        if let Err(refusal) = caller.may(false) {
            return Ok(*refusal);
        }
        let key = &caller.key;
        let time = clock::now();
        let now = clock::unix(time);
        let used = request.app.limits.used(&format!("key {}", key.id), now);
        let reset = (now / HOUR + 1) * HOUR - now;
        let reset_at = time + std::time::Duration::from_secs(reset);
        let body = json!({
            "api_key": {
                "name": key.name,
                "scopes": caller.scopes,
                "last_used_at": key.last_used_at.as_deref().map(iso_thousandths),
                "created_at": iso_thousandths(&key.created_at),
            },
            "rate_limit": {
                "tier": "standard",
                "limit": PER_HOUR,
                "current_count": used,
                "remaining": PER_HOUR.saturating_sub(used),
                "reset_in_seconds": reset,
                "reset_at": iso_thousandths(&clock::timestamp(reset_at)),
            },
        });
        Ok(answer(StatusCode::OK, &body))
    })
}

/// Any other address under `/api/`.
pub fn unknown(request: &mut Request) -> Result<Response> {
    handle(request, |_, _| {
        Ok(problem(
            StatusCode::NOT_FOUND,
            "record_not_found",
            "The requested resource was not found",
        ))
    })
}
