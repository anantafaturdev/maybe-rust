//! What can be attached to a transaction: a category, a merchant, and any number of tags.

use rusqlite::{Connection, Row, params};

use super::account::Account;
use crate::error::Result;
use crate::id::Id;

pub struct Category {
    pub id: Id,
    pub name: String,
    pub color: String,
    pub icon: String,
    /// For a subcategory.
    pub parent: Option<Id>,
    pub is_income: bool,
}

/// A merchant or a tag.
pub struct Label {
    pub id: Id,
    pub name: String,
    pub color: String,
}

/// Something to choose in a form.
#[derive(Clone)]
pub struct Choice {
    pub id: Id,
    pub name: String,
}

impl Choice {
    pub fn is_in(&self, selected: &[Id]) -> bool {
        selected.contains(&self.id)
    }
}

impl From<Category> for Choice {
    fn from(category: Category) -> Self {
        let Category { id, name, .. } = category;
        Self { id, name }
    }
}

impl From<Label> for Choice {
    fn from(label: Label) -> Self {
        let Label { id, name, .. } = label;
        Self { id, name }
    }
}

impl From<Account> for Choice {
    fn from(account: Account) -> Self {
        let Account { id, name, .. } = account;
        Self { id, name }
    }
}

/// The categories of a household by name, each one followed by its subcategories.
pub fn categories(db: &Connection, family: Id) -> Result<Vec<Category>> {
    let mut statement = db.prepare(
        "SELECT c.id, c.name, c.color, c.lucide_icon, p.id, c.classification = 'income'
         FROM categories c LEFT JOIN categories p ON p.id = c.parent_id
         WHERE c.family_id = ?
         ORDER BY coalesce(p.name, c.name) COLLATE NOCASE, coalesce(p.id, c.id), p.id IS NOT NULL, c.name COLLATE NOCASE, c.id",
    )?;
    let rows = statement.query_map([family], |row| {
        Ok(Category {
            id: row.get(0)?,
            name: row.get(1)?,
            color: row.get(2)?,
            icon: row.get(3)?,
            parent: row.get(4)?,
            is_income: row.get(5)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn label(row: &Row<'_>) -> rusqlite::Result<Label> {
    Ok(Label {
        id: row.get(0)?,
        name: row.get(1)?,
        color: row.get(2)?,
    })
}

pub fn tags(db: &Connection, family: Id) -> Result<Vec<Label>> {
    let mut statement = db.prepare(
        "SELECT id, coalesce(name, ''), color FROM tags WHERE family_id = ? ORDER BY name COLLATE NOCASE, id",
    )?;
    let rows = statement.query_map([family], label)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The merchants that the household made, and `also`: one that came with a transaction.
pub fn merchants(db: &Connection, family: Id, also: Option<Id>) -> Result<Vec<Label>> {
    let mut statement = db.prepare(
        "SELECT id, name, coalesce(color, '#737373') FROM merchants
         WHERE (family_id = ?1 AND type = 'FamilyMerchant') OR id = ?2 ORDER BY name COLLATE NOCASE, id",
    )?;
    let rows = statement.query_map(params![family, also], label)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The merchants that at least one transaction of the household has.
pub fn used_merchants(db: &Connection, family: Id) -> Result<Vec<Label>> {
    let mut statement = db.prepare(
        "SELECT id, name, coalesce(color, '#737373') FROM merchants WHERE id IN (
             SELECT t.merchant_id FROM accounts a
             JOIN entries e ON e.account_id = a.id AND e.entryable_type = 'Transaction'
             JOIN transactions t ON t.id = e.entryable_id WHERE a.family_id = ?)
         ORDER BY name COLLATE NOCASE, id",
    )?;
    let rows = statement.query_map([family], label)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The ids of the tags of a transaction.
pub fn tags_of(db: &Connection, transaction: Id) -> Result<Vec<Id>> {
    let mut statement = db.prepare(
        "SELECT tag_id FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id = ?",
    )?;
    let rows = statement.query_map([transaction], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}
