//! Talks to the Bot API of Telegram.
//!
//! The token is in the address of every request, so nothing of a failed request is passed on except its status.

use std::fmt;
use std::io::Read;
use std::time::Duration;

use serde_json::{Value, json};

use crate::config;
use crate::http;

/// Far more than `BATCH` updates.
const MAX_ANSWER: u64 = 4 * 1024 * 1024;
const BATCH: u32 = 20;
const AT_MOST: Duration = Duration::from_secs(20);

#[derive(Debug)]
pub struct Failure {
    /// None if there was no answer at all.
    status: Option<u16>,
    /// Telegram asked to wait this long.
    pub pause: Option<Duration>,
}

impl Failure {
    /// Whether the same request would be refused again: the chat is gone, or the bot was blocked.
    pub fn is_final(&self) -> bool {
        matches!(self.status, Some(400 | 403))
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.status {
            None => f.write_str("Telegram could not be reached"),
            Some(401 | 404) => f.write_str("Telegram does not know the token"),
            Some(409) => f.write_str("another program reads the messages of this bot"),
            Some(status) => write!(f, "Telegram refused with status {status}"),
        }
    }
}

/// Asks for what is new, and waits up to `wait` seconds for it. Without `from`, begins with the oldest that no request
/// has confirmed yet.
pub fn updates(
    settings: &config::Telegram,
    from: Option<i64>,
    wait: u32,
) -> Result<Vec<Value>, Failure> {
    let mut body = json!({
        "timeout": wait, "limit": BATCH, "allowed_updates": ["message", "callback_query"]
    });
    if let (Some(from), Some(object)) = (from, body.as_object_mut()) {
        object.insert("offset".into(), from.into());
    }
    let at_most = AT_MOST + Duration::from_secs(wait.into());
    match send(settings, "getUpdates", &body, at_most)? {
        Value::Array(updates) => Ok(updates),
        _ => Err(Failure {
            status: None,
            pause: None,
        }),
    }
}

pub fn call(settings: &config::Telegram, method: &str, body: &Value) -> Result<(), Failure> {
    send(settings, method, body, AT_MOST).map(|_| ())
}

fn send(
    settings: &config::Telegram,
    method: &str,
    body: &Value,
    at_most: Duration,
) -> Result<Value, Failure> {
    let failed = |status, pause| Failure { status, pause };
    let base = settings.base_url.trim_end_matches('/');
    let response = http::client(at_most)
        .build()
        .new_agent()
        .post(format!("{base}/bot{}/{method}", settings.token))
        .header("Content-Type", "application/json")
        .send(body.to_string())
        .map_err(|_| failed(None, None))?;
    let status = response.status().as_u16();
    let mut text = String::new();
    let read = response
        .into_body()
        .into_reader()
        .take(MAX_ANSWER)
        .read_to_string(&mut text);
    let mut answer: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if status != 200 {
        let pause = answer
            .pointer("/parameters/retry_after")
            .and_then(Value::as_u64);
        // An hour at most, whatever it says.
        let pause = pause.map(|seconds| Duration::from_secs(seconds.min(3600)));
        return Err(failed(Some(status), pause));
    }
    match answer.get_mut("result") {
        Some(result) if read.is_ok() => Ok(result.take()),
        _ => Err(failed(None, None)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failure_does_not_show_the_token() {
        // Nothing listens on the first, and the second is not even an address.
        for base_url in ["http://127.0.0.1:1", "no address"] {
            let settings = config::Telegram {
                token: "12:secret".into(),
                bot: 12,
                allowed: vec![1],
                base_url: base_url.into(),
            };
            let failure = updates(&settings, None, 0).unwrap_err();
            assert_eq!(failure.to_string(), "Telegram could not be reached");
            assert!(!format!("{failure:?}").contains("secret"));
        }
    }
}
