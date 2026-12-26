//! Work that is done after a page was answered, or at certain times. It is kept in the database, so that a restart
//! does not lose it.

use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde_json::Value;

use super::now;
use crate::clock;
use crate::error::Result;
use crate::id::Id;

/// A job that was started this often without finishing is given up, so that it cannot stop the app for ever.
const MOST_ATTEMPTS: u32 = 3;

pub struct Job {
    pub id: i64,
    pub kind: String,
    pub family: Option<Id>,
    pub payload: Value,
    pub attempts: u32,
}

impl Job {
    /// A text in the payload.
    pub fn text(&self, name: &str) -> &str {
        self.payload.get(name).and_then(Value::as_str).unwrap_or("")
    }

    pub fn id_of(&self, name: &str) -> Result<Id> {
        let text = self.text(name);
        text.parse()
            .map_err(|()| format!("the job has no {name}").into())
    }
}

/// Adds a job, unless the same one is already waiting. `dedupe` says which ones are the same.
pub fn add(
    db: &Connection,
    kind: &str,
    family: Option<Id>,
    dedupe: Option<&str>,
    payload: &Value,
) -> Result<()> {
    db.execute(
        "INSERT INTO app_jobs (kind, family_id, dedupe, payload, run_at, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5) ON CONFLICT DO NOTHING",
        params![kind, family, dedupe, payload.to_string(), now()],
    )?;
    Ok(())
}

/// An answer in the chat. It has a queue of its own, so that nobody waits for a sync to end.
pub const CHAT: &str = "chat_answer";

/// Takes the oldest job that is due, of the chat or of everything else, and marks it as running.
pub fn take(db: &Connection, is_chat: bool) -> Result<Option<Job>> {
    Ok(db
        .query_row(
            "UPDATE app_jobs SET status = 'running', attempts = attempts + 1
             WHERE id = (SELECT id FROM app_jobs WHERE status = 'pending' AND run_at <= ?1 AND (kind = ?2) = ?3
                         ORDER BY run_at, id LIMIT 1)
             RETURNING id, kind, family_id, payload, attempts",
            params![now(), CHAT, is_chat],
            |row| {
                let payload: String = row.get(3)?;
                Ok(Job {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    family: row.get(2)?,
                    payload: serde_json::from_str(&payload).unwrap_or(Value::Null),
                    attempts: row.get(4)?,
                })
            },
        )
        .optional()?)
}

pub fn done(db: &Connection, id: i64) -> Result<()> {
    db.execute("DELETE FROM app_jobs WHERE id = ?", [id])?;
    Ok(())
}

/// Tries again after a while, or gives up after the last attempt. `retry` is how long to wait, if it makes sense to.
pub fn failed(db: &Connection, job: &Job, error: &str, retry: Option<Duration>) -> Result<()> {
    match retry.filter(|_| job.attempts < MOST_ATTEMPTS) {
        // If the same job is waiting already, this one is not needed.
        Some(wait) => {
            db.execute(
                "UPDATE OR REPLACE app_jobs SET status = 'pending', error = ?2, run_at = ?3 WHERE id = ?1",
                params![job.id, error, clock::timestamp(clock::now() + wait)],
            )?;
        }
        None => {
            db.execute(
                "UPDATE app_jobs SET status = 'failed', error = ?2, run_at = ?3 WHERE id = ?1",
                params![job.id, error, now()],
            )?;
        }
    }
    // The newest failures are enough to find out what is wrong.
    db.execute(
        "DELETE FROM app_jobs WHERE status = 'failed'
         AND id NOT IN (SELECT id FROM app_jobs WHERE status = 'failed' ORDER BY run_at DESC LIMIT 100)",
        [],
    )?;
    Ok(())
}

/// At the start of the app: the jobs that were running when it stopped are done again.
pub fn resume(db: &Connection) -> Result<usize> {
    db.execute(
        "UPDATE app_jobs SET status = 'failed', error = 'the app stopped every time while doing this'
         WHERE status = 'running' AND attempts >= ?",
        [MOST_ATTEMPTS],
    )?;
    Ok(db.execute(
        "UPDATE OR REPLACE app_jobs SET status = 'pending' WHERE status = 'running'",
        [],
    )?)
}

