//! Connecting banks with Plaid: the pages, the jobs that import and remove connections, and the calls of Plaid
//! that say when something changed.

use askama::Template;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use ring::{digest, signature};
use serde_json::{Value, json};

use super::App;
use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use crate::auth::{from_base64, seal, to_hex};
use crate::clock;
use crate::config;
use crate::error::Result;
use crate::id::Id;
use crate::model::family::Family;
use crate::model::job::{self, Job};
use crate::model::plaid::{self as bank, Item};
use crate::model::{period, sync, syncs};
use crate::plaid::Plaid;

/// Plaid signs what it sends, and it may not be older than this.
const MAX_AGE_SECONDS: u64 = 5 * 60;
const WEBHOOKS_PER_MINUTE: u32 = 120;

#[derive(Template)]
#[template(path = "plaid/link.html")]
struct Link<'a> {
    token: &'a str,
    region: &'a str,
    item: String,
    is_update: bool,
}

impl App {
    /// The keys for a region, if there are any.
    pub fn plaid(&self, is_eu: bool) -> Option<&config::Plaid> {
        if is_eu {
            self.config.plaid_eu.as_ref()
        } else {
            self.config.plaid.as_ref()
        }
    }

    fn token_key(&self) -> [u8; 32] {
        self.secret.derive(bank::TOKEN_KEY)
    }

    pub fn plaid_sync_later(&self, family: Id, item: Id) -> Result<()> {
        let key = format!("plaid_sync {item}");
        let payload = json!({ "item": item.to_string() });
        self.later("plaid_sync", Some(family), Some(&key), &payload)
    }

    /// Tells Plaid to forget connections whose data was deleted here.
    pub fn plaid_forget_later(&self, items: &[Item]) -> Result<()> {
        if items.is_empty() {
            return Ok(());
        }
        let list: Vec<Value> = items
            .iter()
            .map(|item| json!({ "eu": item.is_eu, "token": item.access_token }))
            .collect();
        self.later("plaid_forget", None, None, &json!({ "items": list }))
    }
}

/// Asks Plaid for the token that its window is opened with.
fn link(request: &mut Request, current: &Current, item: Option<&Item>) -> Result<Response> {
    let is_eu = item.map_or(request.text("region") == "eu", |item| item.is_eu);
    let app = request.app.clone();
    let Some(settings) = app.plaid(is_eu) else {
        return missing(request, current);
    };
    let access_token = item
        .map(|item| seal::open(&app.token_key(), &item.access_token))
        .transpose()?;
    let base = &app.config.base_url;
    let webhook = format!("{base}/webhooks/plaid{}", if is_eu { "_eu" } else { "" });
    let token = Plaid::new(settings, is_eu).link_token(
        &current.family.id.to_string(),
        &webhook,
        &format!("{base}/accounts"),
        request.text("accountable_type"),
        access_token.as_deref(),
    );
    let token = match token {
        Ok(token) => token,
        Err(error) => {
            eprintln!("{error}");
            request.alert("Plaid could not be reached. Please try again.");
            return redirect("/accounts");
        }
    };
    let dialog = Link {
        token: &token,
        region: if is_eu { "eu" } else { "us" },
        item: item.map(|item| item.id.to_string()).unwrap_or_default(),
        is_update: item.is_some(),
    };
    let crumbs = &["Home", "Accounts"];
    show_dialog(request, current, StatusCode::OK, crumbs, &dialog)
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    link(request, current, None)
}

/// The connection of the address, if it belongs to the household.
fn find(request: &Request, current: &Current) -> Result<Option<Item>> {
    let Ok(id) = request.text("id").parse::<Id>() else {
        return Ok(None);
    };
    let found = request.app.db.read(|db| Item::find(db, id))?;
    Ok(found.filter(|item| item.family_id == current.family.id))
}

/// The window of Plaid again, for a bank that wants a new sign-in.
pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    match find(request, current)? {
        Some(item) => link(request, current, Some(&item)),
        None => missing(request, current),
    }
}

/// What the window of Plaid gives back after a bank was chosen.
pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let is_eu = request.text("plaid_item[region]") == "eu";
    let app = request.app.clone();
    let public_token = request.text("plaid_item[public_token]");
    let Some(settings) = app.plaid(is_eu).filter(|_| !public_token.is_empty()) else {
        return missing(request, current);
    };
    let (access_token, plaid_id) = match Plaid::new(settings, is_eu).exchange(public_token) {
        Ok(found) => found,
        Err(error) => {
            eprintln!("{error}");
            request.alert("The bank could not be connected. Please try again.");
            return redirect("/accounts");
        }
    };
    let name = request.text("plaid_item[name]").trim();
    let name = if name.is_empty() { "Bank" } else { name };
    let sealed = seal::seal(&app.token_key(), &access_token)?;
    let family = current.family.id;
    let item = app
        .db
        .write(|db| bank::create(db, family, name, &plaid_id, &sealed, is_eu))?;
    app.plaid_sync_later(family, item)?;
    request.notice("Account linked successfully. Please wait for accounts to sync.");
    redirect("/accounts")
}

