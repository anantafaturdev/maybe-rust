//! OAuth 2 under `/oauth`, with the addresses that Doorkeeper gave the Rails app. Programs without a secret need
//! PKCE.

use askama::Template;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use super::api::{answer, throttle};
use super::request::{Current, Request, redirect};
use super::ui::{Page, show, show_with};
use crate::error::Result;
use crate::model::oauth::{self, Client};

/// How long tokens of other programs last, in seconds: a year, as in the Rails app.
const TOKEN_LIFE: i64 = 365 * 24 * 60 * 60;
/// Requests for tokens in a minute from one address.
const TOKENS_PER_MINUTE: u32 = 10;
/// The fields of a request for access, which the consent page sends on.
const FIELDS: [&str; 7] = [
    "client_id",
    "redirect_uri",
    "response_type",
    "scope",
    "state",
    "code_challenge",
    "code_challenge_method",
];

#[derive(Template)]
#[template(path = "oauth/authorize.html")]
struct Authorize<'a> {
    page: Page<'a>,
    client: &'a str,
    may_write: bool,
    fields: Vec<(&'static str, &'a str)>,
}

#[derive(Template)]
#[template(path = "oauth/problem.html")]
struct Problem<'a> {
    page: Page<'a>,
    problem: &'a str,
}

#[derive(Template)]
#[template(path = "oauth/applications.html")]
struct Applications<'a> {
    page: Page<'a>,
    clients: Vec<Client>,
    /// The id and secret of the one that was just added.
    new: Option<(String, String)>,
    problem: &'a str,
}

#[derive(Template)]
#[template(path = "oauth/authorized.html")]
struct Authorized<'a> {
    page: Page<'a>,
    clients: Vec<(i64, String)>,
}

/// A request for access that can be granted.
struct Asked {
    client: Client,
    redirect_uri: String,
    scopes: String,
    challenge: Option<(String, &'static str)>,
}

fn read(request: &Request) -> Result<std::result::Result<Asked, &'static str>> {
    let uid = request.text("client_id");
    let Some(client) = request.app.db.read(|db| Client::find(db, uid))? else {
        return Ok(Err("There is no program with this client id."));
    };
    let redirect_uri = request.text("redirect_uri").to_owned();
    if !client.leads_to(&redirect_uri) {
        return Ok(Err(
            "The address to return to is not one that this program registered.",
        ));
    }
    if request.text("response_type") != "code" {
        return Ok(Err("Only the response type \"code\" is supported."));
    }
    let scopes = match request.text("scope") {
        "" => "read",
        scopes => scopes,
    };
    if !client.may_ask(scopes) {
        return Ok(Err("This program may not ask for that access."));
    }
    let challenge = request.text("code_challenge");
    let method = match request.text("code_challenge_method") {
        "" | "plain" => "plain",
        "S256" => "S256",
        _ => return Ok(Err("The code challenge method must be S256 or plain.")),
    };
    let challenge = Some((challenge.to_owned(), method)).filter(|(text, _)| !text.is_empty());
    if challenge.is_none() && !client.confidential {
        return Ok(Err(
            "This program has to use PKCE: a code challenge is missing.",
        ));
    }
    Ok(Ok(Asked {
        scopes: scopes.to_owned(),
        client,
        redirect_uri,
        challenge,
    }))
}

fn problem(request: &Request, current: &Current, problem: &str) -> Result<Response> {
    let page = request.page(Some(current));
    show_with(StatusCode::BAD_REQUEST, &Problem { page, problem })
}

/// The address of the program, with more in its query.
fn back(address: &str, state: &str, more: &[(&str, &str)]) -> Result<Response> {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query.extend_pairs(more);
    if !state.is_empty() {
        query.append_pair("state", state);
    }
    let join = if address.contains('?') { '&' } else { '?' };
    redirect(&format!("{address}{join}{}", query.finish()))
}

pub fn consent_page(request: &mut Request, current: &Current) -> Result<Response> {
    let asked = match read(request)? {
        Ok(asked) => asked,
        Err(text) => return problem(request, current, text),
    };
    let fields = FIELDS
        .iter()
        .map(|name| (*name, request.text(name)))
        .filter(|(_, value)| !value.is_empty());
    show(&Authorize {
        page: request.page(Some(current)),
        client: &asked.client.name,
        may_write: asked.scopes.split_whitespace().any(|s| s == "read_write"),
        fields: fields.collect(),
    })
}

