//! Settings from the environment, with the names that the Rails app uses where it has the same setting.

use std::env;
use std::path::PathBuf;

use crate::error::{Error, Result};

pub struct Config {
    pub port: u16,
    /// Address of the app without a slash at the end, used in emails and invitations. It is never taken from
    /// a request, because then somebody could have a password reset link sent out that leads to their own site.
    pub base_url: String,
    /// Browsers reach the app over HTTPS, so cookies are never sent without it.
    pub https: bool,
    /// Folder with the stylesheets, scripts and images. Without it the pages work, but look bare.
    pub assets: Option<PathBuf>,
    /// The default of a setting that can be changed in the app.
    pub require_email_confirmation: bool,
    pub sender: String,
    /// Where uploaded files are kept. Next to the database if nothing else is said.
    pub storage: Option<PathBuf>,
    pub smtp: Option<Smtp>,
    /// Where prices come from. Only tests need another address.
    pub bitcoin_url: String,
    pub fund_url: String,
}

#[derive(Clone)]
pub struct Smtp {
    pub host: String,
    pub port: u16,
    pub login: Option<(String, String)>,
    /// Encrypted from the start. Otherwise the connection switches to encryption if the server offers it.
    pub tls: bool,
}

impl Config {
    pub fn from_env() -> Result<Self> {
        let port = number("PORT", 3000)?;
        let https = flag("HTTPS", true)?;
        let domain = text("APP_DOMAIN").unwrap_or_else(|| format!("localhost:{port}"));
        let scheme = if https { "https" } else { "http" };
        let tls = flag("SMTP_TLS_ENABLED", false)?;
        let smtp = match text("SMTP_ADDRESS") {
            Some(host) => Some(Smtp {
                host,
                port: number("SMTP_PORT", if tls { 465 } else { 587 })?,
                login: text("SMTP_USERNAME").zip(text("SMTP_PASSWORD")),
                tls,
            }),
            None => None,
        };
        Ok(Self {
            port,
            base_url: format!("{scheme}://{domain}"),
            https,
            assets: text("ASSETS_DIR").map(PathBuf::from),
            require_email_confirmation: flag("REQUIRE_EMAIL_CONFIRMATION", true)?,
            storage: text("STORAGE_DIR").map(PathBuf::from),
            sender: text("EMAIL_SENDER").unwrap_or_else(|| "sender@maybe.local".into()),
            smtp,
            bitcoin_url: text("BITCOIN_PRICE_URL")
                .unwrap_or_else(|| "https://api.coingecko.com".into()),
            fund_url: text("ETF_PRICE_URL")
                .unwrap_or_else(|| "https://query1.finance.yahoo.com".into()),
        })
    }
}

/// The SQLite file, when the command does not name one.
pub fn database_path() -> Option<PathBuf> {
    text("DATABASE_PATH").map(PathBuf::from)
}

fn text(name: &str) -> Option<String> {
    env::var(name).ok().filter(|value| !value.is_empty())
}

fn number(name: &str, default: u16) -> Result<u16> {
    text(name).map_or(Ok(default), |value| {
        value
            .parse()
            .map_err(|_| Error::Message(format!("{name} must be a number up to 65535")))
    })
}

fn flag(name: &str, default: bool) -> Result<bool> {
    match text(name).as_deref() {
        None => Ok(default),
        Some("true") => Ok(true),
        Some("false") => Ok(false),
        Some(_) => Err(Error::Message(format!("{name} must be true or false"))),
    }
}
