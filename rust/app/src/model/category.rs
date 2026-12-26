//! Categories of a household: saving and deleting them, and the usual ones to start with. They are listed with
//! `label::categories`.

use std::collections::HashSet;

use rusqlite::{Connection, OptionalExtension, params};

use super::now;
use crate::error::Result;
use crate::id::Id;

/// What a new category, tag or merchant can have.
pub const COLORS: [&str; 10] = [
    "#e99537", "#4da568", "#6471eb", "#db5a54", "#df4e92", "#c44fe9", "#eb5429", "#61c9ea",
    "#805dee", "#6ad28a",
];

pub const ICONS: [&str; 41] = [
    "bus",
    "circle-dollar-sign",
    "ambulance",
    "apple",
    "award",
    "baby",
    "battery",
    "lightbulb",
    "bed-single",
    "beer",
    "bluetooth",
    "book",
    "briefcase",
    "building",
    "credit-card",
    "camera",
    "utensils",
    "cooking-pot",
    "cookie",
    "dices",
    "drama",
    "dog",
    "drill",
    "drum",
    "dumbbell",
    "gamepad-2",
    "graduation-cap",
    "house",
    "hand-helping",
    "ice-cream-cone",
    "phone",
    "piggy-bank",
    "pill",
    "pizza",
    "printer",
    "puzzle",
    "ribbon",
    "shopping-cart",
    "shield-plus",
    "ticket",
    "trees",
];

/// The icon of a category that nobody chose one for.
const NO_ICON: &str = "shapes";

/// Name, color, icon, and whether it is for money that comes in.
const DEFAULTS: [(&str, &str, &str, bool); 14] = [
    ("Income", "#e99537", "circle-dollar-sign", true),
    ("Loan Payments", "#6471eb", "credit-card", false),
    ("Fees", "#6471eb", "credit-card", false),
    ("Entertainment", "#df4e92", "drama", false),
    ("Food & Drink", "#eb5429", "utensils", false),
    ("Shopping", "#e99537", "shopping-cart", false),
    ("Home Improvement", "#6471eb", "house", false),
    ("Healthcare", "#4da568", "pill", false),
    ("Personal Care", "#4da568", "pill", false),
    ("Services", "#4da568", "briefcase", false),
    ("Gifts & Donations", "#61c9ea", "hand-helping", false),
    ("Transportation", "#df4e92", "bus", false),
    ("Travel", "#df4e92", "plane", false),
    ("Rent & Utilities", "#db5a54", "lightbulb", false),
];

/// A color as the forms send it. It is written into style attributes, so nothing else is accepted.
pub fn is_color(text: &str) -> bool {
    text.strip_prefix('#').is_some_and(|digits| {
        matches!(digits.len(), 3 | 6 | 8) && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
    })
}

/// Whether there is a drawing for it.
fn is_icon(name: &str) -> bool {
    let mut lines = include_str!("../data/icons.tsv").lines();
    lines.any(|line| {
        line.split_once('\t')
            .is_some_and(|(known, _)| known == name)
    })
}

/// For something new, like in the Rails app.
pub fn random_color(db: &Connection) -> Result<&'static str> {
    let place: i64 = db.query_row("SELECT abs(random() % 10)", [], |row| row.get(0))?;
    let color = usize::try_from(place)
        .ok()
        .and_then(|place| COLORS.get(place));
    Ok(color.copied().unwrap_or(COLORS[0]))
}

fn classification(is_income: bool) -> &'static str {
    if is_income { "income" } else { "expense" }
}

/// What somebody typed into the form of a category.
pub struct Draft<'a> {
    pub name: &'a str,
    pub color: &'a str,
    /// Empty for none.
    pub icon: &'a str,
    /// The category that this one is a part of.
    pub parent: Option<Id>,
    pub is_income: bool,
}

