//! Tells about bills the day before they are due, in Telegram and by email.

use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::App;
use super::bills::when;
use crate::clock;
use crate::error::Result;
use crate::mail::BillLine;
use crate::model::bill;
use crate::model::family::{self, Family};
use crate::model::telegram;
use crate::model::user::User;

/// Nobody wants to hear about them at night.
const FIRST_HOUR: i8 = 8;

pub fn run(app: &App) -> Result<()> {
    for id in app.db.read(family::ids)? {
        let family = app.db.read(|db| Family::find(db, id))?;
        if hour(family.timezone.as_deref()) >= FIRST_HOUR {
            remind(app, &family)?;
        }
    }
    Ok(())
}

fn hour(timezone: Option<&str>) -> i8 {
    let zone = timezone.and_then(|name| TimeZone::get(name).ok());
    let now = Timestamp::try_from(clock::now()).unwrap_or(Timestamp::UNIX_EPOCH);
    zone.unwrap_or(TimeZone::UTC).to_datetime(now).hour()
}

fn remind(app: &App, family: &Family) -> Result<()> {
    let today = family.today();
    // What was said is saved together with the message for Telegram, so that neither happens twice.
    let (lines, addresses) = app.db.write(|db| {
        let states = bill::take_reminders(db, family, today)?;
        let lines = states.iter().filter_map(|state| {
            Some(BillLine {
                name: state.bill.name.clone(),
                amount: match state.bill.is_estimate {
                    true => format!("about {}", state.bill.amount()),
                    false => state.bill.amount(),
                },
                when: when(state.due?, today),
            })
        });
        let lines: Vec<_> = lines.collect();
        if lines.is_empty() {
            return Ok((lines, Vec::new()));
        }
        // The bot belongs to whoever runs the app.
        let owner = User::owner(db)?;
        if let Ok(Some(settings)) = &app.config.telegram
            && owner.is_some_and(|owner| owner.family_id == family.id)
        {
            for &chat in &settings.allowed {
                telegram::announce(db, settings.bot, chat, &text(&lines), None)?;
            }
        }
        let people = User::all_in(db, family.id)?.into_iter();
        let admins = people.filter(User::is_admin).map(|user| user.email);
        Ok((lines, admins.collect()))
    })?;
    if lines.is_empty() {
        return Ok(());
    }
    let link = format!("{}/bills", app.config.base_url);
    for address in addresses {
        // The others still get theirs.
        if let Err(error) = app.mailer.bills(&address, &lines, &link) {
            eprintln!("bill reminder: {error}");
        }
    }
    Ok(())
}

fn text(lines: &[BillLine]) -> String {
    let lines = lines.iter();
    let lines =
        lines.map(|line| format!("🔔 {}, {}, is due {}.", line.name, line.amount, line.when));
    lines.collect::<Vec<_>>().join("\n")
}
