//! Asks the AI for categories or merchants of a batch of transactions.

use std::time::Duration;

use super::App;
use crate::ai;
use crate::error::Result;
use crate::id::Id;
use crate::model::enrich::{Question, Subject};
use crate::model::job::Job;

pub fn run(app: &App, next: &Job, subject: Subject) -> Result<()> {
    let family = next.family.ok_or("the job has no household")?;
    let Some(ai) = &app.ai else {
        eprintln!("{}: no AI service is set, so nothing is asked", next.kind);
        return Ok(());
    };
    let ids: Vec<Id> = next
        .payload
        .get("transactions")
        .and_then(|list| list.as_array())
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str()?.parse().ok())
        .collect();
    let Some(question) = app
        .db
        .read(|db| Question::load(db, family, subject, &ids))?
    else {
        return Ok(());
    };
    // Without the database, which others need while the AI thinks.
    let asked = ai::Question {
        instructions: subject.instructions(),
        input: &question.input,
        name: subject.schema_name(),
        schema: &question.schema,
        at_most: Duration::from_secs(3 * 60),
    };
    let answer = ai.structured(&asked, |answer| {
        subject.answers(answer).map(|_| answer.clone())
    });
    // Not tried again, because every question can cost money. The next sync or rule asks again.
    let saved = answer.and_then(|answer| app.db.write(|db| question.save(db, &answer)));
    if let Err(error) = saved {
        eprintln!("{} failed: {error}", next.kind);
    }
    Ok(())
}
