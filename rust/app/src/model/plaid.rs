//! Bank connections of Plaid: fetching what a connection knows, and turning it into accounts, transactions,
//! trades, holdings and loan details. The tables are those of the Rails app, with the answers of Plaid kept in them.

use jiff::{ToSpan, civil::Date};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use super::account::{self, Kind};
use super::{category, now, valuation};
use crate::auth::seal;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Rate};
use crate::plaid::{Error, Investments, Plaid, Transactions};

/// Plaid's kinds of transactions, with the names of categories that mean the same.
const CATEGORIES: &str = include_str!("../data/plaid_categories.tsv");
/// What Plaid calls the money of a brokerage account that is not invested.
const CASH_TICKER: &str = "CUR:USD";

/// What the key that encrypts the access tokens is derived for.
pub const TOKEN_KEY: &str = "plaid tokens";

/// Encrypts the tokens that the import copied as they are.
pub fn seal_tokens(db: &Connection, key: &[u8; 32]) -> Result<()> {
    let mut statement = db.prepare(
        "SELECT id, access_token FROM plaid_items WHERE access_token IS NOT NULL AND access_token <> ''",
    )?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    for (id, token) in rows.collect::<rusqlite::Result<Vec<(Id, String)>>>()? {
        if !seal::is_sealed(&token) {
            db.execute(
                "UPDATE plaid_items SET access_token = ?2 WHERE id = ?1",
                params![id, seal::seal(key, &token)?],
            )?;
        }
    }
    Ok(())
}

