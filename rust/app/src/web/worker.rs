//! Does the jobs of `model::job`, one at a time, so that a sync and an import never need memory at the same moment.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

use rusqlite::Connection;
use serde_json::json;

use super::App;
use super::chat_job;
use super::enrich_job;
use super::exports;
use super::gmail_job;
use super::prices_job;
use crate::clock;
use crate::error::{Error, Result};
use crate::model::account::Account;
use crate::model::enrich::Subject;
use crate::model::export;
use crate::model::family::Family;
use crate::model::import::{self, Import};
use crate::model::job::{self, Job, Schedule};
use crate::model::{rule, sync, syncs};

/// The times of `config/schedule.yml` of the Rails app.
const SCHEDULES: [Schedule; 4] = [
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
    // Every 15 minutes. Does nothing without a mailbox.
    Schedule {
        kind: "gmail_import",
        every: 900,
        offset: 0,
    },
];

const RETRY_AFTER: Duration = Duration::from_secs(60);
const SAVE_AGAIN_AFTER: Duration = Duration::from_secs(5);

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
    app.db.write(import::fail_abandoned)?;
    app.db.write(export::fail_abandoned)?;
    if resumed > 0 {
        println!("unfinished jobs that are done again: {resumed}");
    }
    for (name, is_chat) in [("jobs", false), ("chat", true)] {
        let app = app.clone();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                loop {
                    if let Err(error) = work(&app, is_chat) {
                        eprintln!("{name}: {error}");
                        std::thread::sleep(RETRY_AFTER);
                    }
                }
            })?;
    }
    Ok(())
}

/// Does one job, or waits for one.
fn work(app: &App, is_chat: bool) -> Result<()> {
    if !is_chat {
        let time = clock::unix(clock::now());
        app.db.write(|db| job::add_due(db, &SCHEDULES, time))?;
    }
    let bell = if is_chat { &app.chat_bell } else { &app.bell };
    let Some(next) = app.db.write(|db| job::take(db, is_chat))? else {
        bell.wait(Duration::from_secs(30));
        return Ok(());
    };
    let result = catch_unwind(AssertUnwindSafe(|| run(app, &next)))
        .unwrap_or_else(|_| Err(Error::from("the job crashed")));
    let ended = match result {
        Ok(()) => save(app, |db| job::done(db, next.id)),
        Err(error) => {
            // Without the payload, which can contain a link with a token.
            eprintln!("job {} failed: {error}", next.kind);
            let message = error.to_string();
            // Scheduled jobs come again anyway.
            let is_scheduled = SCHEDULES.iter().any(|known| known.kind == next.kind);
            let retry = (!is_scheduled).then_some(RETRY_AFTER);
            save(app, |db| job::failed(db, &next, &message, retry))
        }
    };
    // The open pages of the household load again.
    if let Some(family) = next.family {
        app.live.changed(family);
    }
    ended
}

/// Notes how a job ended. Tries it twice, because a job that seems to be running is only done again after a restart.
fn save(app: &App, work: impl Fn(&Connection) -> Result<()>) -> Result<()> {
    app.db.write(&work).or_else(|error| {
        eprintln!("the end of a job was not saved, trying again: {error}");
        std::thread::sleep(SAVE_AGAIN_AFTER);
        app.db.write(&work)
    })
}

fn run(app: &App, next: &Job) -> Result<()> {
    match next.kind.as_str() {
        "sync_account" => sync_account(app, next),
        "sync_family" => sync_family(app, next),
        "import_publish" => publish_import(app, next),
        "import_revert" => revert_import(app, next),
        "family_export" => {
            let family = family_of(app, next)?;
            exports::run(app, &family, next.id_of("export")?)
        }
        "gmail_import" => gmail_job::run(app),
        "auto_categorize" => enrich_job::run(app, next, Subject::Categories),
        "auto_detect_merchants" => enrich_job::run(app, next, Subject::Merchants),
        job::CHAT => chat_job::run(app, next),
        "clean_syncs" => app.db.write(|db| {
            syncs::clean(db)?;
            import::forget_old_files(db)
        }),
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

/// The import of a job, if it is still in the state that the job is for. It is not after the job was done once,
/// because that changes the state in the same write.
fn import_of(app: &App, next: &Job, family: &Family, status: &str) -> Result<Option<Import>> {
    let id = next.id_of("import")?;
    let found = app.db.read(|db| Import::find(db, family.id, id))?;
    Ok(found.filter(|import| import.status == status))
}

/// Everything is added in one write, so that a file is imported completely or not at all. A failure is shown on the
/// page of the import, where it can be tried again.
fn publish_import(app: &App, next: &Job) -> Result<()> {
    let family = family_of(app, next)?;
    let Some(import) = import_of(app, next, &family, "importing")? else {
        return Ok(());
    };
    let published = app.db.write(|db| {
        import.publish(db, &family)?;
        import.set_status(db, "complete", None)
    });
    match published {
        Ok(()) => app.sync_family_later(family.id),
        Err(error) => {
            let message = error.to_string();
            app.db
                .write(|db| import.set_status(db, "failed", Some(&message)))
        }
    }
}

fn revert_import(app: &App, next: &Job) -> Result<()> {
    let family = family_of(app, next)?;
    let Some(import) = import_of(app, next, &family, "reverting")? else {
        return Ok(());
    };
    let reverted = app.db.write(|db| {
        let files = import.revert(db)?;
        import.set_status(db, "pending", None)?;
        Ok(files)
    });
    match reverted {
        Ok(files) => {
            app.storage.delete_all(&files);
            app.sync_family_later(family.id)
        }
        Err(error) => {
            let message = error.to_string();
            app.db
                .write(|db| import.set_status(db, "revert_failed", Some(&message)))
        }
    }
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
        if kind == job::CHAT {
            self.chat_bell.ring();
        } else {
            self.bell.ring();
        }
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
