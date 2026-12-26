//! What the accounts, categories and tags in a file stand for.

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::{Connection, OptionalExtension, params};

use super::{CREATE_NEW, Import, Row, Type};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::Kind;
use crate::model::now;

/// What a mapping assigns.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Step {
    Category,
    Tag,
    Account,
    AccountType,
}

impl Step {
    pub fn name(self) -> &'static str {
        match self {
            Self::Category => "Import::CategoryMapping",
            Self::Tag => "Import::TagMapping",
            Self::Account => "Import::AccountMapping",
            Self::AccountType => "Import::AccountTypeMapping",
        }
    }

    pub fn noun(self) -> &'static str {
        match self {
            Self::Category => "category",
            Self::Tag => "tag",
            Self::Account => "account",
            Self::AccountType => "account type",
        }
    }

    pub fn plural(self) -> &'static str {
        match self {
            Self::Category => "categories",
            Self::Tag => "tags",
            Self::Account => "accounts",
            Self::AccountType => "account types",
        }
    }

    /// The values of a row that need this kind of assignment.
    pub(super) fn keys(self, row: &Row) -> Vec<String> {
        match self {
            Self::Category => vec![row.get("category").to_owned()],
            Self::Tag => row.tags(),
            Self::Account => vec![row.get("account").to_owned()],
            Self::AccountType => vec![row.get("entity_type").to_owned()],
        }
    }

    pub(super) fn table(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Category => Some(("categories", "Category")),
            Self::Tag => Some(("tags", "Tag")),
            Self::Account => Some(("accounts", "Account")),
            Self::AccountType => None,
        }
    }
}

pub struct Mapping {
    pub id: Id,
    pub step: Step,
    pub key: String,
    /// The kind of account that stands for this one.
    pub value: String,
    pub create_when_empty: bool,
    pub mappable: Option<Id>,
    /// Rows that have it.
    pub count: usize,
}

impl Mapping {
    pub fn is_valid(&self, import: &Import) -> bool {
        match self.step {
            Step::Account => {
                import.account.is_some()
                    || self.mappable.is_some()
                    || (self.create_when_empty && !self.key.is_empty())
            }
            Step::AccountType => Kind::by_name(&self.value).is_some_and(Kind::is_offered),
            Step::Category | Step::Tag => true,
        }
    }
}

/// What publishing will add.
pub struct Preview {
    pub label: &'static str,
    pub icon: &'static str,
    pub count: usize,
}

impl Import {
    pub fn steps(&self) -> Vec<Step> {
        let mut steps = match self.kind {
            Type::Transaction | Type::Mint => vec![Step::Category, Step::Tag],
            Type::Trade => Vec::new(),
            Type::Account => vec![Step::AccountType],
        };
        if self.kind == Type::Mint
            || (self.account.is_none() && matches!(self.kind, Type::Transaction | Type::Trade))
        {
            steps.push(Step::Account);
        }
        steps
    }

    /// The assignments, by what they are for.
    pub fn mappings(&self, db: &Connection) -> Result<Vec<Mapping>> {
        let mut statement = db.prepare(
            "SELECT id, type, coalesce(key, ''), coalesce(value, ''), coalesce(create_when_empty, 0), mappable_id
             FROM import_mappings WHERE import_id = ? ORDER BY key, id",
        )?;
        let rows = statement.query_map([self.id], |row| {
            let name: String = row.get(1)?;
            let step = [Step::Category, Step::Tag, Step::Account, Step::AccountType]
                .into_iter()
                .find(|step| step.name() == name);
            Ok(match step {
                Some(step) => Some(Mapping {
                    id: row.get(0)?,
                    step,
                    key: row.get(2)?,
                    value: row.get(3)?,
                    create_when_empty: row.get(4)?,
                    mappable: row.get(5)?,
                    count: 0,
                }),
                None => None,
            })
        })?;
        let found: Vec<Option<Mapping>> = rows.collect::<rusqlite::Result<_>>()?;
        let mut mappings: Vec<Mapping> = found.into_iter().flatten().collect();
        let mut counts: HashMap<(&str, String), usize> = HashMap::new();
        let steps = self.steps();
        self.each_row(db, |row| {
            for step in &steps {
                for key in step.keys(&row) {
                    *counts.entry((step.name(), key)).or_default() += 1;
                }
            }
            Ok(())
        })?;
        for mapping in &mut mappings {
            mapping.count = counts
                .get(&(mapping.step.name(), mapping.key.clone()))
                .copied()
                .unwrap_or(0);
        }
        Ok(mappings)
    }

