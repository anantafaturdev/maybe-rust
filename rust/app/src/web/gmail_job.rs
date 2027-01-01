//! Every 15 minutes: reads the new emails about payments and adds their transactions.

use std::collections::{BTreeMap, HashSet};
use std::fs;

use jiff::Timestamp;

use super::{App, health_job};
use crate::clock;
use crate::config::Gmail;
use crate::error::{Error, Result};
use crate::id::Id;
use crate::imap::Mailbox;
use crate::model::family::Family;
use crate::model::gmail::{self, Mail, Payment, Rules};
use crate::model::health;
use crate::money::Amount;

/// What the emails of one run added.
#[derive(Default)]
struct Added {
    households: HashSet<Id>,
    accounts: HashSet<(Id, Id)>,
    /// Each with its household.
    entries: Vec<(Id, Id)>,
    count: usize,
}

struct Run<'a> {
    app: &'a App,
    settings: &'a Gmail,
    rules: Rules,
    mailbox: Mailbox,
    added: Added,
}

pub fn run(app: &App) -> Result<()> {
    let done = import(app);
    let now = health_job::now();
    let problem = done.as_ref().err().map(ToString::to_string);
    let worked_at = problem.is_none().then_some(now);
    let name = health_job::GMAIL.name;
    app.db
        .write(|db| health::note(db, name, worked_at, problem.as_deref(), now))?;
    done
}

fn import(app: &App) -> Result<()> {
    let Some(settings) = &app.config.gmail else {
        return Ok(());
    };
    let Some(after) = settings.import_after else {
        // Without it, payments that were typed in by hand would be added again.
        eprintln!("Gmail import: GMAIL_IMPORT_AFTER is not set, so nothing is imported");
        return Ok(());
    };
    let path = &app.gmail_rules;
    let text = fs::read_to_string(path).map_err(|error| Error::from(error).at(path.display()))?;
    let rules = Rules::parse(&text)?;
    let usual = app
        .db
        .read(|db| gmail::account_named(db, &rules.account))?
        .ok_or("there must be exactly one active account with the name in the Gmail rules")?;

    let mut mailbox = Mailbox::open(&settings.host, settings.port, settings.tls)?;
    mailbox.sign_in(&settings.address, &settings.password)?;
    mailbox.open_inbox()?;
    let mut run = Run {
        app,
        settings,
        rules,
        mailbox,
        added: Added::default(),
    };
    let done = run.all(after, usual);
    let Run { mailbox, added, .. } = run;
    mailbox.sign_out();
    // Also what was added before something failed needs its rules and balances.
    finish(app, &added)?;
    done
}

/// What is said about a payment that was not added.
fn missing(mail: &Mail, why: &str) -> String {
    let subject = gmail::shorten(&mail.subject, 100);
    let day = mail
        .sent
        .map(|(_, day)| format!(" of {}", day.strftime("%-d %b")));
    let day = day.unwrap_or_default();
    format!(
        "⚠️ The email \"{subject}\"{day} {why}, so no transaction was added. Please add it yourself."
    )
}

/// `OR FROM "a" FROM "b"` for any number of senders.
fn from_any(senders: &[String]) -> String {
    let mut text = String::new();
    for (place, sender) in senders.iter().enumerate() {
        if place + 1 < senders.len() {
            text.push_str("OR ");
        }
        text.push_str(&format!("FROM \"{sender}\" "));
    }
    text.trim_end().to_owned()
}