/// Whether the last sync that ended failed, and how many seconds ago that was.
pub fn last_sync(db: &Connection, item: Id) -> Result<Option<(bool, i64)>> {
    Ok(db
        .query_row(
            "SELECT status = 'failed', max(0, unixepoch(?2) - unixepoch(coalesce(completed_at, failed_at)))
             FROM syncs WHERE syncable_type = 'PlaidItem' AND syncable_id = ?1 AND status IN ('completed', 'failed')
             ORDER BY created_at DESC LIMIT 1",
            params![item, now()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// The accounts that came over a connection.
pub fn account_ids(db: &Connection, item: Id) -> Result<Vec<Id>> {
    let mut statement = db.prepare(
        "SELECT a.id FROM accounts a JOIN plaid_accounts p ON p.id = a.plaid_account_id WHERE p.plaid_item_id = ?",
    )?;
    let rows = statement.query_map([item], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The connection that an account came over.
pub fn item_of(db: &Connection, account: Id) -> Result<Option<Id>> {
    Ok(db
        .query_row(
            "SELECT p.plaid_item_id FROM accounts a JOIN plaid_accounts p ON p.id = a.plaid_account_id WHERE a.id = ?",
            [account],
            |row| row.get(0),
        )
        .optional()?)
}

/// A connection to one bank.
pub struct Item {
    pub id: Id,
    pub family_id: Id,
    /// Encrypted, unless it was imported.
    pub access_token: String,
    pub plaid_id: String,
    pub name: String,
    pub cursor: Option<String>,
    pub is_eu: bool,
    pub requires_update: bool,
    pub is_leaving: bool,
    pub institution_url: Option<String>,
}

const ITEM: &str = "SELECT id, family_id, coalesce(access_token, ''), plaid_id, coalesce(name, ''), next_cursor,
    plaid_region = 'eu', status = 'requires_update', coalesce(scheduled_for_deletion, 0), institution_url
    FROM plaid_items";

fn item(row: &rusqlite::Row<'_>) -> rusqlite::Result<Item> {
    Ok(Item {
        id: row.get(0)?,
        family_id: row.get(1)?,
        access_token: row.get(2)?,
        plaid_id: row.get(3)?,
        name: row.get(4)?,
        cursor: row.get(5)?,
        is_eu: row.get(6)?,
        requires_update: row.get(7)?,
        is_leaving: row.get(8)?,
        institution_url: row.get(9)?,
    })
}

impl Item {
    pub fn find(db: &Connection, id: Id) -> Result<Option<Self>> {
        let sql = format!("{ITEM} WHERE id = ?");
        Ok(db.query_row(&sql, [id], item).optional()?)
    }

    pub fn find_by_plaid_id(db: &Connection, plaid_id: &str) -> Result<Option<Self>> {
        let sql = format!("{ITEM} WHERE plaid_id = ?");
        Ok(db.query_row(&sql, [plaid_id], item).optional()?)
    }

    /// Those of a household, the newest first.
    pub fn all_in(db: &Connection, family: Id) -> Result<Vec<Self>> {
        let sql = format!("{ITEM} WHERE family_id = ? ORDER BY created_at DESC, id");
        let mut statement = db.prepare(&sql)?;
        let rows = statement.query_map([family], item)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }
}

pub fn create(
    db: &Connection,
    family: Id,
    name: &str,
    plaid_id: &str,
    sealed_token: &str,
    is_eu: bool,
) -> Result<Id> {
    Ok(db.query_row(
        "INSERT INTO plaid_items (family_id, name, plaid_id, access_token, plaid_region, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6) RETURNING id",
        params![family, name, plaid_id, sealed_token, if is_eu { "eu" } else { "us" }, now()],
        |row| row.get(0),
    )?)
}

pub fn set_requires_update(db: &Connection, item: Id, requires_update: bool) -> Result<()> {
    let status = if requires_update {
        "requires_update"
    } else {
        "good"
    };
    db.execute(
        "UPDATE plaid_items SET status = ?2, updated_at = ?3 WHERE id = ?1",
        params![item, status, now()],
    )?;
    Ok(())
}

pub fn set_leaving(db: &Connection, item: Id) -> Result<()> {
    db.execute(
        "UPDATE plaid_items SET scheduled_for_deletion = 1, updated_at = ?2 WHERE id = ?1",
        params![item, now()],
    )?;
    Ok(())
}

/// Removes a connection with its accounts and everything in them.
pub fn delete(db: &Connection, item: &Item) -> Result<()> {
    for id in account_ids(db, item.id)? {
        if let Some(account) = account::Account::find(db, item.family_id, id)? {
            account.delete(db)?;
        }
    }
    for sql in [
        "DELETE FROM plaid_accounts WHERE plaid_item_id = ?",
        "DELETE FROM syncs WHERE syncable_type = 'PlaidItem' AND syncable_id = ?",
        "DELETE FROM plaid_items WHERE id = ?",
    ] {
        db.execute(sql, [item.id])?;
    }
    Ok(())
}

/// Everything that Plaid knows about a connection.
pub struct Snapshot {
    item: Value,
    institution: Option<Value>,
    accounts: Vec<Value>,
    transactions: Option<Transactions>,
    investments: Option<Investments>,
    liabilities: Option<Value>,
}

fn text<'a>(value: &'a Value, name: &str) -> &'a str {
    value.get(name).and_then(Value::as_str).unwrap_or("")
}

/// The same, but nothing if it is missing or empty.
fn filled<'a>(value: &'a Value, name: &str) -> Option<&'a str> {
    Some(text(value, name)).filter(|text| !text.is_empty())
}

fn amount(value: Option<&Value>) -> Option<Amount> {
    let number = value?.as_number()?;
    Amount::plain(&number.to_string())
}

fn number(value: &Value, name: &str) -> f64 {
    value.get(name).and_then(Value::as_f64).unwrap_or(0.0)
}

/// A number of Plaid in the units of a column with this many decimals.
fn units(value: Option<&Value>, decimals: u32) -> Option<i64> {
    let number = value?.as_number()?;
    Rate::parse(&number.to_string())?.units(decimals)
}

/// A product of two numbers of Plaid, to the decimals of the database.
fn rounded(value: f64) -> Amount {
    Amount::plain(&format!("{value:.4}")).unwrap_or(Amount::ZERO)
}

/// Asks Plaid for everything, without touching the database.
pub fn fetch(
    plaid: Plaid<'_>,
    token: &str,
    cursor: Option<&str>,
    today: Date,
) -> std::result::Result<Snapshot, Error> {
    let item = plaid.item(token)?;
    let institution = match filled(&item, "institution_id") {
        Some(id) => Some(plaid.institution(id)?),
        None => None,
    };
    let accounts = plaid.accounts(token)?;
    let has = |product: &str| {
        ["available_products", "billed_products"]
            .iter()
            .filter_map(|list| item.get(*list)?.as_array())
            .flatten()
            .any(|known| known.as_str() == Some(product))
    };
    let transactions = if has("transactions") && !accounts.is_empty() {
        Some(plaid.transactions(token, cursor)?)
    } else {
        None
    };
    let has_investments = accounts.iter().any(|one| text(one, "type") == "investment");
    let investments = if has("investments") && has_investments {
        let start = today.saturating_sub(730.days()).to_string();
        Some(plaid.investments(token, &start, &today.to_string())?)
    } else {
        None
    };
    let has_debt = accounts.iter().any(|one| {
        matches!(
            (text(one, "type"), text(one, "subtype")),
            ("credit", "credit card") | ("loan", "mortgage" | "student")
        )
    });
    let liabilities = if has("liabilities") && has_debt {
        Some(plaid.liabilities(token)?)
    } else {
        None
    };
    Ok(Snapshot {
        item,
        institution,
        accounts,
        transactions,
        investments,
        liabilities,
    })
}

/// The kind of account and its subtype, for the kinds of Plaid.
fn kind_of(plaid_type: &str, subtype: &str) -> Result<(&'static Kind, &'static str)> {
    let (name, subtypes): (&str, &[(&str, &str)]) = match plaid_type {
        "depository" => (
            "Depository",
            &[
                ("checking", "checking"),
                ("savings", "savings"),
                ("hsa", "hsa"),
                ("cd", "cd"),
                ("money market", "money_market"),
            ],
        ),
        "credit" => ("CreditCard", &[("credit card", "credit_card")]),
        "loan" => (
            "Loan",
            &[
                ("mortgage", "mortgage"),
                ("student", "student"),
                ("auto", "auto"),
                ("business", "business"),
                ("home equity", "home_equity"),
                ("line of credit", "line_of_credit"),
            ],
        ),
        "investment" => (
            "Investment",
            &[
                ("brokerage", "brokerage"),
                ("pension", "pension"),
                ("retirement", "retirement"),
                ("401k", "401k"),
                ("roth 401k", "roth_401k"),
                ("529", "529_plan"),
                ("hsa", "hsa"),
                ("mutual fund", "mutual_fund"),
                ("roth", "roth_ira"),
                ("ira", "ira"),
            ],
        ),
        _ => ("OtherAsset", &[]),
    };
    let kind = Kind::by_name(name).ok_or("an account kind is missing")?;
    let subtype = subtypes
        .iter()
        .find(|(theirs, _)| *theirs == subtype)
        .map_or("other", |(_, ours)| ours);
    Ok((kind, subtype))
}

/// Saves a value that came from the bank, unless a person decided about it.
fn enrich(
    db: &Connection,
    record: (&str, &'static str),
    id: Id,
    column: &'static str,
    value: &dyn rusqlite::types::ToSql,
    logged: Value,
) -> Result<()> {
    let (kind, table) = record;
    let sql = format!(
        "UPDATE {table} SET {column} = ?2, updated_at = ?3 WHERE id = ?1 AND {column} IS NOT ?2
         AND json_extract(coalesce(locked_attributes, '{{}}'), '$.{column}') IS NULL"
    );
    if db.execute(&sql, params![id, value, now()])? > 0 {
        db.execute(
            "INSERT INTO data_enrichments (enrichable_type, enrichable_id, source, attribute_name, value, metadata,
                                           created_at, updated_at)
             VALUES (?1, ?2, 'plaid', ?3, ?4, '{}', ?5, ?5)
             ON CONFLICT (enrichable_id, enrichable_type, source, attribute_name)
             DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![kind, id, column, logged.to_string(), now()],
        )?;
    }
    Ok(())
}

/// The security that Plaid means, or none for cash and for what it says nothing about.
struct Securities<'a>(&'a [Value]);

impl<'a> Securities<'a> {
    fn plaid(&self, id: &str) -> Option<&'a Value> {
        let named = self
            .0
            .iter()
            .find(|one| text(one, "security_id") == id && filled(one, "ticker_symbol").is_some());
        // An option may only be known by what it stands for.
        named.or_else(|| {
            self.0
                .iter()
                .find(|one| text(one, "proxy_security_id") == id)
        })
    }

    fn is_cash(&self, id: &str) -> bool {
        self.plaid(id)
            .is_some_and(|one| text(one, "ticker_symbol") == CASH_TICKER)
    }

    /// The one in the database. A new one is "offline": nobody looks for its prices.
    fn resolve(&self, db: &Connection, id: &str) -> Result<Option<Id>> {
        let Some(found) = self.plaid(id).filter(|_| !self.is_cash(id)) else {
            return Ok(None);
        };
        let Some(ticker) = filled(found, "ticker_symbol") else {
            return Ok(None);
        };
        let ticker = ticker.trim().to_uppercase();
        let exchange = filled(found, "market_identifier_code");
        let known = db
            .query_row(
                "SELECT id FROM securities WHERE upper(ticker) = ?1
                     AND (?2 IS NULL OR upper(exchange_operating_mic) = upper(?2))
                 ORDER BY exchange_operating_mic IS NOT NULL, created_at, id LIMIT 1",
                params![ticker, exchange],
                |row| row.get(0),
            )
            .optional()?;
        if known.is_some() {
            return Ok(known);
        }
        Ok(Some(db.query_row(
            "INSERT INTO securities (ticker, name, exchange_operating_mic, offline, created_at, updated_at)
             VALUES (?1, ?2, ?3, 1, ?4, ?4) RETURNING id",
            params![ticker, filled(found, "name"), exchange, now()],
            |row| row.get(0),
        )?))
    }
}