pub fn allow(request: &mut Request, current: &Current) -> Result<Response> {
    let asked = match read(request)? {
        Ok(asked) => asked,
        Err(text) => return problem(request, current, text),
    };
    let consent = oauth::Consent {
        client: asked.client.id,
        user: current.user.id,
        redirect_uri: &asked.redirect_uri,
        scopes: &asked.scopes,
        challenge: asked
            .challenge
            .as_ref()
            .map(|(challenge, method)| (challenge.as_str(), *method)),
    };
    let code = request.app.db.write(|db| oauth::grant(db, &consent))?;
    back(
        &asked.redirect_uri,
        request.text("state"),
        &[("code", &code)],
    )
}

pub fn deny(request: &mut Request, current: &Current) -> Result<Response> {
    let asked = match read(request)? {
        Ok(asked) => asked,
        Err(text) => return problem(request, current, text),
    };
    let more = [
        ("error", "access_denied"),
        (
            "error_description",
            "The resource owner denied the request.",
        ),
    ];
    back(&asked.redirect_uri, request.text("state"), &more)
}

/// A field that a program sent in a form or as JSON.
fn sent(request: &Request, name: &str) -> String {
    match request.json() {
        Some(body) => body
            .get(name)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        None => request.text(name).to_owned(),
    }
}

fn error(status: StatusCode, code: &str, description: &str) -> Response {
    answer(
        status,
        &json!({ "error": code, "error_description": description }),
    )
}

fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let (mut bits, mut count, mut bytes) = (0u32, 0, Vec::new());
    for letter in text.trim_end_matches('=').bytes() {
        let value = match letter {
            b'A'..=b'Z' => letter - b'A',
            b'a'..=b'z' => letter - b'a' + 26,
            b'0'..=b'9' => letter - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        bits = (bits << 6 | u32::from(value)) & 0x00ff_ffff;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push(u8::try_from((bits >> count) & 0xff).ok()?);
        }
    }
    Some(bytes)
}

/// The program that asks, from its id and, if it has one, its secret. Both can also be sent with Basic
/// authentication.
fn client_of(request: &Request) -> Result<Option<Client>> {
    let basic = request
        .header("authorization")
        .and_then(|value| value.strip_prefix("Basic "))
        .and_then(decode_base64)
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|pair| {
            let (id, secret) = pair.split_once(':')?;
            Some((id.to_owned(), secret.to_owned()))
        });
    let (uid, secret) =
        basic.unwrap_or_else(|| (sent(request, "client_id"), sent(request, "client_secret")));
    let client = request.app.db.read(|db| Client::find(db, &uid))?;
    Ok(client.filter(|client| !client.confidential || client.has_secret(&secret)))
}

fn tokens(tokens: &oauth::Tokens) -> Response {
    let body = json!({
        "access_token": tokens.access,
        "token_type": "Bearer",
        "expires_in": tokens.expires_in,
        "refresh_token": tokens.refresh,
        "scope": tokens.scopes,
        "created_at": tokens.created_at,
    });
    answer(StatusCode::OK, &body)
}

fn limited(request: &Request) -> Option<Response> {
    let key = format!("token {}", request.ip());
    throttle(request, &[(key, TOKENS_PER_MINUTE, 60)])
}

pub fn token(request: &mut Request) -> Result<Response> {
    if let Some(refusal) = limited(request) {
        return Ok(refusal);
    }
    let kind = sent(request, "grant_type");
    if !["authorization_code", "refresh_token"].contains(&kind.as_str()) {
        let text = "The authorization grant type is not supported.";
        return Ok(error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            text,
        ));
    }
    let Some(client) = client_of(request)? else {
        let text = "Client authentication failed.";
        return Ok(error(StatusCode::UNAUTHORIZED, "invalid_client", text));
    };
    let [code, redirect_uri, verifier, refresh] =
        ["code", "redirect_uri", "code_verifier", "refresh_token"].map(|name| sent(request, name));
    let issued = request.app.db.write(|db| {
        if kind == "authorization_code" {
            let redeemed = oauth::redeem(db, &client, &code, &redirect_uri, &verifier)?;
            return redeemed
                .map(|(user, scopes)| oauth::issue(db, client.id, user, &scopes, TOKEN_LIFE))
                .transpose();
        }
        let found = oauth::refreshable(db, &refresh)?.filter(|(owner, ..)| *owner == client.id);
        let Some((_, user, scopes)) = found else {
            return Ok(None);
        };
        oauth::revoke(db, Some(client.id), &refresh)?;
        oauth::issue(db, client.id, user, &scopes, TOKEN_LIFE).map(Some)
    })?;
    Ok(match issued {
        Some(issued) => tokens(&issued),
        None => error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "The provided authorization grant is invalid, expired or revoked.",
        ),
    })
}

