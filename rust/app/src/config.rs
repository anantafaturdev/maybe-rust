//! Settings from the environment, with the names that the Rails app uses where it has the same setting.

use std::env;
use std::path::PathBuf;

use jiff::Timestamp;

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
    /// Uploaded files go here instead of the folder, if set.
    pub bucket: Option<Bucket>,
    pub smtp: Option<Smtp>,
    /// Emails about payments are read if this is set.
    pub gmail: Option<Gmail>,
    /// Bank connections in the US and Canada, and in the EU. Each is only there with its keys.
    pub plaid: Option<Plaid>,
    pub plaid_eu: Option<Plaid>,
    /// The chat, categories and merchants are only there with a key.
    pub ai: Option<Ai>,
    /// Where prices come from. Only tests need another address.
    pub bitcoin_url: String,
    pub fund_url: String,
}

/// The keys of a Plaid account, with the names that the Rails app uses.
#[derive(Clone)]
pub struct Plaid {
    pub client_id: String,
    pub secret: String,
    /// Such as `https://sandbox.plaid.com`.
    pub url: String,
}

/// An OpenAI-compatible service, with the names that the Rails app uses.
#[derive(Clone)]
pub struct Ai {
    pub token: String,
    pub base_url: String,
    /// For the chat.
    pub model: String,
    /// For categories and merchants.
    pub fast_model: String,
}

/// The mailbox that payments are read from, with the names that the Rails app uses.
pub struct Gmail {
    pub address: String,
    /// An app password of Google.
    pub password: String,
    /// Only log what would be added. On unless GMAIL_DRY_RUN is `false`.
    pub is_dry_run: bool,
    /// Older emails are left alone. Nothing is imported without it.
    pub import_after: Option<Timestamp>,
    pub lookback_days: u16,
    /// The file of rules. Next to the database if nothing else is said.
    pub rules: Option<PathBuf>,
    pub host: String,
    pub port: u16,
    pub tls: bool,
}

/// A bucket of S3, R2 or a server that speaks like them.
#[derive(Clone)]
pub struct Bucket {
    /// `amazon` or `cloudflare`, the names in `config/storage.yml` of the Rails app.
    pub service: String,
    /// Such as `https://s3.us-east-1.amazonaws.com`.
    pub endpoint: String,
    pub region: String,
    pub name: String,
    pub access_key: String,
    pub secret_key: String,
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
        let gmail = match text("GMAIL_ADDRESS").zip(text("GMAIL_APP_PASSWORD")) {
            Some((address, password)) => {
                let after = text("GMAIL_IMPORT_AFTER").map(|value| value.parse::<Timestamp>());
                Some(Gmail {
                    address,
                    password,
                    is_dry_run: text("GMAIL_DRY_RUN").as_deref() != Some("false"),
                    import_after: after.transpose().map_err(|_| {
                        Error::from("GMAIL_IMPORT_AFTER must be like 2026-12-15T00:00:00+07:00")
                    })?,
                    lookback_days: number("GMAIL_LOOKBACK_DAYS", 2)?,
                    rules: text("GMAIL_RULES").map(PathBuf::from),
                    host: text("GMAIL_IMAP_ADDRESS").unwrap_or_else(|| "imap.gmail.com".into()),
                    port: number("GMAIL_IMAP_PORT", 993)?,
                    tls: flag("GMAIL_IMAP_TLS", true)?,
                })
            }
            None => None,
        };
        let environment = text("PLAID_ENV").unwrap_or_else(|| "sandbox".into());
        if !["sandbox", "development", "production"].contains(&environment.as_str()) {
            return Err("PLAID_ENV must be sandbox, development or production".into());
        }
        // Only tests need another address.
        let url = text("PLAID_URL").unwrap_or_else(|| format!("https://{environment}.plaid.com"));
        let plaid = |client_id, secret| {
            let (client_id, secret) = text(client_id).zip(text(secret))?;
            Some(Plaid {
                client_id,
                secret,
                url: url.clone(),
            })
        };
        let (plaid, plaid_eu) = (
            plaid("PLAID_CLIENT_ID", "PLAID_SECRET"),
            plaid("PLAID_EU_CLIENT_ID", "PLAID_EU_SECRET"),
        );
        let ai = text("OPENAI_ACCESS_TOKEN").map(|token| Ai {
            token,
            base_url: text("OPENAI_BASE_URL").unwrap_or_else(|| "https://api.openai.com".into()),
            model: text("OPENAI_MODEL").unwrap_or_else(|| "gpt-4.1".into()),
            fast_model: text("OPENAI_FAST_MODEL").unwrap_or_else(|| "gpt-4.1-mini".into()),
        });
        Ok(Self {
            plaid,
            plaid_eu,
            ai,
            bucket: bucket()?,
            gmail,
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

/// Where ACTIVE_STORAGE_SERVICE says that files go, with the names of the Rails app.
fn bucket() -> Result<Option<Bucket>> {
    let required =
        |name: &str| text(name).ok_or_else(|| Error::Message(format!("{name} must be set")));
    let service = text("ACTIVE_STORAGE_SERVICE").unwrap_or_else(|| "local".into());
    let bucket = match service.as_str() {
        "local" => return Ok(None),
        "amazon" => {
            let region = text("S3_REGION").unwrap_or_else(|| "us-east-1".into());
            Bucket {
                endpoint: text("S3_ENDPOINT")
                    .unwrap_or_else(|| format!("https://s3.{region}.amazonaws.com")),
                region,
                name: required("S3_BUCKET")?,
                access_key: required("S3_ACCESS_KEY_ID")?,
                secret_key: required("S3_SECRET_ACCESS_KEY")?,
                service,
            }
        }
        "cloudflare" => Bucket {
            endpoint: match text("S3_ENDPOINT") {
                Some(endpoint) => endpoint,
                None => format!(
                    "https://{}.r2.cloudflarestorage.com",
                    required("CLOUDFLARE_ACCOUNT_ID")?
                ),
            },
            region: "auto".into(),
            name: required("CLOUDFLARE_BUCKET")?,
            access_key: required("CLOUDFLARE_ACCESS_KEY_ID")?,
            secret_key: required("CLOUDFLARE_SECRET_ACCESS_KEY")?,
            service,
        },
        _ => return Err("ACTIVE_STORAGE_SERVICE must be local, amazon or cloudflare".into()),
    };
    // Without encryption, the files could be read and changed on the way.
    let is_local = bucket.endpoint.starts_with("http://127.0.0.1:");
    if !bucket.endpoint.starts_with("https://") && !is_local {
        return Err("S3_ENDPOINT must start with https://".into());
    }
    Ok(Some(bucket))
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