/// Saves a snapshot. Returns the accounts whose balances have to be calculated again.
pub fn save(db: &Connection, item: &Item, today: Date, snapshot: &Snapshot) -> Result<Vec<Id>> {
    save_item(db, item, snapshot)?;
    let mut accounts = Vec::new();
    for found in &snapshot.accounts {
        let plaid_account = save_plaid_account(db, item.id, found, snapshot)?;
        let account = save_account(db, item.family_id, plaid_account, today, found, snapshot)?;
        if let Some(transactions) = &snapshot.transactions {
            save_transactions(db, item.family_id, account, found, transactions)?;
        }
        if let Some(investments) = &snapshot.investments {
            save_trades(db, account, found, investments)?;
            save_holdings(db, account, today, found, investments)?;
        }
        if let Some(liabilities) = &snapshot.liabilities {
            save_liabilities(db, account, found, liabilities)?;
        }
        accounts.push(account);
    }
    if let Some(transactions) = &snapshot.transactions {
        db.execute(
            "UPDATE plaid_items SET next_cursor = ?2 WHERE id = ?1",
            params![item.id, transactions.cursor],
        )?;
    }
    set_requires_update(db, item.id, false)?;
    Ok(accounts)
}

fn save_item(db: &Connection, item: &Item, snapshot: &Snapshot) -> Result<()> {
    let products = |name| {
        let list = snapshot.item.get(name).filter(|list| list.is_array());
        list.map_or_else(|| "[]".to_owned(), Value::to_string)
    };
    db.execute(
        "UPDATE plaid_items SET available_products = ?2, billed_products = ?3, raw_payload = ?4, updated_at = ?5
         WHERE id = ?1",
        params![
            item.id,
            products("available_products"),
            products("billed_products"),
            snapshot.item.to_string(),
            now()
        ],
    )?;
    if let Some(institution) = &snapshot.institution {
        db.execute(
            "UPDATE plaid_items SET institution_id = ?2, institution_url = ?3, institution_color = ?4,
                 raw_institution_payload = ?5 WHERE id = ?1",
            params![
                item.id,
                filled(institution, "institution_id"),
                filled(institution, "url"),
                filled(institution, "primary_color"),
                institution.to_string()
            ],
        )?;
    }
    Ok(())
}