impl Run<'_> {
    fn all(&mut self, after: Timestamp, usual: (Id, Id)) -> Result<()> {
        let now = Timestamp::from_second(
            i64::try_from(clock::unix(clock::now())).map_err(|_| "the clock is wrong")?,
        )
        .map_err(|_| "the clock is wrong")?;
        let back = jiff::SignedDuration::from_hours(24 * i64::from(self.settings.lookback_days));
        let since = now.checked_sub(back).map_err(|_| "the clock is wrong")?;
        let since = jiff::tz::TimeZone::UTC.to_datetime(since);
        let criteria = format!(
            "SINCE {} {}",
            since.strftime("%d-%b-%Y"),
            from_any(&self.rules.senders)
        );
        let mut problem = None;
        for number in self.mailbox.search(&criteria)? {
            // The email itself can be large, and most of those of the last days were here before.
            let identity = self.mailbox.fetch_identity(number)?;
            if let Some(id) = identity.as_deref().and_then(gmail::message_id)
                && self.app.db.read(|db| gmail::is_known(db, &id))?
            {
                continue;
            }
            let Some(raw) = self.mailbox.fetch(number)? else {
                continue;
            };
            // One email that cannot be handled does not hold up the others.
            let handled = Mail::read(&raw).and_then(|mail| {
                if mail.sent.is_some_and(|(sent, _)| sent >= after) {
                    self.one(&mail, usual)?;
                }
                Ok(())
            });
            if let Err(error) = handled {
                eprintln!("Gmail import: an email was not handled: {error}");
                problem = Some(error);
            }
        }
        problem.map_or(Ok(()), Err)
    }

    fn one(&mut self, mail: &Mail, usual: (Id, Id)) -> Result<()> {
        if self
            .app
            .db
            .read(|db| gmail::is_known(db, &mail.message_id))?
        {
            return Ok(());
        }
        let found = self.rules.rule_for(&mail.subject).and_then(|rule| {
            match &rule.interest {
                Some(_) => rule.maturity(mail).map(|(p, deposit)| (p, Some(deposit))),
                None => rule.payment(mail).map(|p| (p, None)),
            }
            .map(|(payment, deposit)| (rule, payment, deposit))
        });
        let Some((rule, mut payment, deposit)) = found else {
            // Most emails that no rule takes are about something else. One that a rule does take is a payment.
            let rule = self.rules.rule_for(&mail.subject);
            let warning = rule
                .is_some_and(|rule| rule.is_wanted(mail))
                .then(|| missing(mail, "could not be read"));
            return self.note(mail, "skipped_unparsed", None, &BTreeMap::new(), warning);
        };
        let (family, account) = match &payment.account {
            Some(name) => match self.app.db.read(|db| gmail::account_named(db, name))? {
                Some(found) => found,
                // Not noted, so that it is tried again when the account is there.
                None => return Err("the account that a Gmail rule names is not there".into()),
            },
            None => usual,
        };
        let mut more = BTreeMap::new();
        if let Some(deposit) = deposit {
            let Some(search) = rule.interest.as_ref().map(|i| i.search.clone()) else {
                return Ok(());
            };
            let criteria = format!("{} SUBJECT \"{search}\"", from_any(&self.rules.senders));
            // The newest email about opening this deposit, from before the payout.
            let mut put_in: Option<(Timestamp, Amount)> = None;
            for number in self.mailbox.search(&criteria)? {
                let Some(raw) = self.mailbox.fetch(number)? else {
                    continue;
                };
                let opening = Mail::read(&raw)?;
                let Some((sent, _)) = opening.sent else {
                    continue;
                };
                let is_before = mail.sent.is_some_and(|(paid, _)| sent < paid);
                if let Some(principal) = rule.principal(&opening, &deposit)
                    && is_before
                    && put_in.is_none_or(|(known, _)| sent > known)
                {
                    put_in = Some((sent, principal));
                }
            }
            let interest = put_in
                .map(|(_, principal)| (principal, payment.amount - principal))
                .filter(|(_, interest)| *interest > Amount::ZERO);
            let Some((principal, interest)) = interest else {
                eprintln!("Gmail import: the opening of a deposit is missing, so it needs a look");
                let why = "pays out a deposit, but the email about opening it was not found";
                let warning = Some(missing(mail, why));
                return self.note(mail, "needs_review", Some(&payment), &more, warning);
            };
            more.insert("maturity_amount", payment.amount.to_string());
            more.insert("principal", principal.to_string());
            more.insert("interest", interest.to_string());
            // The money that was put in is still in the account, so only the interest comes in.
            payment.amount = -interest;
        }
        if self.settings.is_dry_run {
            println!(
                "Gmail import, dry run: would add a {} payment of {} on {:?}",
                payment.source, payment.amount, payment.date
            );
            return Ok(());
        }
        let household = self.app.db.read(|db| Family::find(db, family))?;
        let entry = self
            .app
            .db
            .write(|db| gmail::add(db, &household, account, mail, &payment, &more))?;
        self.added.entries.push((family, entry));
        self.added.households.insert(family);
        self.added.accounts.insert((family, account));
        self.added.count += 1;
        Ok(())
    }

    /// Notes an email that adds nothing, and says so if something is missing now, unless this is a dry run.
    fn note(
        &self,
        mail: &Mail,
        status: &str,
        payment: Option<&Payment>,
        more: &BTreeMap<&str, String>,
        warning: Option<String>,
    ) -> Result<()> {
        if self.settings.is_dry_run {
            return Ok(());
        }
        // Together, so that it is said exactly once.
        self.app.db.write(|db| {
            gmail::record(db, mail, status, None, payment, more)?;
            match &warning {
                Some(text) => health_job::tell(db, self.app, text),
                None => Ok(()),
            }
        })
    }
}

/// The rules of the household run, the balances are calculated again, and open pages load again.
fn finish(app: &App, added: &Added) -> Result<()> {
    for &family in &added.households {
        app.db.write(|db| gmail::apply_rules(db, family))?;
        // What the rules left without a category is for the AI.
        if app.ai.is_some() {
            let added = added.entries.iter().filter(|(of, _)| *of == family);
            let entries: Vec<Id> = added.map(|(_, entry)| *entry).collect();
            app.db
                .write(|db| gmail::categorize_later(db, family, &entries))?;
        }
    }
    for &(family, account) in &added.accounts {
        app.sync_account_later(family, account)?;
    }
    for &family in &added.households {
        app.live.changed(family);
    }
    if added.count > 0 {
        println!("Gmail import: added {} transaction(s)", added.count);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_number_of_senders() {
        let senders =
            |names: &[&str]| from_any(&names.iter().map(|n| (*n).to_owned()).collect::<Vec<_>>());
        assert_eq!(senders(&["a"]), "FROM \"a\"");
        assert_eq!(senders(&["a", "b"]), "OR FROM \"a\" FROM \"b\"");
        assert_eq!(
            senders(&["a", "b", "c"]),
            "OR FROM \"a\" OR FROM \"b\" FROM \"c\""
        );
    }
}
