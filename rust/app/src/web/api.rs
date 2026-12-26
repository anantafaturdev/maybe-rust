//! The public API. So far only the list of accounts; the rest comes with OAuth and rate limits.

use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::request::Request;
use crate::error::Result;
use crate::model::account::Account;
use crate::model::api_key::{ApiKey, SCOPES};
use crate::model::family::Family;
use crate::model::user::User;
use crate::money::Currency;

fn answer(status: StatusCode, body: &Value) -> Response {
    let headers = [(CONTENT_TYPE, "application/json; charset=utf-8")];
    (status, headers, body.to_string()).into_response()
}

/// The household of the key in `X-Api-Key`, or none.
fn family_of(request: &Request) -> Result<Option<Family>> {
    let Some(given) = request.header("x-api-key") else {
        return Ok(None);
    };
    let db = &request.app.db;
    let found = db.read(|db| {
        let Some(key) = ApiKey::find(db, given)? else {
            return Ok(None);
        };
        if !SCOPES.contains(&key.scope.as_str()) {
            return Ok(None);
        }
        let Some(user) = User::find(db, key.user_id)? else {
            return Ok(None);
        };
        Ok(Some((key, Family::find(db, user.family_id)?)))
    })?;
    let Some((key, family)) = found else {
        return Ok(None);
    };
    db.write(|db| key.used(db))?;
    Ok(Some(family))
}

pub fn accounts(request: &mut Request) -> Result<Response> {
    let Some(family) = family_of(request)? else {
        let body = json!({ "error": "unauthorized", "message": "Access token is invalid, expired, or missing" });
        return Ok(answer(StatusCode::UNAUTHORIZED, &body));
    };
    let number = |name| request.text(name).parse::<usize>().unwrap_or(0);
    let page = number("page").max(1);
    let per_page = match number("per_page") {
        limit @ 1..=100 => limit,
        _ => 25,
    };
    let accounts = request
        .app
        .db
        .read(|db| Account::visible_in(db, family.id))?;
    let total = accounts.len();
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
    let pagination = json!({
        "page": page,
        "per_page": per_page,
        "total_count": total,
        "total_pages": total.div_ceil(per_page).max(1),
    });
    Ok(answer(
        StatusCode::OK,
        &json!({ "accounts": shown, "pagination": pagination }),
    ))
}