/// What belongs to one account of a list of Plaid.
fn own<'a>(list: &'a [Value], account: &'a Value) -> impl Iterator<Item = &'a Value> {
    let id = text(account, "account_id");
    list.iter().filter(move |one| text(one, "account_id") == id)
}

fn balances(account: &Value) -> (Option<Amount>, Option<Amount>, &str) {
    let balances = account.get("balances").unwrap_or(&Value::Null);
    (
        amount(balances.get("current")),
        amount(balances.get("available")),
        text(balances, "iso_currency_code"),
    )
}

fn save_plaid_account(db: &Connection, item: Id, found: &Value, snapshot: &Snapshot) -> Result<Id> {
    let (current, available, currency) = balances(found);
    if current.is_none() && available.is_none() {
        return Err("a Plaid account has no balance".into());
    }
    let id: Id = db.query_row(
        "INSERT INTO plaid_accounts (plaid_item_id, plaid_id, plaid_type, plaid_subtype, current_balance,
             available_balance, currency, name, mask, raw_payload, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)
         ON CONFLICT (plaid_id) DO UPDATE SET plaid_type = ?3, plaid_subtype = ?4, current_balance = ?5,
             available_balance = ?6, currency = ?7, name = ?8, mask = ?9, raw_payload = ?10, updated_at = ?11
             WHERE plaid_item_id = ?1
         RETURNING id",
        params![
            item,
            text(found, "account_id"),
            text(found, "type"),
            filled(found, "subtype"),
            current,
            available,
            Some(currency).filter(|code| !code.is_empty()).unwrap_or("USD"),
            text(found, "name"),
            filled(found, "mask"),
            found.to_string(),
            now()
        ],
        |row| row.get(0),
    )?;
    // The answers are kept as the Rails app keeps them.
    let payload = |column: &str, value: Value| -> Result<()> {
        db.execute(
            &format!("UPDATE plaid_accounts SET {column} = ?2 WHERE id = ?1"),
            params![id, value.to_string()],
        )?;
        Ok(())
    };
    let of = |list: &[Value]| Value::from(own(list, found).cloned().collect::<Vec<_>>());
    if let Some(transactions) = &snapshot.transactions {
        let value = json!({
            "added": of(&transactions.added),
            "modified": of(&transactions.modified),
            "removed": of(&transactions.removed),
        });
        payload("raw_transactions_payload", value)?;
    }
    if let Some(investments) = &snapshot.investments {
        let value = json!({
            "transactions": of(&investments.transactions),
            "holdings": of(&investments.holdings),
            "securities": investments.securities,
        });
        payload("raw_investments_payload", value)?;
    }
    if let Some(liabilities) = &snapshot.liabilities {
        let one = |name| {
            let list = liabilities.get(name).and_then(Value::as_array);
            list.and_then(|list| own(list, found).next().cloned())
        };
        let value = json!({ "credit": one("credit"), "mortgage": one("mortgage"), "student": one("student") });
        payload("raw_liabilities_payload", value)?;
    }
    Ok(id)
}

