//! Every quarter of an hour: tells in Telegram when an import stopped working, and when it works again.

use rusqlite::Connection;

use super::App;
use super::ui;
use crate::clock;
use crate::error::Result;
use crate::model::family::Family;
use crate::model::user::User;
use crate::model::{bitcoin, gmail, health, pluang, telegram};

pub const KIND: &str = "import_check";
const HOUR: i64 = 3600;
const DAY: i64 = 24 * HOUR;
/// Enough to see what is wrong.
const LONGEST_REASON: usize = 300;

/// An import, and how long it can go without working.
pub struct Import {
    pub name: &'static str,
    label: &'static str,
    stale_after: i64,
    failing_after: Option<i64>,
    /// What is said if no run told why.
    silent: &'static str,
}

/// Every quarter of an hour.
pub const GMAIL: Import = Import {
    name: "gmail",
    label: "The Gmail import",
    stale_after: HOUR,
    failing_after: None,
    silent: "It has not run.",
};
/// Twice a day.
pub const BCA: Import = Import {
    name: "bca",
    label: "The BCA import",
    stale_after: DAY + HOUR,
    failing_after: None,
    silent: "No statement has arrived.",
};
/// Once a week, and the next day after a problem.
const WALLETS: Import = Import {
    name: "wallets",
    label: "The Bitcoin wallet check",
    stale_after: 9 * DAY,
    failing_after: Some(2 * DAY),
    silent: "It has not run.",
};
/// Once a day.
const PLUANG: Import = Import {
    name: "pluang",
    label: "The Pluang check",
    stale_after: 2 * DAY + HOUR,
    failing_after: None,
    silent: "It has not run.",
};

pub fn now() -> i64 {
    i64::try_from(clock::unix(clock::now())).unwrap_or(i64::MAX)
}

/// To everybody who may use the bot. Without a bot there is nobody to tell.
pub fn tell(db: &Connection, app: &App, text: &str) -> Result<()> {
    let Ok(Some(settings)) = &app.config.telegram else {
        return Ok(());
    };
    for &chat in &settings.allowed {
        telegram::announce(db, settings.bot, chat, text, None)?;
    }
    Ok(())
}

pub fn run(app: &App) -> Result<()> {
    if !matches!(app.config.telegram, Ok(Some(_))) {
        return Ok(());
    }
    app.db.write(|db| {
        // The bot and the imports that the settings name belong to whoever signed up first.
        let Some(owner) = User::owner(db)? else {
            return Ok(());
        };
        let family = Family::find(db, owner.family_id)?;
        let now = now();
        let has_gmail = app.config.gmail.as_ref();
        let has_gmail = has_gmail.is_some_and(|gmail| gmail.import_after.is_some());
        // These two note how every run ended.
        for (import, is_set_up) in [
            (&GMAIL, has_gmail),
            (&BCA, app.config.bca.import_after.is_ok()),
        ] {
            match is_set_up {
                true => health::watch(db, import.name, now)?,
                false => health::forget(db, import.name)?,
            }
        }

        let mut wallets = Vec::new();
        for (of, account) in bitcoin::accounts(db)? {
            if of == family.id {
                wallets.extend(bitcoin::wallets(db, account)?);
            }
        }
        if wallets.is_empty() {
            health::forget(db, WALLETS.name)?;
        } else {
            let oldest = wallets.iter().filter_map(|wallet| wallet.read_at).min();
            let problem = wallets.iter().find_map(|wallet| wallet.problem.as_deref());
            health::note(db, WALLETS.name, oldest, problem, now)?;
        }

        // A sign-out is told about by itself.
        match pluang::connection(db, family.id)?.filter(|link| !link.is_signed_out) {
            Some(link) => {
                let problem = link.problem.as_deref();
                health::note(db, PLUANG.name, link.read_at, problem, now)?;
            }
            None => health::forget(db, PLUANG.name)?,
        }

        for import in [&GMAIL, &BCA, &WALLETS, &PLUANG] {
            judge(db, app, &family, import, now)?;
        }
        Ok(())
    })
}

/// Says once that an import is broken, and once that it works again.
fn judge(db: &Connection, app: &App, family: &Family, import: &Import, now: i64) -> Result<()> {
    let Some(state) = health::state(db, import.name)? else {
        return Ok(());
    };
    let is_broken = state.is_broken(now, import.stale_after, import.failing_after);
    if is_broken && !state.is_told {
        let since = ui::moment(state.worked_at, family.timezone.as_deref()).unwrap_or_default();
        let reason = match &state.problem {
            Some(problem) => format!("Reason: {}", gmail::shorten(problem, LONGEST_REASON)),
            None => import.silent.to_owned(),
        };
        let label = import.label;
        tell(
            db,
            app,
            &format!("⚠️ {label} has not worked since {since}.\n{reason}"),
        )?;
        health::set_told(db, import.name, true)?;
    } else if !is_broken && state.is_told && state.problem.is_none() {
        tell(db, app, &format!("✅ {} works again.", import.label))?;
        health::set_told(db, import.name, false)?;
    }
    Ok(())
}