/// Whether the job that is told apart by this is waiting or running.
pub fn has_waiting(db: &Connection, dedupe: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM app_jobs WHERE dedupe = ? AND status IN ('pending', 'running'))",
        [dedupe],
        |row| row.get(0),
    )?)
}

/// Whether a job of this household is waiting or running, such as a sync.
pub fn is_waiting(db: &Connection, family: Id, kinds: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS (SELECT 1 FROM app_jobs, json_each(?2)
                        WHERE family_id = ?1 AND kind = value AND status IN ('pending', 'running'))",
        params![family, kinds],
        |row| row.get(0),
    )?)
}

/// Something that happens every `every` seconds, counted from `offset` seconds after the full hour.
pub struct Schedule {
    pub kind: &'static str,
    pub every: u64,
    pub offset: u64,
}

/// Adds a job for every schedule whose time came since the last look. After a pause, one job stands for all the
/// times that were missed. The first look only notes the time, like a cron table that was just installed.
pub fn add_due(db: &Connection, schedules: &[Schedule], time: u64) -> Result<usize> {
    let mut added = 0;
    for schedule in schedules {
        let slot = i64::try_from(time.saturating_sub(schedule.offset) / schedule.every.max(1))
            .unwrap_or(i64::MAX);
        let last: Option<i64> = db
            .query_row(
                "SELECT slot FROM app_schedules WHERE name = ?",
                [schedule.kind],
                |row| row.get(0),
            )
            .optional()?;
        if last.is_some_and(|last| slot <= last) {
            continue;
        }
        db.execute(
            "INSERT INTO app_schedules (name, slot) VALUES (?1, ?2)
             ON CONFLICT (name) DO UPDATE SET slot = excluded.slot",
            params![schedule.kind, slot],
        )?;
        if last.is_some() {
            add(db, schedule.kind, None, Some(schedule.kind), &Value::Null)?;
            added += 1;
        }
    }
    Ok(added)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn database() -> Connection {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../schema.sql")).unwrap();
        db.execute_batch(include_str!("../app_schema.sql")).unwrap();
        db
    }

    #[test]
    fn jobs_are_done_once_and_again_after_a_restart() {
        let db = database();
        let add = |key| add(&db, "test", None, Some(key), &json!({ "n": key })).unwrap();
        add("a");
        add("a");
        add("b");
        let first = take(&db, false).unwrap().unwrap();
        assert_eq!(first.text("n"), "a");
        // The same again while it runs waits for its turn.
        add("a");
        // The app stops here.
        assert_eq!(resume(&db).unwrap(), 1);
        let mut seen = Vec::new();
        while let Some(job) = take(&db, false).unwrap() {
            seen.push(job.text("n").to_owned());
            done(&db, job.id).unwrap();
        }
        seen.sort();
        assert_eq!(seen, ["a", "b"]);
    }

    #[test]
    fn a_job_that_keeps_failing_is_given_up() {
        let db = database();
        add(&db, "test", None, None, &json!({})).unwrap();
        for attempt in 1..=MOST_ATTEMPTS {
            let job = take(&db, false).unwrap().unwrap();
            assert_eq!(job.attempts, attempt);
            failed(&db, &job, "no", Some(Duration::ZERO)).unwrap();
        }
        assert!(take(&db, false).unwrap().is_none());

        add(&db, "crash", None, None, &json!({})).unwrap();
        for _ in 0..MOST_ATTEMPTS {
            assert!(take(&db, false).unwrap().is_some());
            resume(&db).unwrap();
        }
        assert!(take(&db, false).unwrap().is_none());
    }

    #[test]
    fn schedules_run_once_per_time() {
        let db = database();
        let hourly = [Schedule {
            kind: "hourly",
            every: 3600,
            offset: 1800,
        }];
        let due = |time| add_due(&db, &hourly, time).unwrap();
        assert_eq!(due(10_000), 0, "the first look");
        assert_eq!(due(10_700), 0);
        assert_eq!(due(12_700), 1);
        assert_eq!(due(12_800), 0);
        assert_eq!(due(100_000), 1, "one job for all that were missed");
    }
}