/// The account in the app, with today's balance as the bank says it.
fn save_account(
    db: &Connection,
    family: Id,
    plaid_account: Id,
    today: Date,
    found: &Value,
    snapshot: &Snapshot,
) -> Result<Id> {
    let (kind, subtype) = kind_of(text(found, "type"), text(found, "subtype"))?;
    let (current, available, currency) = balances(found);
    let currency = Some(currency)
        .filter(|code| !code.is_empty())
        .unwrap_or("USD");
    let balance = current.or(available).unwrap_or(Amount::ZERO);
    let cash = match &snapshot.investments {
        // The money that is not invested is what the holdings leave of the total.
        Some(investments) if text(found, "type") == "investment" => {
            let securities = Securities(&investments.securities);
            let invested: f64 = own(&investments.holdings, found)
                .filter(|holding| !securities.is_cash(text(holding, "security_id")))
                .map(|holding| number(holding, "quantity") * number(holding, "institution_price"))
                .sum();
            rounded(balance.to_f64() - invested)
        }
        _ => balance,
    };
    let known: Option<(Id, String)> = db
        .query_row(
            "SELECT id, accountable_type FROM accounts WHERE plaid_account_id = ?1 AND family_id = ?2",
            params![plaid_account, family],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let id = match known {
        Some((id, _)) => id,
        None => {
            let detail: Id = db.query_row(
                &format!(
                    "INSERT INTO {} (created_at, updated_at) VALUES (?1, ?1) RETURNING id",
                    kind.path
                ),
                [now()],
                |row| row.get(0),
            )?;
            db.query_row(
                "INSERT INTO accounts (family_id, plaid_account_id, accountable_type, accountable_id, currency,
                     status, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'active', ?6, ?6) RETURNING id",
                params![family, plaid_account, kind.name, detail, currency, now()],
                |row| row.get(0),
            )?
        }
    };
    // People may give the account another name and subtype.
    let name = text(found, "name");
    for (column, value) in [("name", name), ("subtype", subtype)] {
        enrich(
            db,
            ("Account", "accounts"),
            id,
            column,
            &value,
            Value::from(value),
        )?;
    }
    db.execute(
        "UPDATE accounts SET balance = ?2, cash_balance = ?3, currency = ?4, updated_at = ?5 WHERE id = ?1",
        params![id, balance, cash, currency, now()],
    )?;
    set_current_balance(db, family, id, balance, today)?;
    Ok(id)
}

/// The one entry that says what the account has today. The past is calculated back from it.
fn set_current_balance(
    db: &Connection,
    family: Id,
    id: Id,
    balance: Amount,
    today: Date,
) -> Result<()> {
    let account = account::Account::find(db, family, id)?.ok_or("the new account is gone")?;
    let changed = db.execute(
        "UPDATE entries SET amount = ?2, date = ?3, updated_at = ?4 WHERE account_id = ?1 AND entryable_type = 'Valuation'
             AND entryable_id IN (SELECT id FROM valuations WHERE kind = 'current_anchor')",
        params![id, balance, today.to_string(), now()],
    )?;
    if changed == 0 {
        valuation::set_anchor(db, &account, balance, today)?;
    }
    Ok(())
}

/// The entry that came with this id of Plaid.
fn entry_of(db: &Connection, account: Id, plaid_id: &str) -> Result<Option<(Id, Id, String)>> {
    Ok(db
        .query_row(
            "SELECT id, entryable_id, entryable_type FROM entries WHERE account_id = ?1 AND plaid_id = ?2",
            params![account, plaid_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?)
}

/// What an entry of a bank has, whether it is a trade or not.
struct Line<'a> {
    plaid_id: &'a str,
    name: &'a str,
    date: Date,
    amount: Amount,
    currency: &'a str,
}

/// Adds or changes the entry of a line. Returns the entry and what it belongs to.
fn save_entry(
    db: &Connection,
    account: Id,
    line: &Line<'_>,
    kind: &str,
    detail: impl FnOnce() -> Result<Id>,
) -> Result<(Id, Id)> {
    let (entry, detail) = match entry_of(db, account, line.plaid_id)? {
        Some((entry, detail, _)) => {
            db.execute(
                "UPDATE entries SET amount = ?2, currency = ?3, date = ?4, updated_at = ?5 WHERE id = ?1",
                params![entry, line.amount, line.currency, line.date.to_string(), now()],
            )?;
            (entry, detail)
        }
        None => {
            let detail = detail()?;
            let entry: Id = db.query_row(
                "INSERT INTO entries (account_id, entryable_type, entryable_id, amount, currency, date, name, plaid_id,
                                      created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9) RETURNING id",
                params![
                    account,
                    kind,
                    detail,
                    line.amount,
                    line.currency,
                    line.date.to_string(),
                    line.name,
                    line.plaid_id,
                    now()
                ],
                |row| row.get(0),
            )?;
            (entry, detail)
        }
    };
    enrich(
        db,
        ("Entry", "entries"),
        entry,
        "name",
        &line.name,
        Value::from(line.name),
    )?;
    Ok((entry, detail))
}

