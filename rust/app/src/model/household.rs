//! Deleting what a household owns, and the household itself.

use rusqlite::Connection;

use super::account::Account;
use super::attachment;
use super::user::User;
use crate::error::Result;
use crate::id::Id;

/// Deletes the data of a household: accounts, categories, tags, merchants, bank connections, imports and budgets.
/// People and rules stay, like in the Rails app. Returns the keys of stored files to remove.
pub fn reset(db: &Connection, family: Id) -> Result<Vec<String>> {
    let mut files = Vec::new();
    for account in Account::all_in(db, family)? {
        files.extend(attachment::detach(db, "Account", account.id, None)?);
        account.delete(db)?;
    }
    for sql in [
        "DELETE FROM budget_categories WHERE budget_id IN (SELECT id FROM budgets WHERE family_id = ?1)
            OR category_id IN (SELECT id FROM categories WHERE family_id = ?1)",
        "DELETE FROM budgets WHERE family_id = ?1",
        "DELETE FROM app_bills WHERE family_id = ?1",
        "DELETE FROM app_insights WHERE family_id = ?1",
        "DELETE FROM app_bill_refusals WHERE family_id = ?1",
        "DELETE FROM categories WHERE family_id = ?1",
        "DELETE FROM taggings WHERE tag_id IN (SELECT id FROM tags WHERE family_id = ?1)",
        "DELETE FROM tags WHERE family_id = ?1",
        "DELETE FROM merchants WHERE family_id = ?1",
        "DELETE FROM plaid_accounts WHERE plaid_item_id IN (SELECT id FROM plaid_items WHERE family_id = ?1)",
        "DELETE FROM plaid_items WHERE family_id = ?1",
        "DELETE FROM import_rows WHERE import_id IN (SELECT id FROM imports WHERE family_id = ?1)",
        "DELETE FROM import_mappings WHERE import_id IN (SELECT id FROM imports WHERE family_id = ?1)",
        "DELETE FROM imports WHERE family_id = ?1",
    ] {
        db.execute(sql, [family])?;
    }
    Ok(files)
}

/// Deletes a household with everybody in it.
pub fn delete(db: &Connection, family: Id) -> Result<Vec<String>> {
    let mut files = reset(db, family)?;
    let mut statement = db.prepare("SELECT id FROM family_exports WHERE family_id = ?")?;
    let exports = statement.query_map([family], |row| row.get(0))?;
    for export in exports.collect::<rusqlite::Result<Vec<Id>>>()? {
        files.extend(attachment::detach(db, "FamilyExport", export, None)?);
    }
    for sql in [
        "DELETE FROM family_exports WHERE family_id = ?1",
        "DELETE FROM rule_actions WHERE rule_id IN (SELECT id FROM rules WHERE family_id = ?1)",
        "UPDATE rule_conditions SET parent_id = NULL WHERE rule_id IN (SELECT id FROM rules WHERE family_id = ?1)
            OR parent_id IN (SELECT c.id FROM rule_conditions c JOIN rules r ON r.id = c.rule_id WHERE r.family_id = ?1)",
        "DELETE FROM rule_conditions WHERE rule_id IN (SELECT id FROM rules WHERE family_id = ?1)",
        "DELETE FROM rules WHERE family_id = ?1",
        "DELETE FROM invitations WHERE family_id = ?1",
        "DELETE FROM subscriptions WHERE family_id = ?1",
        "UPDATE syncs SET parent_id = NULL
         WHERE parent_id IN (SELECT id FROM syncs WHERE syncable_type = 'Family' AND syncable_id = ?1)",
        "DELETE FROM syncs WHERE syncable_type = 'Family' AND syncable_id = ?1",
    ] {
        db.execute(sql, [family])?;
    }
    for user in User::all_in(db, family)? {
        files.extend(delete_user(db, &user)?);
    }
    db.execute("DELETE FROM families WHERE id = ?", [family])?;
    Ok(files)
}

/// Deletes one person with what belongs only to them.
pub fn delete_user(db: &Connection, user: &User) -> Result<Vec<String>> {
    let files = attachment::detach(db, "User", user.id, None)?;
    for sql in [
        "DELETE FROM oauth_access_grants WHERE resource_owner_id = ?",
        "DELETE FROM oauth_access_tokens WHERE resource_owner_id = ?",
    ] {
        db.execute(sql, [user.id.to_string()])?;
    }
    user.delete(db)?;
    Ok(files)
}

/// Forgets what was calculated for a household: its balances, and its holdings except those that a bank reported. They
/// have to be calculated again. Prices and exchange rates stay, because nothing could bring them back: the service
/// that the Rails app got them from does not exist any more. They also belong to every household.
pub fn clear_calculated(db: &Connection, family: Id) -> Result<()> {
    for sql in [
        "DELETE FROM balances WHERE account_id IN (SELECT id FROM accounts WHERE family_id = ?)",
        "DELETE FROM holdings WHERE account_id IN
             (SELECT id FROM accounts WHERE family_id = ? AND plaid_account_id IS NULL)",
    ] {
        db.execute(sql, [family])?;
    }
    Ok(())
}
