//! What every request goes through: form fields, the check against foreign sites, signing in, and messages for
//! the next page.

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, HttpBody, to_bytes};
use axum::extract::{
    ConnectInfo, DefaultBodyLimit, FromRequest, Multipart, RawPathParams, Request as HttpRequest,
    State,
};
use axum::http::header::{
    ACCEPT, CACHE_CONTROL, CONTENT_LENGTH, CONTENT_TYPE, COOKIE, HOST, HeaderName, LOCATION,
    ORIGIN, REFERER, REFERRER_POLICY, SET_COOKIE, STRICT_TRANSPORT_SECURITY, USER_AGENT,
    X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{MethodFilter, MethodRouter};
use serde_json::Value;
use tokio::sync::OwnedSemaphorePermit;

use super::App;
use super::ui::Page;
use crate::auth::{random, to_hex, token::Purpose};
use crate::error::Result;
use crate::id::Id;
use crate::model::family::Family;
use crate::model::user::User;

/// Nothing that people type into a form comes close to this.
const MAX_FORM: usize = 64 * 1024;
/// Files that are uploaded, such as a picture or a CSV file, like in the Rails app.
pub const MAX_FILE: u64 = 10 * 1024 * 1024;
/// The one text field that holds a whole file.
const PASTED_FILE: &str = "import[raw_file_str]";
/// A whole form with a file.
pub const MAX_UPLOAD: usize = 11 * 1024 * 1024;
const SESSION_COOKIE: &str = "session_token";
const TWO_FACTOR_COOKIE: &str = "two_factor";
const FLASH_COOKIE: &str = "flash";
/// The longest that browsers keep a cookie.
const SESSION_DAYS: u32 = 400;

/// The longest that a large body may take. Others wait for it.
const UPLOAD_TIME: Duration = Duration::from_secs(300);

/// The fields of a form that was sent.
#[derive(Clone, Default)] // Something that travels with a request has to be `Clone`, but this is never cloned.
struct Form {
    fields: Vec<(String, String)>,
    files: Vec<(String, Arc<Upload>)>,
    /// Given back when the request is done, because the form is in memory until then.
    turn: Option<Arc<OwnedSemaphorePermit>>,
}

/// A file that was sent with a form. It waits in a temporary file, which is removed with the request.
pub struct Upload {
    pub path: PathBuf,
    pub filename: String,
    pub size: u64,
}

impl Upload {
    /// An empty one, with its file.
    fn create(filename: String) -> std::io::Result<(Self, File)> {
        let name = random::<16>().map_err(std::io::Error::other)?;
        let path = std::env::temp_dir().join(format!("upload-{}", to_hex(&name)));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        let upload = Self {
            path,
            filename,
            size: 0,
        };
        Ok((upload, file))
    }
}

impl Drop for Upload {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The body of a request of a program.
#[derive(Clone)]
pub struct Json(Arc<Value>);

/// Runs before the address is looked up. Stops forms that another site sends in the name of the user, and
/// reads the hidden `_method` field, because browsers cannot send PATCH, PUT and DELETE from a form.
///
/// Bodies are read here, before anybody knows who sent them. So a large one is only read where a form has a file and
/// from a browser that we signed in, and only one at a time.
pub async fn prepare(
    State(app): State<Arc<App>>,
    mut request: HttpRequest,
    next: Next,
) -> Response {
    if request.method().is_safe() {
        return next.run(request).await;
    }
    // Programs prove who they are with a header or with what they send, never with a cookie, so it does not
    // matter which site they come from.
    let path = request.uri().path();
    let is_program = path.starts_with("/api/");
    if !is_program && !is_own_site(request.headers()) {
        return (
            StatusCode::FORBIDDEN,
            "This form was sent from another site.",
        )
            .into_response();
    }
    let content_type = request
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if is_program && content_type.starts_with("application/json") {
        let body = std::mem::take(request.body_mut());
        let Ok(bytes) = to_bytes(body, MAX_FORM).await else {
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        };
        // Some programs name the type also when they send nothing.
        if bytes.is_empty() {
            return next.run(request).await;
        }
        let Ok(value) = serde_json::from_slice(&bytes) else {
            return (
                StatusCode::BAD_REQUEST,
                [(CONTENT_TYPE, "application/json; charset=utf-8")],
                r#"{"error":"bad_request","message":"The body is not JSON"}"#,
            )
                .into_response();
        };
        request.extensions_mut().insert(Json(Arc::new(value)));
        return next.run(request).await;
    }
    let is_simple = content_type.starts_with("application/x-www-form-urlencoded");
    let form = if is_simple || content_type.starts_with("multipart/form-data") {
        let length = request.headers().get(CONTENT_LENGTH);
        let length = length.and_then(|value| value.to_str().ok()?.parse::<usize>().ok());
        let is_large = length.is_none_or(|length| length > MAX_FORM);
        let is_allowed = is_large
            && takes_files(request.uri().path())
            && session_of(&app, request.headers()).is_some();
        let limit = if is_allowed { MAX_UPLOAD } else { MAX_FORM };
        let body = std::mem::take(request.body_mut());
        if length.is_some_and(|length| length > limit) {
            skip(body).await;
            return StatusCode::PAYLOAD_TOO_LARGE.into_response();
        }
        let turn = match is_allowed {
            true => app.uploads.clone().acquire_owned().await.ok().map(Arc::new),
            false => None,
        };
        let read = async {
            if is_simple {
                read_simple(body, limit).await
            } else {
                read_multipart(&content_type, body, limit).await
            }
        };
        match tokio::time::timeout(UPLOAD_TIME, read).await {
            Ok(Ok(form)) => Some(Form { turn, ..form }),
            Ok(Err(status)) => return status.into_response(),
            Err(_) => return StatusCode::REQUEST_TIMEOUT.into_response(),
        }
    } else {
        None
    };
    if let Some(form) = form {
        let is_post = request.method() == Method::POST;
        match last(&form.fields, "_method").filter(|_| is_post) {
            Some("patch") => *request.method_mut() = Method::PATCH,
            Some("put") => *request.method_mut() = Method::PUT,
            Some("delete") => *request.method_mut() = Method::DELETE,
            _ => {}
        }
        request.extensions_mut().insert(form);
    }
    next.run(request).await
}

/// The forms with a file: an import, and the picture of a user.
fn takes_files(path: &str) -> bool {
    matches!(
        path.split('/').collect::<Vec<_>>().as_slice(),
        ["", "imports", _, "upload"] | ["", "users", _]
    )
}

/// Reads a body without keeping it, because browsers only look at the answer when they have sent everything.
async fn skip(mut body: Body) {
    let mut size = 0;
    let read = async {
        while let Some(Ok(frame)) =
            std::future::poll_fn(|context| Pin::new(&mut body).poll_frame(context)).await
        {
            size += frame.data_ref().map_or(0, |data| data.len());
            if size > MAX_UPLOAD {
                break;
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(30), read).await;
}

async fn read_simple(body: Body, limit: usize) -> Result<Form, StatusCode> {
    let bytes = to_bytes(body, limit)
        .await
        .map_err(|_| StatusCode::PAYLOAD_TOO_LARGE)?;
    Ok(Form {
        fields: form_urlencoded::parse(&bytes).into_owned().collect(),
        ..Form::default()
    })
}

/// Reads the fields, and writes the files to disk as they arrive.
async fn read_multipart(content_type: &str, body: Body, limit: usize) -> Result<Form, StatusCode> {
    let mut request = HttpRequest::new(body);
    if let Ok(value) = HeaderValue::try_from(content_type) {
        request.headers_mut().insert(CONTENT_TYPE, value);
    }
    DefaultBodyLimit::max(limit).apply(&mut request);
    let bad = |error: axum::extract::multipart::MultipartError| error.status();
    let disk = |error: std::io::Error| {
        eprintln!("an upload could not be saved: {error}");
        StatusCode::INTERNAL_SERVER_ERROR
    };
    let mut multipart = Multipart::from_request(request, &())
        .await
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let mut form = Form::default();
    let mut text_size = 0;
    while let Some(mut field) = multipart.next_field().await.map_err(bad)? {
        let name = field.name().unwrap_or("").to_owned();
        let Some(filename) = field.file_name().map(str::to_owned) else {
            let mut bytes = Vec::new();
            // A pasted CSV file is as long as an uploaded one may be.
            let is_file = name == PASTED_FILE;
            while let Some(chunk) = field.chunk().await.map_err(bad)? {
                let size = if is_file {
                    bytes.len() + chunk.len()
                } else {
                    text_size += chunk.len();
                    text_size
                };
                if size as u64 > if is_file { MAX_FILE } else { MAX_FORM as u64 } {
                    return Err(StatusCode::PAYLOAD_TOO_LARGE);
                }
                bytes.extend_from_slice(&chunk);
            }
            let value = String::from_utf8(bytes).map_err(|_| StatusCode::BAD_REQUEST)?;
            form.fields.push((name, value));
            continue;
        };
        let (mut upload, mut file) = Upload::create(filename).map_err(disk)?;
        while let Some(chunk) = field.chunk().await.map_err(bad)? {
            upload.size += chunk.len() as u64;
            if upload.size > MAX_FILE {
                return Err(StatusCode::PAYLOAD_TOO_LARGE);
            }
            file.write_all(&chunk).map_err(disk)?;
        }
        // Browsers send an empty file without a name when none was chosen.
        if upload.size > 0 || !upload.filename.is_empty() {
            form.files.push((name, Arc::new(upload)));
        }
    }
    Ok(form)
}

/// Browsers say where a request comes from, and pages cannot change that. New ones do it with Sec-Fetch-Site,
/// but only over HTTPS. All of them send Origin with a form.
pub fn is_own_site(headers: &HeaderMap) -> bool {
    let text = |name: HeaderName| headers.get(name).map(|value| value.to_str().unwrap_or(""));
    if let Some(site) = text(HeaderName::from_static("sec-fetch-site")) {
        return matches!(site, "same-origin" | "none");
    }
    match text(ORIGIN) {
        // Not a browser, so there is no signed-in user to abuse.
        None => true,
        Some(origin) => origin
            .split_once("://")
            .is_some_and(|(_, host)| text(HOST) == Some(host)),
    }
}

/// The session in a cookie that we made. It can have ended in the meantime, which only the database knows.
fn session_of(app: &App, headers: &HeaderMap) -> Option<Id> {
    let token = cookie_of(headers, SESSION_COOKIE)?;
    app.secret.verify(Purpose::Session, token)?.parse().ok()
}

/// The household and the id of whoever is signed in, for requests that are not pages.
pub fn signed_in_ids(app: &App, headers: &HeaderMap) -> Result<Option<(Id, Id)>> {
    let Some(session) = session_of(app, headers) else {
        return Ok(None);
    };
    app.db
        .read(|db| Ok(User::find_by_session(db, session)?.map(|user| (user.family_id, user.id))))
}

fn cookie_of<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find_map(|(known, value)| (known == name && !value.is_empty()).then_some(value))
}

/// Runs on a worker thread, because it may use the database.
#[derive(Clone, Copy)]
pub enum Handler {
    /// Everybody can open this.
    Public(fn(&mut Request) -> Result<Response>),
    /// The same, for what checks or makes the hash of a password. That is slow on purpose, so it is done one at a
    /// time. The others wait without a thread, so that pages still open during many sign-ins.
    Password(fn(&mut Request) -> Result<Response>),
    /// Others are sent to the sign-in page, and new users to the first-time setup.
    SignedIn(fn(&mut Request, &Current) -> Result<Response>),
    /// The same, for what may ask another server: for a price, or for a file in a bucket. Only a few are done at a
    /// time, and the others wait without a thread, so that a slow server does not stop the other pages.
    Outside(fn(&mut Request, &Current) -> Result<Response>),
}

/// Who is signed in.
pub struct Current {
    pub session: Id,
    pub user: User,
    pub family: Family,
}

pub struct Request {
    pub app: Arc<App>,
    pub path: String,
    method: Method,
    headers: HeaderMap,
    address: IpAddr,
    /// From the path, the query and the form.
    params: Vec<(String, String)>,
    files: Vec<(String, Arc<Upload>)>,
    flash: Option<Flash>,
    next_flash: Option<Flash>,
    cookies: Vec<HeaderValue>,
    json: Option<Json>,
    _turn: Option<Arc<OwnedSemaphorePermit>>,
}

/// A message that the next page shows.
pub struct Flash {
    pub is_alert: bool,
    pub text: String,
}

pub fn on(filter: MethodFilter, handler: Handler) -> MethodRouter<Arc<App>> {
    axum::routing::on(
        filter,
        move |State(app): State<Arc<App>>,
              ConnectInfo(address): ConnectInfo<SocketAddr>,
              path_params: RawPathParams,
              request: HttpRequest<Body>| async move {
            let (mut parts, _) = request.into_parts();
            let own = |(name, value): (&str, &str)| (name.to_owned(), value.to_owned());
            let mut params: Vec<_> = path_params.iter().map(own).collect();
            let query = parts.uri.query().unwrap_or("");
            params.extend(form_urlencoded::parse(query.as_bytes()).into_owned());
            let form = parts.extensions.remove::<Form>().unwrap_or_default();
            params.extend(form.fields);
            let request = Request {
                app,
                path: parts.uri.path().to_owned(),
                method: parts.method,
                headers: parts.headers,
                address: address.ip(),
                params,
                files: form.files,
                flash: None,
                next_flash: None,
                cookies: Vec::new(),
                json: parts.extensions.remove(),
                _turn: form.turn,
            };
            let turn = match handler {
                Handler::Password(_) => request.app.passwords.clone().acquire_owned().await.ok(),
                Handler::Outside(_) => request.app.outside.clone().acquire_owned().await.ok(),
                Handler::Public(_) | Handler::SignedIn(_) => None,
            };
            tokio::task::spawn_blocking(move || {
                let _turn = turn;
                request.answer(handler)
            })
            .await
            .unwrap_or_else(|_| failed())
        },
    )
}

impl Request {
    fn answer(mut self, handler: Handler) -> Response {
        let secret = &self.app.secret;
        let had_flash = self.cookie(FLASH_COOKIE).is_some();
        self.flash = self
            .cookie(FLASH_COOKIE)
            .and_then(|token| secret.verify(Purpose::Flash, token))
            .map(|text| match text.strip_prefix('!') {
                Some(alert) => Flash::new(true, alert),
                None => Flash::new(false, &text),
            });
        let mut response = self.run(handler).unwrap_or_else(|error| {
            // Without the query, which can contain a token.
            eprintln!("{} {}: {error}", self.method, self.path);
            failed()
        });

        if let Some(flash) = self.next_flash.take() {
            let text = format!("{}{}", if flash.is_alert { "!" } else { "" }, flash.text);
            let token = self.app.secret.sign(Purpose::Flash, &text, None);
            self.set_cookie(FLASH_COOKIE, &token, "");
        } else if had_flash {
            self.set_cookie(FLASH_COOKIE, "", "; Max-Age=0");
        }
        let headers = response.headers_mut();
        for cookie in self.cookies {
            headers.append(SET_COOKIE, cookie);
        }
        for (name, value) in [
            (CACHE_CONTROL, "private, max-age=0, must-revalidate"),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (X_FRAME_OPTIONS, "SAMEORIGIN"),
            (REFERRER_POLICY, "strict-origin-when-cross-origin"),
        ] {
            headers.insert(name, HeaderValue::from_static(value));
        }
        if self.app.config.https {
            let value = HeaderValue::from_static("max-age=63072000");
            headers.insert(STRICT_TRANSPORT_SECURITY, value);
        }
        response
    }

    fn run(&mut self, handler: Handler) -> Result<Response> {
        let handler = match handler {
            Handler::Public(handler) | Handler::Password(handler) => return handler(self),
            Handler::SignedIn(handler) | Handler::Outside(handler) => handler,
        };
        let session = self.signed_cookie(SESSION_COOKIE, Purpose::Session);
        let app = self.app.clone();
        let current = app.db.read(|db| {
            let Some(session) = session else {
                return Ok(None);
            };
            let Some(user) = User::find_by_session(db, session)? else {
                return Ok(None);
            };
            let family = Family::find(db, user.family_id)?;
            Ok(Some(Current {
                session,
                user,
                family,
            }))
        })?;
        match current {
            None if app.db.read(User::any)? => redirect("/sessions/new"),
            None => redirect("/registration/new"),
            // The setup itself needs a few pages. Everything that is not a page still works, such as signing out.
            Some(current)
                if !current.user.onboarded
                    && self.method == Method::GET
                    && !self.path.starts_with("/onboarding")
                    && !self.path.starts_with("/settings") =>
            {
                redirect("/onboarding")
            }
            Some(current) => handler(self, &current),
        }
    }

    /// Whether the address has nothing but the path.
    pub fn is_bare(&self) -> bool {
        self.params.is_empty()
    }

    /// Shows the message on the next page, because this one only leads there.
    pub fn keep_flash(&mut self) {
        self.next_flash = self.flash.take();
    }

    /// A field from the path, the query or the form. The last one counts if there are several, because a
    /// checkbox is sent after a hidden field with its value when it is not checked.
    pub fn param(&self, name: &str) -> Option<&str> {
        last(&self.params, name)
    }

    /// Like `param`, but empty if it is missing.
    pub fn text(&self, name: &str) -> &str {
        self.param(name).unwrap_or("")
    }

    /// What a program sent as JSON.
    pub fn json(&self) -> Option<&Value> {
        self.json.as_ref().map(|json| json.0.as_ref())
    }

    /// A file from a form.
    pub fn file(&self, name: &str) -> Option<&Upload> {
        let found = self.files.iter().find(|(known, _)| known == name);
        found.map(|(_, upload)| upload.as_ref())
    }

    /// A header of the request, if it is text.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name)?.to_str().ok()
    }

    /// All values of a field that can be sent several times.
    pub fn all(&self, name: &str) -> impl Iterator<Item = &str> {
        let matching = self.params.iter().filter(move |(known, _)| known == name);
        matching.map(|(_, value)| value.as_str())
    }

    /// Every field with its name, in the order in which they came.
    pub fn fields(&self) -> impl Iterator<Item = (&str, &str)> {
        let fields = self.params.iter();
        fields.map(|(name, value)| (name.as_str(), value.as_str()))
    }

    /// The part of the page that a link asks for, with the name of a `<turbo-frame>`.
    pub fn frame(&self) -> Option<&str> {
        self.headers.get("turbo-frame")?.to_str().ok()
    }

    /// Scripts that save something in the background do not need a page.
    pub fn wants_json(&self) -> bool {
        let accept = self.headers.get(ACCEPT);
        accept.is_some_and(|value| value.as_bytes().starts_with(b"application/json"))
    }

    /// Turbo asks for changes to the open page when it sends a form.
    pub fn wants_stream(&self) -> bool {
        let accept = self.headers.get(ACCEPT);
        let accept = accept.and_then(|value| value.to_str().ok());
        accept.is_some_and(|value| value.contains("text/vnd.turbo-stream.html"))
    }

    /// The page that a form was sent from, or another one if the browser does not say it.
    pub fn back_or(&self, other: &str) -> String {
        let text = |name| self.headers.get(name).and_then(|value| value.to_str().ok());
        let own = || {
            let (_, address) = text(REFERER)?.split_once("://")?;
            let path = address.strip_prefix(text(HOST)?)?;
            path.starts_with('/').then(|| path.to_owned())
        };
        own().unwrap_or_else(|| other.to_owned())
    }

    /// Where to go after a dialog is done: the page behind it, or another one if the dialog was opened as a page.
    pub fn page_behind_or(&self, other: &str) -> String {
        let back = self.back_or(other);
        let path = back.split(['?', '#']).next().unwrap_or("");
        let is_page = match path.split('/').collect::<Vec<_>>().as_slice() {
            ["", "" | "accounts" | "transactions" | "budgets" | "rules"] => true,
            ["", "categories" | "tags" | "family_merchants"] => true,
            ["", "budgets", month] | ["", "budgets", month, "budget_categories"] => {
                crate::model::budget::month_named(month).is_some()
            }
            ["", "accounts", id] => id.parse::<Id>().is_ok(),
            _ => false,
        };
        if is_page { back } else { other.to_owned() }
    }

    pub fn user_agent(&self) -> Option<&str> {
        self.headers.get(USER_AGENT)?.to_str().ok()
    }

    /// The address of the browser. A proxy in front of us adds it to X-Forwarded-For, at the end.
    pub fn ip(&self) -> String {
        self.client().to_string()
    }

    /// Who counts as one when attempts are counted: an IPv4 address, or the 2^64 IPv6 addresses that one line has.
    pub fn network(&self) -> String {
        match self.client() {
            IpAddr::V4(address) => address.to_string(),
            IpAddr::V6(address) => match address.segments() {
                [a, b, c, d, ..] => format!("{a:x}:{b:x}:{c:x}:{d:x}::/64"),
            },
        }
    }

    fn client(&self) -> IpAddr {
        let is_proxy = |address: &IpAddr| match address {
            IpAddr::V4(address) => address.is_private() || address.is_loopback(),
            IpAddr::V6(address) => address.is_unique_local() || address.is_loopback(),
        };
        let forwarded = self.headers.get("x-forwarded-for");
        let forwarded = forwarded.and_then(|value| value.to_str().ok());
        let client = forwarded
            .filter(|_| is_proxy(&self.address))
            .into_iter()
            .flat_map(|list| list.rsplit(','))
            .map_while(|address| address.trim().parse::<IpAddr>().ok())
            .find(|address| !is_proxy(address));
        client.unwrap_or(self.address)
    }

    /// What the layout of a page needs.
    pub fn page<'a>(&'a self, current: Option<&'a Current>) -> Page<'a> {
        let flash = self.flash.as_ref();
        Page::new(&self.app.assets, &self.path, current, flash)
    }

    /// Shows a message on the page that is written now, instead of the next one.
    pub fn alert_now(&mut self, text: &str) {
        self.flash = Some(Flash::new(true, text));
    }

    pub fn notice(&mut self, text: &str) {
        self.next_flash = Some(Flash::new(false, text));
    }

    pub fn alert(&mut self, text: &str) {
        self.next_flash = Some(Flash::new(true, text));
    }

    pub fn start_session(&mut self, session: Id) {
        let token = self
            .app
            .secret
            .sign(Purpose::Session, &session.to_string(), None);
        let days = format!("; Max-Age={}", SESSION_DAYS * 24 * 60 * 60);
        self.set_cookie(SESSION_COOKIE, &token, &days);
    }

    pub fn end_session(&mut self) {
        self.set_cookie(SESSION_COOKIE, "", "; Max-Age=0");
    }

    /// Remembers who gave the right password and still has to give a two-factor code.
    pub fn start_two_factor(&mut self, user: Id) {
        let ten_minutes = Some(Duration::from_secs(600));
        let token = self
            .app
            .secret
            .sign(Purpose::TwoFactor, &user.to_string(), ten_minutes);
        self.set_cookie(TWO_FACTOR_COOKIE, &token, "");
    }

    pub fn two_factor_user(&self) -> Option<Id> {
        self.signed_cookie(TWO_FACTOR_COOKIE, Purpose::TwoFactor)
    }

    pub fn end_two_factor(&mut self) {
        self.set_cookie(TWO_FACTOR_COOKIE, "", "; Max-Age=0");
    }

    fn signed_cookie(&self, name: &str, purpose: Purpose) -> Option<Id> {
        let value = self.app.secret.verify(purpose, self.cookie(name)?)?;
        value.parse().ok()
    }

    fn cookie(&self, name: &str) -> Option<&str> {
        cookie_of(&self.headers, name)
    }

    /// Scripts cannot read our cookies, and other sites cannot make a browser send them with a form.
    fn set_cookie(&mut self, name: &str, value: &str, lifetime: &str) {
        let secure = if self.app.config.https {
            "; Secure"
        } else {
            ""
        };
        let cookie = format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax{secure}{lifetime}");
        self.cookies.extend(HeaderValue::try_from(cookie));
    }
}

impl Flash {
    fn new(is_alert: bool, text: &str) -> Self {
        let text = text.to_owned();
        Self { is_alert, text }
    }
}

fn last<'a>(params: &'a [(String, String)], name: &str) -> Option<&'a str> {
    let found = params.iter().rev().find(|(known, _)| known == name);
    found.map(|(_, value)| value.as_str())
}