fn new_transaction(db: &Connection) -> Result<Id> {
    Ok(db.query_row(
        "INSERT INTO transactions (kind, created_at, updated_at) VALUES ('standard', ?1, ?1) RETURNING id",
        [now()],
        |row| row.get(0),
    )?)
}

fn save_transactions(
    db: &Connection,
    family: Id,
    account: Id,
    found: &Value,
    transactions: &Transactions,
) -> Result<()> {
    let has_categories: bool = db.query_row(
        "SELECT EXISTS (SELECT 1 FROM categories WHERE family_id = ?)",
        [family],
        |row| row.get(0),
    )?;
    if !has_categories {
        category::add_defaults(db, family)?;
    }
    let matcher = Matcher::of(db, family)?;
    let changed = own(&transactions.modified, found).chain(own(&transactions.added, found));
    for one in changed {
        let line = Line {
            plaid_id: text(one, "transaction_id"),
            name: filled(one, "merchant_name")
                .or_else(|| filled(one, "original_description"))
                .unwrap_or_else(|| text(one, "name")),
            date: text(one, "date")
                .parse()
                .map_err(|_| "a transaction of Plaid has no date")?,
            amount: amount(one.get("amount")).ok_or("a transaction of Plaid has no amount")?,
            currency: filled(one, "iso_currency_code").unwrap_or("USD"),
        };
        let (_, transaction) =
            save_entry(db, account, &line, "Transaction", || new_transaction(db))?;
        let detailed = one.pointer("/personal_finance_category/detailed");
        let category = detailed
            .and_then(Value::as_str)
            .and_then(|key| matcher.find(&key.to_lowercase()));
        if let Some(category) = category {
            enrich(
                db,
                ("Transaction", "transactions"),
                transaction,
                "category_id",
                &category,
                Value::from(category.to_string()),
            )?;
        }
        if let Some(merchant) = merchant(db, one)? {
            enrich(
                db,
                ("Transaction", "transactions"),
                transaction,
                "merchant_id",
                &merchant,
                Value::from(merchant.to_string()),
            )?;
        }
    }
    for one in own(&transactions.removed, found) {
        if let Some((entry, ..)) = entry_of(db, account, text(one, "transaction_id"))?
            && let Some(entry) = super::entry::Entry::list(db, &[entry])?.first()
        {
            entry.delete(db)?;
        }
    }
    Ok(())
}

fn merchant(db: &Connection, transaction: &Value) -> Result<Option<Id>> {
    let (Some(id), Some(name)) = (
        filled(transaction, "merchant_entity_id"),
        filled(transaction, "merchant_name"),
    ) else {
        return Ok(None);
    };
    let known = db
        .query_row(
            "SELECT id FROM merchants WHERE type = 'ProviderMerchant' AND source = 'plaid' AND name = ?",
            [name],
            |row| row.get(0),
        )
        .optional()?;
    if known.is_some() {
        return Ok(known);
    }
    Ok(Some(db.query_row(
        "INSERT INTO merchants (name, type, source, provider_merchant_id, website_url, logo_url, created_at, updated_at)
         VALUES (?1, 'ProviderMerchant', 'plaid', ?2, ?3, ?4, ?5, ?5) RETURNING id",
        params![name, id, filled(transaction, "website"), filled(transaction, "logo_url"), now()],
        |row| row.get(0),
    )?))
}

/// Finds the category of the household that means what Plaid says.
struct Matcher(Vec<(Id, String)>);

/// Whether one is the plural of the other, or both are the same.
fn alike(one: &str, other: &str) -> bool {
    let is_plural = |plural: &str, singular: &str| {
        plural.strip_suffix('s') == Some(singular)
            || plural.strip_suffix("es") == Some(singular)
            || (plural.strip_suffix("ies").is_some()
                && plural.strip_suffix("ies") == singular.strip_suffix('y'))
    };
    let joined = |text: &str| {
        let text = text.replace("and", "").replace('&', "");
        text.split_whitespace().collect::<String>()
    };
    one == other || is_plural(one, other) || is_plural(other, one) || joined(one) == joined(other)
}

