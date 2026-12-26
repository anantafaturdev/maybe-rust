//! Does the jobs of `model::job`, one at a time, so that a sync and an import never need memory at the same moment.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use serde_json::json;

use super::App;
use super::prices_job;
use crate::clock;
use crate::error::{Error, Result};
use crate::model::account::Account;
use crate::model::family::Family;
use crate::model::job::{self, Job, Schedule};
use crate::model::{rule, sync, syncs};

/// The times of `config/schedule.yml` of the Rails app.
const SCHEDULES: [Schedule; 3] = [
    Schedule {
        kind: "clean_syncs",
        every: 3600,
        offset: 0,
    },
    Schedule {
        kind: "bitcoin_prices",
        every: 3600,
        offset: 0,
    },
    Schedule {
        kind: "etf_prices",
        every: 3600,
        offset: 1800,
    },
];

const RETRY_AFTER: Duration = Duration::from_secs(60);

/// Wakes the worker when there is something new to do.
#[derive(Default)]
pub struct Bell {
    rung: Mutex<bool>,
    ringing: Condvar,
}

impl Bell {
    pub fn ring(&self) {
        *self.rung.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.ringing.notify_one();
    }

    fn wait(&self, at_most: Duration) {
        let rung = self.rung.lock().unwrap_or_else(PoisonError::into_inner);
        let (mut rung, _) = self
            .ringing
            .wait_timeout_while(rung, at_most, |rung| !*rung)
            .unwrap_or_else(PoisonError::into_inner);
        *rung = false;
    }
}

/// Starts the thread that does the jobs. It ends with the program, and whatever it was doing then is done again.
pub fn start(app: Arc<App>) -> Result<()> {
    let resumed = app.db.write(job::resume)?;
    if resumed > 0 {
        println!("unfinished jobs that are done again: {resumed}");
    }
    std::thread::Builder::new()
        .name("jobs".into())
        .spawn(move || {
            loop {
                if let Err(error) = work(&app) {
                    eprintln!("jobs: {error}");
                    std::thread::sleep(RETRY_AFTER);
                }
            }
        })?;
    Ok(())
}

/// Does one job, or waits for one.
fn work(app: &App) -> Result<()> {
    let time = clock::unix(clock::now());
    app.db.write(|db| job::add_due(db, &SCHEDULES, time))?;
    let Some(next) = app.db.write(job::take)? else {
        app.bell.wait(Duration::from_secs(30));
        return Ok(());
    };
    let result = catch_unwind(AssertUnwindSafe(|| run(app, &next)))
        .unwrap_or_else(|_| Err(Error::from("the job crashed")));
    match result {
        Ok(()) => app.db.write(|db| job::done(db, next.id))?,
        Err(error) => {
            // Without the payload, which can contain a link with a token.
            eprintln!("job {} failed: {error}", next.kind);
            let message = error.to_string();
            // Scheduled jobs come again anyway.
            let is_scheduled = SCHEDULES.iter().any(|known| known.kind == next.kind);
            let retry = (!is_scheduled).then_some(RETRY_AFTER);
            app.db.write(|db| job::failed(db, &next, &message, retry))?;
        }
    }
    // The open pages of the household load again.
    if let Some(family) = next.family {
        app.live.changed(family);
    }
    Ok(())
}

fn run(app: &App, next: &Job) -> Result<()> {
    match next.kind.as_str() {
        "sync_account" => sync_account(app, next),
        "sync_family" => sync_family(app, next),
        "clean_syncs" => app.db.write(syncs::clean).map(|_| ()),
        "bitcoin_prices" => prices_job::run(app, "Crypto"),
        "etf_prices" => prices_job::run(app, "Etf"),
        other => Err(format!("there is no job called {other}").into()),
    }
}

fn family_of(app: &App, next: &Job) -> Result<Family> {
    let id = next.family.ok_or("the job has no household")?;
    app.db.read(|db| Family::find(db, id))
}

fn sync_account(app: &App, next: &Job) -> Result<()> {
    let family = family_of(app, next)?;
    let id = next.id_of("account")?;
    if app
        .db
        .read(|db| Account::find(db, family.id, id))?
        .is_none()
    {
        // Deleted in the meantime.
        return Ok(());
    }
    let record = app.db.write(|db| syncs::start(db, "Account", id))?;
    let done = app.db.write(|db| {
        sync::update_and_match(db, id, &family)?;
        syncs::complete(db, record, family.id)
    });
    if let Err(error) = &done {
        app.db
            .write(|db| syncs::fail(db, record, &error.to_string()))?;
    }
    done
}

/// Rules first, then every account on its own so that others can write in between, then the transfers.
fn sync_family(app: &App, next: &Job) -> Result<()> {
    let family = family_of(app, next)?;
    let record = app.db.write(|db| syncs::start(db, "Family", family.id))?;
    let done = app
        .db
        .write(|db| rule::apply_active(db, family.id))
        .and_then(|_| sync::update_family(&app.db, &family));
    app.db.write(|db| match &done {
        Ok(()) => syncs::complete(db, record, family.id),
        Err(error) => syncs::fail(db, record, &error.to_string()),
    })?;
    done
}

impl App {
    /// Adds a job and wakes the worker.
    pub fn later(
        &self,
        kind: &str,
        family: Option<crate::id::Id>,
        dedupe: Option<&str>,
        payload: &serde_json::Value,
    ) -> Result<()> {
        self.db
            .write(|db| job::add(db, kind, family, dedupe, payload))?;
        self.bell.ring();
        Ok(())
    }

    pub fn sync_family_later(&self, family: crate::id::Id) -> Result<()> {
        let key = format!("sync_family {family}");
        self.later("sync_family", Some(family), Some(&key), &json!({}))
    }

    pub fn sync_account_later(&self, family: crate::id::Id, account: crate::id::Id) -> Result<()> {
        let key = format!("sync_account {account}");
        let payload = json!({ "account": account.to_string() });
        self.later("sync_account", Some(family), Some(&key), &payload)
    }
}