pub fn sync_item(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(item) = find(request, current)? else {
        return missing(request, current);
    };
    request.app.plaid_sync_later(current.family.id, item.id)?;
    redirect(&request.back_or("/accounts"))
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(item) = find(request, current)? else {
        return missing(request, current);
    };
    request.app.db.write(|db| bank::set_leaving(db, item.id))?;
    let key = format!("plaid_remove {}", item.id);
    let payload = json!({ "item": item.id.to_string() });
    let family = Some(current.family.id);
    request
        .app
        .later("plaid_remove", family, Some(&key), &payload)?;
    request.notice("Accounts scheduled for deletion.");
    redirect("/accounts")
}

/// Imports what is new at the bank, and calculates the balances of its accounts.
pub fn run_sync(app: &App, next: &Job) -> Result<()> {
    let id = next.id_of("item")?;
    let Some(item) = app.db.read(|db| Item::find(db, id))? else {
        return Ok(());
    };
    if item.is_leaving {
        return Ok(());
    }
    let family = app.db.read(|db| Family::find(db, item.family_id))?;
    let record = app.db.write(|db| syncs::start(db, "PlaidItem", id))?;
    let done = import(app, &item, &family);
    app.db.write(|db| match &done {
        Ok(()) => syncs::complete(db, record, family.id),
        Err(error) => syncs::fail(db, record, &error.to_string()),
    })?;
    done
}

fn import(app: &App, item: &Item, family: &Family) -> Result<()> {
    let settings = app
        .plaid(item.is_eu)
        .ok_or("there are no Plaid keys for this connection")?;
    let token = seal::open(&app.token_key(), &item.access_token)?;
    let today = period::today(family.timezone.as_deref());
    let plaid = Plaid::new(settings, item.is_eu);
    let snapshot = match bank::fetch(plaid, &token, item.cursor.as_deref(), today) {
        Ok(snapshot) => snapshot,
        // Only the person can help, by signing in at the bank again.
        Err(error) if error.code == "ITEM_LOGIN_REQUIRED" => {
            return app
                .db
                .write(|db| bank::set_requires_update(db, item.id, true));
        }
        Err(error) => return Err(error.to_string().into()),
    };
    let accounts = app.db.write(|db| {
        // Removed while Plaid was answering.
        if Item::find(db, item.id)?.is_none_or(|item| item.is_leaving) {
            return Ok(Vec::new());
        }
        bank::save(db, item, today, &snapshot)
    })?;
    // One at a time, so that others can write in between.
    for account in accounts {
        app.db
            .write(|db| sync::update_and_match(db, account, family))?;
    }
    Ok(())
}

/// Tells Plaid to forget a connection. Only a missing answer is worth another try.
fn forget(app: &App, is_eu: bool, sealed: &str) -> Result<()> {
    let Some(settings) = app.plaid(is_eu) else {
        return Ok(());
    };
    let token = seal::open(&app.token_key(), sealed)?;
    match Plaid::new(settings, is_eu).remove(&token) {
        Err(error) if error.code.is_empty() => Err(error.to_string().into()),
        Err(error) if error.code != "ITEM_NOT_FOUND" => {
            eprintln!("{error}");
            Ok(())
        }
        _ => Ok(()),
    }
}

pub fn run_remove(app: &App, next: &Job) -> Result<()> {
    let id = next.id_of("item")?;
    let Some(item) = app.db.read(|db| Item::find(db, id))? else {
        return Ok(());
    };
    forget(app, item.is_eu, &item.access_token)?;
    app.db.write(|db| bank::delete(db, &item))
}

pub fn run_forget(app: &App, next: &Job) -> Result<()> {
    let items = next.payload.get("items").and_then(Value::as_array);
    for item in items.into_iter().flatten() {
        let is_eu = item.get("eu").and_then(Value::as_bool) == Some(true);
        let token = item.get("token").and_then(Value::as_str).unwrap_or("");
        forget(app, is_eu, token)?;
    }
    Ok(())
}

/// How a connection is doing, for the list of accounts.
pub enum State {
    Syncing,
    RequiresUpdate,
    Failed,
    Synced(String),
    Never,
}

pub fn state(db: &rusqlite::Connection, item: &Item) -> Result<State> {
    if job::has_waiting(db, &format!("plaid_sync {}", item.id))? {
        return Ok(State::Syncing);
    }
    if item.requires_update {
        return Ok(State::RequiresUpdate);
    }
    Ok(match bank::last_sync(db, item.id)? {
        Some((true, _)) => State::Failed,
        Some((false, at)) => State::Synced(ago(at.unsigned_abs())),
        None => State::Never,
    })
}