impl Matcher {
    fn of(db: &Connection, family: Id) -> Result<Self> {
        let mut statement =
            db.prepare("SELECT id, name FROM categories WHERE family_id = ? ORDER BY rowid")?;
        let rows = statement.query_map([family], |row| {
            let name: String = row.get(1)?;
            let plain = name
                .to_lowercase()
                .replace(|c: char| !c.is_ascii_alphanumeric(), " ");
            Ok((row.get(0)?, plain.trim().to_owned()))
        })?;
        Ok(Self(rows.collect::<rusqlite::Result<_>>()?))
    }

    /// The names of the detailed kind come first, and then those of the group that it is in.
    fn find(&self, key: &str) -> Option<Id> {
        let line = CATEGORIES
            .lines()
            .find(|line| line.split('\t').next() == Some(key))?;
        line.split('\t').skip(1).find_map(|aliases| {
            let found = self
                .0
                .iter()
                .find(|(_, name)| aliases.split('|').any(|alias| alike(name, alias)));
            found.map(|(id, _)| *id)
        })
    }
}

fn save_trades(
    db: &Connection,
    account: Id,
    found: &Value,
    investments: &Investments,
) -> Result<()> {
    let securities = Securities(&investments.securities);
    for one in own(&investments.transactions, found) {
        let kind = text(one, "type");
        let line = |amount| -> Result<Line<'_>> {
            Ok(Line {
                plaid_id: text(one, "investment_transaction_id"),
                name: text(one, "name"),
                date: text(one, "date")
                    .parse()
                    .map_err(|_| "a transaction of Plaid has no date")?,
                amount,
                currency: filled(one, "iso_currency_code").unwrap_or("USD"),
            })
        };
        if ["cash", "fee", "transfer"].contains(&kind) {
            let amount = amount(one.get("amount")).unwrap_or(Amount::ZERO);
            save_entry(db, account, &line(amount)?, "Transaction", || {
                new_transaction(db)
            })?;
            continue;
        }
        let Some(security) = securities.resolve(db, text(one, "security_id"))? else {
            continue;
        };
        // Plaid does not always give a sale a negative number.
        let (shares, paid) = (number(one, "quantity"), number(one, "amount"));
        let shares = if kind == "sell" || paid < 0.0 {
            -shares.abs()
        } else if kind == "buy" || paid > 0.0 {
            shares.abs()
        } else {
            shares
        };
        let price = number(one, "price");
        let currency = filled(one, "iso_currency_code").unwrap_or("USD");
        let (_, trade) = save_entry(
            db,
            account,
            &line(rounded(shares * price))?,
            "Trade",
            || {
                Ok(db.query_row(
                    "INSERT INTO trades (security_id, qty, price, currency, created_at, updated_at)
                     VALUES (?1, 0, 0, ?2, ?3, ?3) RETURNING id",
                    params![security, currency, now()],
                    |row| row.get(0),
                )?)
            },
        )?;
        // Both are kept as ten-thousandths, like money.
        db.execute(
            "UPDATE trades SET security_id = ?2, qty = ?3, price = ?4, currency = ?5, updated_at = ?6 WHERE id = ?1",
            params![trade, security, rounded(shares), rounded(price), currency, now()],
        )?;
    }
    Ok(())
}

/// What the bank says is in the account, on the day of its price.
fn save_holdings(
    db: &Connection,
    account: Id,
    today: Date,
    found: &Value,
    investments: &Investments,
) -> Result<()> {
    let securities = Securities(&investments.securities);
    for one in own(&investments.holdings, found) {
        let Some(security) = securities.resolve(db, text(one, "security_id"))? else {
            continue;
        };
        let date = filled(one, "institution_price_as_of")
            .and_then(|date| date.parse::<Date>().ok())
            .unwrap_or(today);
        let (shares, price) = (number(one, "quantity"), number(one, "institution_price"));
        let currency = filled(one, "iso_currency_code").unwrap_or("USD");
        db.execute(
            "INSERT INTO holdings (account_id, security_id, date, qty, price, amount, currency, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
             ON CONFLICT (account_id, security_id, date, currency)
             DO UPDATE SET qty = ?4, price = ?5, amount = ?6, updated_at = ?8",
            params![
                account,
                security,
                date.to_string(),
                rounded(shares),
                rounded(price),
                rounded(shares * price),
                currency,
                now()
            ],
        )?;
        db.execute(
            "DELETE FROM holdings WHERE account_id = ?1 AND security_id = ?2 AND date > ?3",
            params![account, security, date.to_string()],
        )?;
    }
    Ok(())
}