impl Draft<'_> {
    /// Saves a new category, or changes the one with this id, which must be one of the household. Returns what is
    /// wrong instead, if something is.
    pub fn save(
        &self,
        db: &Connection,
        family: Id,
        id: Option<Id>,
    ) -> Result<std::result::Result<Id, &'static str>> {
        let name = self.name.trim();
        if name.is_empty() {
            return Ok(Err("Name can't be blank"));
        }
        let is_taken: bool = db.query_row(
            "SELECT EXISTS (SELECT 1 FROM categories WHERE family_id = ?1 AND name = ?2 AND id IS NOT ?3)",
            params![family, name, id],
            |row| row.get(0),
        )?;
        if is_taken {
            return Ok(Err("Name has already been taken"));
        }
        if !is_color(self.color) {
            return Ok(Err("Color is not valid"));
        }
        let icon = if self.icon.is_empty() {
            NO_ICON
        } else {
            self.icon
        };
        if !is_icon(icon) {
            return Ok(Err("Icon is not valid"));
        }
        // A subcategory has the color of its parent.
        let mut color = self.color.to_owned();
        if let Some(parent) = self.parent {
            let found = db
                .query_row(
                    "SELECT parent_id IS NULL, classification, color FROM categories WHERE id = ? AND family_id = ?",
                    params![parent, family],
                    |row| {
                        Ok((
                            row.get::<_, bool>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    },
                )
                .optional()?;
            let Some((is_top, parent_classification, parent_color)) = found else {
                return Ok(Err("Parent category is not known"));
            };
            let has_parts = id.is_some() && has_subcategories(db, id)?;
            if !is_top || has_parts || id == Some(parent) {
                return Ok(Err("Parent can't have more than 2 levels of subcategories"));
            }
            if parent_classification != classification(self.is_income) {
                return Ok(Err(
                    "Parent must have the same classification as its parent",
                ));
            }
            color = parent_color;
        }
        let now = now();
        let kind = classification(self.is_income);
        let id = match id {
            None => db.query_row(
                "INSERT INTO categories (family_id, name, color, lucide_icon, parent_id, classification, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7) RETURNING id",
                params![family, name, color, icon, self.parent, kind, now],
                |row| row.get(0),
            )?,
            Some(id) => {
                db.execute(
                    "UPDATE categories SET name = ?3, color = ?4, lucide_icon = ?5, parent_id = ?6, classification = ?7,
                     updated_at = ?8 WHERE id = ?1 AND family_id = ?2",
                    params![id, family, name, color, icon, self.parent, kind, now],
                )?;
                id
            }
        };
        Ok(Ok(id))
    }
}

pub fn has_subcategories(db: &Connection, id: Option<Id>) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM categories WHERE parent_id = ?)";
    Ok(db.query_row(sql, [id], |row| row.get(0))?)
}

/// The categories of a household that transactions have.
pub fn used(db: &Connection, family: Id) -> Result<HashSet<Id>> {
    let mut statement = db.prepare(
        "SELECT c.id FROM categories c WHERE c.family_id = ?
         AND EXISTS (SELECT 1 FROM transactions t WHERE t.category_id = c.id)",
    )?;
    let rows = statement.query_map([family], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn is_own(db: &Connection, family: Id, id: Id) -> Result<bool> {
    let sql = "SELECT EXISTS (SELECT 1 FROM categories WHERE id = ? AND family_id = ?)";
    Ok(db.query_row(sql, params![id, family], |row| row.get(0))?)
}

/// Deletes a category. Its transactions get the replacement, or none, and its subcategories stay without a parent.
/// Returns false if the household has no such category or replacement.
pub fn delete(db: &Connection, family: Id, id: Id, replacement: Option<Id>) -> Result<bool> {
    if !is_own(db, family, id)? {
        return Ok(false);
    }
    if let Some(other) = replacement
        && (other == id || !is_own(db, family, other)?)
    {
        return Ok(false);
    }
    db.execute(
        "UPDATE transactions SET category_id = ?2, updated_at = ?3 WHERE category_id = ?1",
        params![id, replacement, now()],
    )?;
    db.execute(
        "UPDATE categories SET parent_id = NULL, updated_at = ?2 WHERE parent_id = ?1",
        params![id, now()],
    )?;
    db.execute("DELETE FROM budget_categories WHERE category_id = ?", [id])?;
    db.execute(
        "DELETE FROM import_mappings WHERE mappable_type = 'Category' AND mappable_id = ?",
        [id],
    )?;
    db.execute("DELETE FROM categories WHERE id = ?", [id])?;
    Ok(true)
}

pub fn delete_all(db: &Connection, family: Id) -> Result<()> {
    let mut statement = db.prepare("SELECT id FROM categories WHERE family_id = ?")?;
    let ids = statement.query_map([family], |row| row.get(0))?;
    for id in ids.collect::<rusqlite::Result<Vec<Id>>>()? {
        delete(db, family, id, None)?;
    }
    Ok(())
}

/// Adds the usual categories of Maybe that the household does not have yet, by name.
pub fn add_defaults(db: &Connection, family: Id) -> Result<()> {
    for (name, color, icon, is_income) in DEFAULTS {
        db.execute(
            "INSERT INTO categories (family_id, name, color, lucide_icon, classification, created_at, updated_at)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?6
             WHERE NOT EXISTS (SELECT 1 FROM categories WHERE family_id = ?1 AND name = ?2)",
            params![family, name, color, icon, classification(is_income), now()],
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_are_only_hex() {
        assert!(COLORS.iter().all(|color| is_color(color)));
        for wrong in ["", "red", "#", "#12", "#12345g", "#123456;x:y", "123456"] {
            assert!(!is_color(wrong), "{wrong}");
        }
    }
}