/// Roughly how long ago, such as "5 minutes".
fn ago(seconds: u64) -> String {
    let plural = |count: u64, unit: &str| {
        let s = if count == 1 { "" } else { "s" };
        format!("{count} {unit}{s}")
    };
    match seconds {
        0..60 => "less than a minute".to_owned(),
        60..3_600 => plural(seconds / 60, "minute"),
        3_600..86_400 => plural(seconds / 3_600, "hour"),
        _ => plural(seconds / 86_400, "day"),
    }
}

/// Whether the call is signed by Plaid: a JWT of ES256, with the hash of the body in it.
fn verify(plaid: Plaid<'_>, header: &str, body: &[u8]) -> std::result::Result<(), &'static str> {
    let malformed = "the signature is malformed";
    let json = |part: &str| -> std::result::Result<Value, &'static str> {
        let bytes = from_base64(part).ok_or(malformed)?;
        serde_json::from_slice(&bytes).map_err(|_| malformed)
    };
    let (signed, sent) = header.rsplit_once('.').ok_or(malformed)?;
    let (head, claims) = signed.split_once('.').ok_or(malformed)?;
    let head = json(head)?;
    let text = |value: &Value, name: &str| {
        let found = value.get(name).and_then(Value::as_str);
        found.map(str::to_owned).ok_or(malformed)
    };
    if text(&head, "alg")? != "ES256" {
        return Err("the signature has the wrong algorithm");
    }
    let key = plaid
        .webhook_key(&text(&head, "kid")?)
        .map_err(|_| "the key of the signature is unknown")?;
    let coordinate = |name| from_base64(&text(&key, name)?).ok_or(malformed);
    let mut point = vec![4];
    point.extend(coordinate("x")?);
    point.extend(coordinate("y")?);
    let sent = from_base64(sent).ok_or(malformed)?;
    signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, point)
        .verify(signed.as_bytes(), &sent)
        .map_err(|_| "the signature does not match")?;
    let claims = json(claims)?;
    let issued = claims.get("iat").and_then(Value::as_u64).ok_or(malformed)?;
    if clock::unix(clock::now()).saturating_sub(issued) > MAX_AGE_SECONDS {
        return Err("the signature is too old");
    }
    let hash = to_hex(digest::digest(&digest::SHA256, body).as_ref());
    if text(&claims, "request_body_sha256")? != hash {
        return Err("the body was changed");
    }
    Ok(())
}

fn answer(status: StatusCode, body: &Value) -> Response {
    let kind = [(
        axum::http::header::CONTENT_TYPE,
        "application/json; charset=utf-8",
    )];
    (status, kind, body.to_string()).into_response()
}

fn webhook(request: &mut Request, is_eu: bool) -> Result<Response> {
    let app = request.app.clone();
    let now = Timestamp::try_from(clock::now()).map_or(0, Timestamp::as_second);
    let caller = format!("webhook {}", request.ip());
    let now = u64::try_from(now).unwrap_or(0);
    if !app
        .limits
        .hit(&caller, WEBHOOKS_PER_MINUTE, 60, now)
        .allowed
    {
        return Ok(StatusCode::TOO_MANY_REQUESTS.into_response());
    }
    let refuse = |why: &str| {
        let body = json!({ "error": format!("Invalid webhook: {why}") });
        Ok(answer(StatusCode::BAD_REQUEST, &body))
    };
    let Some(settings) = app.plaid(is_eu) else {
        return refuse("Plaid is not configured");
    };
    let header = request.header("plaid-verification").unwrap_or("");
    let body = request.raw_body();
    if let Err(why) = verify(Plaid::new(settings, is_eu), header, body) {
        return refuse(why);
    }
    let Ok(event) = serde_json::from_slice::<Value>(body) else {
        return refuse("the body is not JSON");
    };
    let text = |pointer| event.pointer(pointer).and_then(Value::as_str).unwrap_or("");
    let plaid_id = text("/item_id");
    match app.db.read(|db| Item::find_by_plaid_id(db, plaid_id))? {
        None => eprintln!("Plaid sent news about a connection that is not here"),
        Some(item) => match (text("/webhook_type"), text("/webhook_code")) {
            ("TRANSACTIONS", "SYNC_UPDATES_AVAILABLE")
            | ("INVESTMENTS_TRANSACTIONS" | "HOLDINGS", "DEFAULT_UPDATE") => {
                app.plaid_sync_later(item.family_id, item.id)?;
            }
            ("ITEM", "ERROR") if text("/error/error_code") == "ITEM_LOGIN_REQUIRED" => {
                app.db
                    .write(|db| bank::set_requires_update(db, item.id, true))?;
                app.live.changed(item.family_id);
            }
            (kind, code) => eprintln!("Plaid sent {kind} {code}, which nothing is done for"),
        },
    }
    Ok(answer(StatusCode::OK, &json!({ "received": true })))
}

pub fn webhook_us(request: &mut Request) -> Result<Response> {
    webhook(request, false)
}

pub fn webhook_eu(request: &mut Request) -> Result<Response> {
    webhook(request, true)
}