/// The minimum payment and interest of cards and loans.
fn save_liabilities(
    db: &Connection,
    account: Id,
    found: &Value,
    liabilities: &Value,
) -> Result<()> {
    let one = |name| {
        let list = liabilities.get(name).and_then(Value::as_array);
        list.and_then(|list| own(list, found).next())
    };
    let detail = |table: &str| {
        format!(
            "WHERE id = (SELECT accountable_id FROM accounts WHERE id = ?1 AND accountable_type = '{table}')"
        )
    };
    match (text(found, "type"), text(found, "subtype")) {
        ("credit", "credit card") => {
            if let Some(card) = one("credit") {
                let apr = units(card.pointer("/aprs/0/apr_percentage"), 2);
                db.execute(
                    &format!(
                        "UPDATE credit_cards SET minimum_payment = ?2, apr = ?3, updated_at = ?4 {}",
                        detail("CreditCard")
                    ),
                    params![account, units(card.get("minimum_payment_amount"), 2), apr, now()],
                )?;
            }
        }
        ("loan", "mortgage") => {
            if let Some(mortgage) = one("mortgage") {
                let rate = mortgage.get("interest_rate").unwrap_or(&Value::Null);
                db.execute(
                    &format!(
                        "UPDATE loans SET rate_type = ?2, interest_rate = ?3, updated_at = ?4 {}",
                        detail("Loan")
                    ),
                    params![
                        account,
                        filled(rate, "type"),
                        units(rate.get("percentage"), 3),
                        now()
                    ],
                )?;
            }
        }
        ("loan", "student") => {
            if let Some(loan) = one("student") {
                let date = |name| filled(loan, name)?.parse::<Date>().ok();
                let months = date("origination_date")
                    .zip(date("expected_payoff_date"))
                    .and_then(|(start, end)| start.until(end).ok())
                    .map(|span| span.get_days() / 30);
                db.execute(
                    &format!(
                        "UPDATE loans SET rate_type = 'fixed', interest_rate = ?2, initial_balance = ?3,
                             term_months = ?4, updated_at = ?5 {}",
                        detail("Loan")
                    ),
                    params![
                        account,
                        units(loan.get("interest_rate_percentage"), 3),
                        amount(loan.get("origination_principal_amount")),
                        months,
                        now()
                    ],
                )?;
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The expectations of `category_matcher_test.rb` of the Rails app.
    #[test]
    fn categories_of_plaid_find_those_of_the_household() {
        let names = [
            "Income",
            "Dividend Income",
            "Interest Income",
            "Loan Payments",
            "Fees",
            "Entertainment",
            "Food & Drink",
            "Groceries",
            "Restaurant",
            "Shopping",
            "Clothing",
            "Home",
            "Medical",
            "Personal Care",
            "Transportation",
            "Trips",
            "Services",
            "Car",
            "Giving",
        ];
        let matcher = Matcher(
            names
                .iter()
                .enumerate()
                .map(|(at, name)| {
                    let id = format!("00000000-0000-0000-0000-{at:012}").parse().unwrap();
                    let plain = name
                        .to_lowercase()
                        .replace(|c: char| !c.is_ascii_alphanumeric(), " ");
                    (id, plain)
                })
                .collect(),
        );
        let found = |key: &str| {
            let id = matcher.find(key)?;
            let at = matcher.0.iter().position(|(known, _)| *known == id)?;
            Some(names[at])
        };
        for line in CATEGORIES.lines() {
            let key = line.split('\t').next().unwrap();
            let expected = match key {
                "income_dividends" => Some("Dividend Income"),
                "income_interest_earned" => Some("Interest Income"),
                "food_and_drink_groceries" => Some("Groceries"),
                "food_and_drink_restaurant" => Some("Restaurant"),
                "general_merchandise_clothing_and_accessories" => Some("Clothing"),
                "general_services_automotive" => Some("Car"),
                "government_and_non_profit_donations" => Some("Giving"),
                _ if key.starts_with("government_and_non_profit") => None,
                _ if key.starts_with("income") => Some("Income"),
                _ if key.starts_with("loan_payments") => Some("Loan Payments"),
                _ if key.starts_with("bank_fees") => Some("Fees"),
                _ if key.starts_with("entertainment") => Some("Entertainment"),
                _ if key.starts_with("food_and_drink") => Some("Food & Drink"),
                _ if key.starts_with("general_merchandise") => Some("Shopping"),
                _ if key.starts_with("general_services") => Some("Services"),
                _ if key.starts_with("home_improvement") => Some("Home"),
                _ if key.starts_with("rent_and_utilities") => Some("Home"),
                _ if key.starts_with("medical") => Some("Medical"),
                _ if key.starts_with("personal_care") => Some("Personal Care"),
                _ if key.starts_with("transportation") => Some("Transportation"),
                _ if key.starts_with("travel") => Some("Trips"),
                other => panic!("{other}"),
            };
            assert_eq!(found(key), expected, "{key}");
        }
    }
}
