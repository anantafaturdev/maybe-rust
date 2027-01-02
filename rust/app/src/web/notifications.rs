//! Takes the notifications of the Honest card app that the phone sends, adds the payments, and tells about it in
//! Telegram. The phone proves who it is with a token.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use rusqlite::Connection;

use super::App;
use super::request::Request;
use crate::error::Result;
use crate::id::Id;
use crate::model::family::Family;
use crate::model::gmail::{self, shorten};
use crate::model::telegram_tools as tools;
use crate::model::transaction::{self, Changes};
use crate::model::user::User;
use crate::model::{bca, entry, notification, period, telegram};

const LONGEST: usize = 500;

/// The answer tells the phone what happened. After 200 it forgets the notification.
pub fn receive(request: &mut Request) -> Result<Response> {
    let app = request.app.clone();
    let Some(settings) = &app.config.notify else {
        return Ok(StatusCode::NOT_FOUND.into_response());
    };
    // Compared as keyed hashes, so that the time it takes says nothing about the token.
    let is_right = request.bearer().is_some_and(|token| {
        app.secret.fingerprint(token) == app.secret.fingerprint(&settings.token)
    });
    if !is_right {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let title = shorten(request.text("title").trim(), LONGEST);
    let text = shorten(request.text("text").trim(), LONGEST);
    // In milliseconds since 1970, as Android says it.
    let posted = request.text("posted").parse::<i64>().ok();
    let Some((posted, time)) = posted
        .filter(|posted| *posted > 0)
        .and_then(|posted| Some((posted, Timestamp::from_millisecond(posted).ok()?)))
    else {
        return Ok(StatusCode::BAD_REQUEST.into_response());
    };
    // Everything or nothing, together with what is said about it.
    let (answer, changed) = app.db.write(|db| {
        if notification::is_known(db, posted, &title, &text)? {
            return Ok(("known", None));
        }
        let owner = User::owner(db)?.ok_or("nobody has signed up in the app yet")?;
        let family = Family::find(db, owner.family_id)?;
        let Some((name, amount)) = notification::payment(&title, &text) else {
            notification::remember(db, posted, &title, &text, None)?;
            // One about money may need a look. The others are advertising and the like.
            if title.contains("Rp") || text.contains("Rp") {
                let message = format!("Honest, not added:\n{title}\n{text}");
                tell(db, &app, &message, None)?;
            }
            return Ok(("held", None));
        };
        let account = bca::account(db, family.id, &settings.account)?;
        let date = period::day_of(time, family.timezone.as_deref());
        if let Some(found) = notification::recorded(db, account.id, amount, date)? {
            notification::remember(db, posted, &title, &text, Some(found))?;
            return Ok(("matched", None));
        }
        let new = entry::New {
            account: account.id,
            date,
            name: &name,
            amount,
            currency: &account.currency,
        };
        let notes = format!("Imported from Honest: {text}");
        let changes = Changes {
            notes: Some(&notes),
            ..Changes::default()
        };
        let added = transaction::add(db, &family, &new, &changes)?;
        notification::remember(db, posted, &title, &text, Some(added))?;
        gmail::apply_rules(db, family.id)?;
        // What the rules left without a category is for the AI.
        if app.ai.is_some() {
            gmail::categorize_later(db, family.id, &[added])?;
        }
        let message = format!(
            "Added from Honest\n{}",
            tools::describe(db, &family, added)?
        );
        tell(db, &app, &message, Some(added))?;
        Ok(("added", Some(family.id)))
    })?;
    if let Some(family) = changed {
        app.live.changed(family);
    }
    Ok(answer.into_response())
}

/// To everybody who may use the bot, with a button that deletes the transaction.
fn tell(db: &Connection, app: &App, text: &str, entry: Option<Id>) -> Result<()> {
    let Ok(Some(settings)) = &app.config.telegram else {
        return Ok(());
    };
    for &chat in &settings.allowed {
        telegram::announce(db, settings.bot, chat, text, entry)?;
    }
    Ok(())
}