    /// Adds an assignment for everything in the rows, finds what the household has by name, and forgets the
    /// assignments that nothing needs any more. What was chosen by hand is found again, as in the Rails app.
    pub fn sync_mappings(&self, db: &Connection) -> Result<()> {
        let steps = self.steps();
        let mut keys: Vec<BTreeSet<String>> = vec![BTreeSet::new(); steps.len()];
        self.each_row(db, |row| {
            for (step, keys) in steps.iter().zip(&mut keys) {
                keys.extend(step.keys(&row));
            }
            Ok(())
        })?;
        let mut kept: HashSet<Id> = HashSet::new();
        for (step, keys) in steps.iter().zip(keys) {
            for key in keys {
                let mappable: Option<Id> = match step.table() {
                    Some((table, _)) => db
                        .query_row(
                            &format!("SELECT id FROM {table} WHERE family_id = ?1 AND name = ?2 ORDER BY created_at, id LIMIT 1"),
                            params![self.family, key],
                            |row| row.get(0),
                        )
                        .optional()?,
                    None => None,
                };
                let create = !key.is_empty() && mappable.is_none();
                let kind = step.table().filter(|_| mappable.is_some()).map(|t| t.1);
                let known: Option<Id> = db
                    .query_row(
                        "SELECT id FROM import_mappings WHERE import_id = ?1 AND type = ?2 AND coalesce(key, '') = ?3",
                        params![self.id, step.name(), key],
                        |row| row.get(0),
                    )
                    .optional()?;
                let id = match known {
                    Some(id) => {
                        db.execute(
                            "UPDATE import_mappings SET mappable_id = ?2, mappable_type = ?3, create_when_empty = ?4,
                             updated_at = ?5 WHERE id = ?1",
                            params![id, mappable, kind, create, now()],
                        )?;
                        id
                    }
                    None => db.query_row(
                        "INSERT INTO import_mappings (import_id, type, key, mappable_id, mappable_type,
                             create_when_empty, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7) RETURNING id",
                        params![self.id, step.name(), key, mappable, kind, create, now()],
                        |row| row.get(0),
                    )?,
                };
                kept.insert(id);
            }
        }
        for mapping in self.mappings(db)? {
            if !kept.contains(&mapping.id) {
                db.execute("DELETE FROM import_mappings WHERE id = ?", [mapping.id])?;
            }
        }
        Ok(())
    }

    /// Saves what somebody chose for one assignment. `choice` is `CREATE_NEW`, an id, or empty.
    pub fn assign(&self, db: &Connection, mapping: Id, choice: &str) -> Result<()> {
        let Some(mapping) = self.mappings(db)?.into_iter().find(|m| m.id == mapping) else {
            return Ok(());
        };
        let Some((table, kind)) = mapping.step.table() else {
            let value = Kind::offered().find(|known| known.name == choice);
            db.execute(
                "UPDATE import_mappings SET value = ?2, updated_at = ?3 WHERE id = ?1",
                params![mapping.id, value.map(|kind| kind.name), now()],
            )?;
            return Ok(());
        };
        let chosen = match choice.parse::<Id>() {
            Ok(id) => db
                .query_row(
                    &format!("SELECT id FROM {table} WHERE family_id = ?1 AND id = ?2"),
                    params![self.family, id],
                    |row| row.get::<_, Id>(0),
                )
                .optional()?,
            Err(()) => None,
        };
        db.execute(
            "UPDATE import_mappings SET mappable_id = ?2, mappable_type = ?3, create_when_empty = ?4, updated_at = ?5
             WHERE id = ?1",
            params![
                mapping.id,
                chosen,
                chosen.map(|_| kind),
                choice == CREATE_NEW,
                now()
            ],
        )?;
        Ok(())
    }

    pub fn preview(&self, db: &Connection) -> Result<Vec<Preview>> {
        let rows = self.row_count(db)?;
        let mappings = self.mappings(db)?;
        let new = |step| {
            mappings
                .iter()
                .filter(|m| m.step == step && m.create_when_empty && m.mappable.is_none())
                .count()
        };
        let line = |label, icon, count| Preview { label, icon, count };
        Ok(match self.kind {
            Type::Account => vec![line("Accounts", "building", rows)],
            _ => {
                let mut lines = vec![line("Transactions", "credit-card", rows)];
                if matches!(self.kind, Type::Transaction | Type::Mint) {
                    lines.push(line("Categories", "shapes", new(Step::Category)));
                    lines.push(line("Tags", "tags", new(Step::Tag)));
                }
                if self.account.is_none() {
                    lines.push(line("Accounts", "building", new(Step::Account)));
                }
                lines
            }
        })
    }
}
