//! Settings from the environment, with the names that the Rails app uses where it has the same setting.

use std::env;
use std::path::PathBuf;

use jiff::Timestamp;
use jiff::civil::Date;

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
    /// Emails about payments are read if this is set.
    pub gmail: Option<Gmail>,
    pub bca: Bca,
    /// Notifications from the phone are taken with this.
    pub notify: Option<Notify>,
    /// The chat, categories and merchants are only there with a key.
    pub ai: Option<Ai>,
    /// The bot that takes expenses. An error if its settings are wrong, which must not stop the app.
    pub telegram: Result<Option<Telegram>>,
    /// Where prices come from. Only tests need another address.
    pub bitcoin_url: String,
    pub fund_url: String,
    /// The block explorer that knows what Bitcoin wallets hold.
    pub explorer_url: String,
    /// The MCP server of Pluang.
    pub pluang_url: String,
    /// An account at the exchange OKX is read with this key.
    pub okx: Option<Okx>,
}

/// Without `Debug`, so that the key cannot end up in a message by accident.
pub struct Okx {
    pub key: String,
    pub secret: String,
    pub passphrase: String,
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
    /// Asked once when one of the others fails.
    pub fallback: Option<Fallback>,
}

/// A fallback model, at the same service unless it has its own.
#[derive(Clone)]
pub struct Fallback {
    pub token: String,
    pub base_url: String,
    pub model: String,
}

/// Without `Debug`, so that the token cannot end up in a message by accident.
pub struct Telegram {
    pub token: String,
    /// The number of the bot, which is the part of the token that is not secret.
    pub bot: i64,
    /// The people who may write to the bot.
    pub allowed: Vec<i64>,
    /// Only tests need another address.
    pub base_url: String,
}