pub fn revoke(request: &mut Request) -> Result<Response> {
    if let Some(refusal) = limited(request) {
        return Ok(refusal);
    }
    let Some(client) = client_of(request)? else {
        let text = "You are not authorized to revoke this token.";
        return Ok(error(StatusCode::FORBIDDEN, "unauthorized_client", text));
    };
    let token = sent(request, "token");
    request
        .app
        .db
        .write(|db| oauth::revoke(db, Some(client.id), &token))?;
    Ok(answer(StatusCode::OK, &json!({})))
}

/// The programs that may ask are added by whoever runs the installation.
fn is_super_admin(current: &Current) -> bool {
    current.user.role == "super_admin"
}

fn forbidden() -> Response {
    (StatusCode::FORBIDDEN, "Only for super admins.").into_response()
}

fn list(
    request: &Request,
    current: &Current,
    new: Option<(String, String)>,
    problem: &str,
) -> Result<Response> {
    let clients = request.app.db.read(Client::all)?;
    let status = if problem.is_empty() {
        StatusCode::OK
    } else {
        StatusCode::UNPROCESSABLE_ENTITY
    };
    let page = request.page(Some(current));
    show_with(
        status,
        &Applications {
            page,
            clients,
            new,
            problem,
        },
    )
}

pub fn applications(request: &mut Request, current: &Current) -> Result<Response> {
    if !is_super_admin(current) {
        return Ok(forbidden());
    }
    list(request, current, None, "")
}

/// An address that a browser may be sent to. Some kinds would run as a script.
fn is_address(text: &str) -> bool {
    text.split_once(':').is_some_and(|(scheme, rest)| {
        !rest.is_empty()
            && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
            && !["javascript", "data", "vbscript"].contains(&scheme.to_ascii_lowercase().as_str())
    })
}

pub fn register(request: &mut Request, current: &Current) -> Result<Response> {
    if !is_super_admin(current) {
        return Ok(forbidden());
    }
    let name = request.text("name").trim().to_owned();
    let addresses: Vec<&str> = request.text("redirect_uri").split_whitespace().collect();
    if name.is_empty() {
        return list(request, current, None, "Enter a name");
    }
    if addresses.is_empty() || !addresses.iter().all(|address| is_address(address)) {
        return list(
            request,
            current,
            None,
            "Enter addresses such as https://example.com/callback",
        );
    }
    let scopes = if request.text("write") == "1" {
        "read read_write"
    } else {
        "read"
    };
    let confidential = request.text("confidential") == "1";
    let addresses = addresses.join("\n");
    let owner = Some(current.user.id);
    let (_, uid, secret) = request
        .app
        .db
        .write(|db| oauth::register(db, &name, &addresses, scopes, confidential, owner))?;
    list(request, current, Some((uid, secret)), "")
}

pub fn unregister(request: &mut Request, current: &Current) -> Result<Response> {
    if !is_super_admin(current) {
        return Ok(forbidden());
    }
    if let Ok(id) = request.text("id").parse::<i64>() {
        request.app.db.write(|db| oauth::remove(db, id))?;
    }
    redirect("/oauth/applications")
}

pub fn authorized(request: &mut Request, current: &Current) -> Result<Response> {
    let user = current.user.id;
    let clients = request.app.db.read(|db| oauth::authorized(db, user))?;
    let page = request.page(Some(current));
    show(&Authorized { page, clients })
}

pub fn withdraw(request: &mut Request, current: &Current) -> Result<Response> {
    if let Ok(id) = request.text("id").parse::<i64>() {
        let user = current.user.id;
        request.app.db.write(|db| oauth::revoke_all(db, id, user))?;
    }
    redirect("/oauth/authorized_applications")
}