/// Tells the browser to load another page with GET.
pub fn redirect(to: &str) -> Result<Response> {
    Ok((StatusCode::SEE_OTHER, [(LOCATION, to)]).into_response())
}

fn failed() -> Response {
    let text = "Something went wrong. The log of the app says what.";
    (StatusCode::INTERNAL_SERVER_ERROR, text).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(list: &[(&'static str, &'static str)]) -> HeaderMap {
        let own = |(name, value): &(&'static str, &'static str)| {
            let name = HeaderName::from_static(name);
            (name, HeaderValue::from_static(value))
        };
        list.iter().map(own).collect()
    }

    #[test]
    fn forms_from_other_sites_are_refused() {
        let host = ("host", "maybe.test:3000");
        for (allowed, sent) in [
            (true, vec![host]),
            (true, vec![host, ("origin", "http://maybe.test:3000")]),
            (true, vec![host, ("origin", "https://maybe.test:3000")]),
            (false, vec![host, ("origin", "http://maybe.test")]),
            (false, vec![host, ("origin", "http://evil.test")]),
            (false, vec![host, ("origin", "null")]),
            (false, vec![("origin", "http://maybe.test:3000")]),
            (true, vec![host, ("sec-fetch-site", "same-origin")]),
            (true, vec![host, ("sec-fetch-site", "none")]),
            (false, vec![host, ("sec-fetch-site", "cross-site")]),
            (false, vec![host, ("sec-fetch-site", "same-site")]),
        ] {
            assert_eq!(is_own_site(&headers(&sent)), allowed, "{sent:?}");
        }
    }
}