impl Telegram {
    /// None unless there is a token and somebody who may use it. No message repeats the token.
    fn new(token: Option<String>, allowed: Option<&str>, base_url: String) -> Result<Option<Self>> {
        let Some((token, allowed)) = token.zip(allowed) else {
            return Ok(None);
        };
        let bot = token
            .split_once(':')
            .filter(|(_, secret)| {
                let is_known = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
                !secret.is_empty() && secret.bytes().all(is_known)
            })
            .and_then(|(bot, _)| bot.parse().ok())
            .ok_or("TELEGRAM_BOT_TOKEN does not look like a token from @BotFather")?;
        let allowed = allowed
            .split(',')
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(|id| id.parse().ok().filter(|id| *id > 0))
            .collect::<Option<Vec<i64>>>()
            .ok_or("TELEGRAM_ALLOWED_IDS must be numbers with commas between them")?;
        Ok((!allowed.is_empty()).then_some(Self {
            token,
            bot,
            allowed,
            base_url,
        }))
    }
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

/// What to do with the bank statements that the program in `rust/bca` leaves next to the database.
pub struct Bca {
    /// The name of the account that they are about.
    pub account: String,
    /// Rows from before this day are left alone. If it is missing or wrong, what to say about that once a statement is
    /// there. It must not stop the app.
    pub import_after: Result<Date>,
    /// Only report what would be added. On unless BCA_DRY_RUN is `false`.
    pub is_dry_run: bool,
}

impl Bca {
    fn new(account: Option<String>, after: Option<&str>, dry_run: Option<&str>) -> Self {
        Self {
            account: account.unwrap_or_else(|| "BCA".into()),
            import_after: after
                .and_then(|day| day.parse().ok())
                .ok_or_else(|| "BCA_IMPORT_AFTER must be a day like 2026-12-15".into()),
            is_dry_run: dry_run != Some("false"),
        }
    }
}

/// Without `Debug`, so that the token cannot end up in a message by accident.
pub struct Notify {
    /// The phone sends this. It is long enough that nobody can guess it.
    pub token: String,
    /// The name of the account of the card.
    pub account: String,
}

impl Notify {
    fn new(token: Option<String>, account: Option<String>) -> Option<Self> {
        let token = token?;
        if token.len() < 32 {
            eprintln!("NOTIFY_TOKEN is shorter than 32 characters, so notifications are not taken");
            return None;
        }
        Some(Self {
            token,
            account: account.unwrap_or_else(|| "CC Honest".into()),
        })
    }
}

#[derive(Clone)]
pub struct Smtp {
    pub host: String,
    pub port: u16,
    pub login: Option<(String, String)>,
    /// Encrypted from the start. Otherwise the connection switches to encryption if the server offers it, and has to
    /// before a login is sent.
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
        let ai = text("OPENAI_ACCESS_TOKEN").map(|token| {
            let base_url =
                text("OPENAI_BASE_URL").unwrap_or_else(|| "https://api.openai.com".into());
            let fallback = text("OPENAI_FALLBACK_MODEL").map(|model| Fallback {
                token: text("OPENAI_FALLBACK_ACCESS_TOKEN").unwrap_or_else(|| token.clone()),
                base_url: text("OPENAI_FALLBACK_BASE_URL").unwrap_or_else(|| base_url.clone()),
                model,
            });
            Ai {
                token,
                base_url,
                model: text("OPENAI_MODEL").unwrap_or_else(|| "gpt-4.1".into()),
                fast_model: text("OPENAI_FAST_MODEL").unwrap_or_else(|| "gpt-4.1-mini".into()),
                fallback,
            }
        });
        Ok(Self {
            ai,
            telegram: Telegram::new(
                text("TELEGRAM_BOT_TOKEN"),
                text("TELEGRAM_ALLOWED_IDS").as_deref(),
                text("TELEGRAM_API_URL").unwrap_or_else(|| "https://api.telegram.org".into()),
            ),
            gmail,
            bca: Bca::new(
                text("BCA_ACCOUNT"),
                text("BCA_IMPORT_AFTER").as_deref(),
                text("BCA_DRY_RUN").as_deref(),
            ),
            notify: Notify::new(text("NOTIFY_TOKEN"), text("NOTIFY_ACCOUNT")),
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
            explorer_url: text("BITCOIN_EXPLORER_URL")
                .unwrap_or_else(|| "https://mempool.space".into())
                .trim_end_matches('/')
                .to_owned(),
            pluang_url: text("PLUANG_MCP_URL")
                .unwrap_or_else(|| "https://mcp.pluang.com".into())
                .trim_end_matches('/')
                .to_owned(),
            okx: text("OKX_API_KEY")
                .zip(text("OKX_SECRET_KEY"))
                .zip(text("OKX_PASSPHRASE"))
                .map(|((key, secret), passphrase)| Okx {
                    key,
                    secret,
                    passphrase,
                    url: text("OKX_API_URL").unwrap_or_else(|| "https://openapi.okx.com".into()),
                }),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bot_is_off_unless_its_settings_are_right() {
        let bot = |token: &str, allowed: &str| {
            let some = |text: &str| Some(text.to_owned()).filter(|text| !text.is_empty());
            Telegram::new(some(token), some(allowed).as_deref(), String::new())
        };
        let right = bot("12:se-cr_et", "5, 6,").ok().flatten().unwrap();
        assert_eq!((right.bot, right.allowed), (12, vec![5, 6]));
        for (token, allowed) in [("", "5"), ("12:secret", ""), ("12:secret", " , ")] {
            assert!(bot(token, allowed).is_ok_and(|bot| bot.is_none()));
        }
        // A group has a negative number.
        for (token, allowed) in [
            ("secret", "5"),
            ("12:sec/ret", "5"),
            ("12:", "5"),
            ("12:secret", "5,Ada"),
            ("12:secret", "-5"),
        ] {
            let error = bot(token, allowed).err().unwrap().to_string();
            assert!(!error.contains("sec"), "{error}");
        }
    }
}
