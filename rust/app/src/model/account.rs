//! Accounts and their kinds.

use jiff::civil::Date;
use rusqlite::{Connection, OptionalExtension, params};

use super::details::Details;
use super::{now, valuation};
use crate::error::Result;
use crate::id::Id;
use crate::money::Amount;

/// One of the ten kinds of accounts.
#[derive(Debug, PartialEq)]
pub struct Kind {
    /// In the database.
    pub name: &'static str,
    /// In addresses and ids.
    pub key: &'static str,
    /// In the address of the form for a new account.
    pub path: &'static str,
    pub title: &'static str,
    /// The title for a single one.
    pub one: &'static str,
    pub icon: &'static str,
    /// In "New cash".
    pub singular: &'static str,
    pub color: &'static str,
    pub is_liability: bool,
    /// Values, short labels and long ones.
    pub subtypes: &'static [(&'static str, &'static str, &'static str)],
}

/// In the order in which they are shown. Half of them cannot be added any more, but accounts that are in the database
/// still count and can be looked at.
pub const KINDS: [Kind; 10] = [
    Kind {
        name: "Depository",
        key: "depository",
        path: "depositories",
        title: "Cash",
        one: "Cash",
        icon: "landmark",
        singular: "cash",
        color: "#875BF7",
        is_liability: false,
        subtypes: &[
            ("checking", "Checking", "Checking"),
            ("savings", "Savings", "Savings"),
            ("hsa", "HSA", "Health Savings Account"),
            ("cd", "CD", "Certificate of Deposit"),
            ("money_market", "MM", "Money Market"),
        ],
    },
    Kind {
        name: "Investment",
        key: "investment",
        path: "investments",
        title: "Investments",
        one: "Investment",
        icon: "line-chart",
        singular: "investment",
        color: "#1570EF",
        is_liability: false,
        subtypes: &[
            ("brokerage", "Brokerage", "Brokerage"),
            ("pension", "Pension", "Pension"),
            ("retirement", "Retirement", "Retirement"),
            ("401k", "401(k)", "401(k)"),
            ("roth_401k", "Roth 401(k)", "Roth 401(k)"),
            ("529_plan", "529 Plan", "529 Plan"),
            ("hsa", "HSA", "Health Savings Account"),
            ("mutual_fund", "Mutual Fund", "Mutual Fund"),
            ("ira", "IRA", "Traditional IRA"),
            ("roth_ira", "Roth IRA", "Roth IRA"),
            ("angel", "Angel", "Angel"),
        ],
    },
    Kind {
        name: "Crypto",
        key: "crypto",
        path: "cryptos",
        title: "Crypto",
        one: "Crypto",
        icon: "bitcoin",
        singular: "crypto",
        color: "#737373",
        is_liability: false,
        subtypes: &[],
    },
    Kind {
        name: "Etf",
        key: "etf",
        path: "etfs",
        title: "ETF",
        one: "ETF",
        icon: "trending-up",
        singular: "etf",
        color: "#2563EB",
        is_liability: false,
        subtypes: &[],
    },
    Kind {
        name: "Property",
        key: "property",
        path: "properties",
        title: "Properties",
        one: "Property",
        icon: "home",
        singular: "property",
        color: "#06AED4",
        is_liability: false,
        subtypes: &[
            (
                "single_family_home",
                "Single Family Home",
                "Single Family Home",
            ),
            (
                "multi_family_home",
                "Multi-Family Home",
                "Multi-Family Home",
            ),
            ("condominium", "Condo", "Condominium"),
            ("townhouse", "Townhouse", "Townhouse"),
            (
                "investment_property",
                "Investment Property",
                "Investment Property",
            ),
            ("second_home", "Second Home", "Second Home"),
        ],
    },
    Kind {
        name: "Vehicle",
        key: "vehicle",
        path: "vehicles",
        title: "Vehicles",
        one: "Vehicle",
        icon: "car-front",
        singular: "vehicle",
        color: "#F23E94",
        is_liability: false,
        subtypes: &[],
    },
    Kind {
        name: "OtherAsset",
        key: "other_asset",
        path: "other_assets",
        title: "Other Assets",
        one: "Other Asset",
        icon: "plus",
        singular: "other asset",
        color: "#12B76A",
        is_liability: false,
        subtypes: &[],
    },
    Kind {
        name: "CreditCard",
        key: "credit_card",
        path: "credit_cards",
        title: "Credit Cards",
        one: "Credit Card",
        icon: "credit-card",
        singular: "credit card",
        color: "#F13636",
        is_liability: true,
        subtypes: &[("credit_card", "Credit Card", "Credit Card")],
    },
    Kind {
        name: "Loan",
        key: "loan",
        path: "loans",
        title: "Loans",
        one: "Loan",
        icon: "hand-coins",
        singular: "loan",
        color: "#D444F1",
        is_liability: true,
        subtypes: &[
            ("mortgage", "Mortgage", "Mortgage"),
            ("student", "Student", "Student Loan"),
            ("auto", "Auto", "Auto Loan"),
            ("other", "Other", "Other Loan"),
        ],
    },
    Kind {
        name: "OtherLiability",
        key: "other_liability",
        path: "other_liabilities",
        title: "Other Liabilities",
        one: "Other Liability",
        icon: "minus",
        singular: "other liability",
        color: "#737373",
        is_liability: true,
        subtypes: &[],
    },
];

impl Kind {
    /// Those that can be added and changed.
    pub fn offered() -> impl Iterator<Item = &'static Self> {
        KINDS.iter().filter(|kind| kind.is_offered())
    }

    pub fn is_offered(&self) -> bool {
        matches!(
            self.name,
            "Depository" | "Investment" | "Crypto" | "Etf" | "CreditCard"
        )
    }

    pub fn by_name(name: &str) -> Option<&'static Self> {
        KINDS.iter().find(|kind| kind.name == name)
    }

    pub fn by_key(key: &str) -> Option<&'static Self> {
        KINDS.iter().find(|kind| kind.key == key)
    }

    /// Only those that have forms.
    pub fn by_path(path: &str) -> Option<&'static Self> {
        Self::offered().find(|kind| kind.path == path)
    }

    /// In messages, such as "Credit card account created".
    pub fn in_message(&self) -> String {
        if self.name == "Etf" {
            return "ETF".into();
        }
        let words = self.key.replace('_', " ");
        let (first, rest) = words.split_at_checked(1).unwrap_or(("", ""));
        format!("{}{rest}", first.to_uppercase())
    }

    fn label(&self, subtype: Option<&str>) -> &'static str {
        let known = self.subtypes.iter().find(|(key, ..)| Some(*key) == subtype);
        known.map_or(self.title, |(_, label, _)| label)
    }

    fn long_label(&self, subtype: Option<&str>) -> &'static str {
        let known = self.subtypes.iter().find(|(key, ..)| Some(*key) == subtype);
        known.map_or(self.title, |(.., label)| label)
    }

    /// Whether the balance is only cash, so that it follows from the transactions.
    pub fn is_cash(&self) -> bool {
        matches!(self.name, "Depository" | "CreditCard")
    }

    /// The account can hold securities. Purchases and sales are only in data from the Rails app.
    pub fn has_trades(&self) -> bool {
        self.name == "Investment"
    }
}

/// All accounts of all households.
pub fn ids(db: &Connection) -> Result<Vec<Id>> {
    let mut statement = db.prepare("SELECT id FROM accounts ORDER BY id")?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    /// A property that somebody began to enter in the Rails app.
    Draft,
    Active,
    /// Turned off: it counts nowhere.
    Disabled,
    Deleting,
}

pub struct Account {
    pub id: Id,
    pub name: String,
    pub kind: &'static Kind,
    /// The row with the details of this kind.
    pub detail: Option<Id>,
    pub subtype: Option<String>,
    /// Such as "Savings", or the title of the kind.
    pub label: &'static str,
    pub currency: String,
    pub balance: Amount,
    /// The part of the balance that is not invested.
    pub cash: Amount,
    pub status: Status,
    /// Belongs to a bank connection, which decides about its balance and its transactions.
    pub is_linked: bool,
    /// Has a picture of its own.
    pub has_logo: bool,
}

/// The columns that `Account::from_row` reads.
const COLUMNS: &str = "id, coalesce(name, ''), accountable_type, subtype, coalesce(currency, 'USD'), coalesce(balance, 0),
    coalesce(cash_balance, 0), status, plaid_account_id IS NOT NULL, accountable_id,
    EXISTS (SELECT 1 FROM active_storage_attachments a
            WHERE a.record_type = 'Account' AND a.record_id = accounts.id AND a.name = 'logo')";

/// What somebody typed into the form for a new account.
pub struct New<'a> {
    pub kind: &'static Kind,
    pub name: &'a str,
    pub subtype: Option<&'a str>,
    pub currency: &'a str,
    pub balance: Amount,
    pub details: &'a Details,
}

/// Adds an account that starts two years ago with its balance. Its balances have to be calculated afterwards.
pub fn create(db: &Connection, family: Id, today: Date, new: &New<'_>) -> Result<Id> {
    let detail = new.details.insert(db)?;
    let id = db.query_row(
        "INSERT INTO accounts (family_id, name, subtype, accountable_type, accountable_id, balance, cash_balance, currency,
             status, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7, 'active', ?8, ?8) RETURNING id",
        params![
            family,
            new.name,
            new.subtype,
            new.kind.name,
            detail,
            new.balance,
            new.currency,
            now()
        ],
        |row| row.get(0),
    )?;
    lock(
        db,
        "accounts",
        id,
        &["name", "subtype", "balance", "currency"],
    )?;
    let account = Account::find(db, family, id)?.ok_or("the new account is gone")?;
    valuation::set_opening(db, &account, new.balance, today)?;
    Ok(id)
}

/// Remembers that a person decided about these columns, so that nothing automatic changes them.
pub fn lock(db: &Connection, table: &'static str, id: Id, columns: &[&str]) -> Result<()> {
    let mut statement = db.prepare_cached(&format!(
        "UPDATE {table} SET locked_attributes = json_set(coalesce(locked_attributes, '{{}}'), '$.' || ?2,
             strftime('%Y-%m-%dT%H:%M:%fZ', 'now')) WHERE id = ?1"
    ))?;
    for column in columns {
        statement.execute(params![id, column])?;
    }
    Ok(())
}

/// Accounts that somebody can add transactions to.
pub fn manual_accounts(db: &Connection, family: Id) -> Result<Vec<Account>> {
    let mut accounts = Account::visible_in(db, family)?;
    accounts.retain(|account| !account.is_linked);
    Ok(accounts)
}

impl Account {
    /// The accounts of a household that count, by name. Leaves out those that were disabled or are being deleted.
    pub fn visible_in(db: &Connection, family: Id) -> Result<Vec<Self>> {
        Self::list(db, family, "status IN ('draft', 'active')")
    }

    /// Also those that do not count.
    pub fn all_in(db: &Connection, family: Id) -> Result<Vec<Self>> {
        Self::list(db, family, "true")
    }

    fn list(db: &Connection, family: Id, condition: &'static str) -> Result<Vec<Self>> {
        let mut statement = db.prepare(&format!(
            "SELECT {COLUMNS} FROM accounts WHERE family_id = ? AND {condition} ORDER BY name COLLATE NOCASE, id"
        ))?;
        let rows = statement.query_map([family], Self::from_row)?;
        let accounts: Vec<Option<Self>> = rows.collect::<rusqlite::Result<_>>()?;
        Ok(accounts.into_iter().flatten().collect())
    }

    pub fn any(db: &Connection, family: Id) -> Result<bool> {
        let sql = "SELECT EXISTS (SELECT 1 FROM accounts WHERE family_id = ?)";
        Ok(db.query_row(sql, [family], |row| row.get(0))?)
    }

    /// Any account of the household, also a disabled one.
    pub fn find(db: &Connection, family: Id, id: Id) -> Result<Option<Self>> {
        let sql = format!("SELECT {COLUMNS} FROM accounts WHERE family_id = ? AND id = ?");
        let found = db
            .query_row(&sql, params![family, id], Self::from_row)
            .optional()?;
        Ok(found.flatten())
    }

    /// None if the kind is unknown, which the Rails app does not allow.
    fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Option<Self>> {
        let name: Option<String> = row.get(2)?;
        let Some(kind) = name.as_deref().and_then(Kind::by_name) else {
            return Ok(None);
        };
        let subtype: Option<String> = row.get(3)?;
        let status: Option<String> = row.get(7)?;
        Ok(Some(Self {
            id: row.get(0)?,
            name: row.get(1)?,
            kind,
            label: kind.label(subtype.as_deref()),
            subtype,
            currency: row.get(4)?,
            balance: row.get(5)?,
            cash: row.get(6)?,
            status: match status.as_deref() {
                Some("draft") => Status::Draft,
                Some("disabled") => Status::Disabled,
                Some("pending_deletion") => Status::Deleting,
                _ => Status::Active,
            },
            is_linked: row.get(8)?,
            detail: row.get(9)?,
            has_logo: row.get(10)?,
        }))
    }

    /// For the coloured circle in front of the name.
    pub fn initial(&self) -> String {
        self.name.chars().take(1).collect()
    }

    pub fn long_label(&self) -> &'static str {
        self.kind.long_label(self.subtype.as_deref())
    }

    /// The page with the form to change it.
    pub fn edit_path(&self) -> String {
        format!("/{}/{}/edit", self.kind.path, self.id)
    }

    pub fn set_status(&self, db: &Connection, status: &'static str) -> Result<()> {
        db.execute(
            "UPDATE accounts SET status = ?2, updated_at = ?3 WHERE id = ?1",
            params![self.id, status, now()],
        )?;
        Ok(())
    }

    /// Changes what somebody typed into the form. The balance is a matter of `valuation::set_current`.
    pub fn update(
        &self,
        db: &Connection,
        name: &str,
        subtype: Option<&str>,
        details: &Details,
    ) -> Result<()> {
        db.execute(
            "UPDATE accounts SET name = ?2, subtype = ?3, updated_at = ?4 WHERE id = ?1",
            params![self.id, name, subtype, now()],
        )?;
        if self.name != name {
            lock(db, "accounts", self.id, &["name"])?;
        }
        if self.subtype.as_deref() != subtype {
            lock(db, "accounts", self.id, &["subtype"])?;
        }
        match self.detail {
            Some(detail) => details.save(db, detail),
            None => Ok(()),
        }
    }

    /// Deletes the account with everything in it. A transaction in another account that was one half of a transfer
    /// stays.
    pub fn delete(&self, db: &Connection) -> Result<()> {
        const TRANSACTIONS: &str = "SELECT entryable_id FROM entries WHERE account_id = ?1 AND entryable_type = 'Transaction'";
        for sql in [
            // An email that was imported once is not imported again.
            "UPDATE gmail_messages SET entry_id = NULL WHERE entry_id IN (SELECT id FROM entries WHERE account_id = ?1)",
            &format!("DELETE FROM taggings WHERE taggable_type = 'Transaction' AND taggable_id IN ({TRANSACTIONS})"),
            &format!(
                "DELETE FROM rejected_transfers
                 WHERE inflow_transaction_id IN ({TRANSACTIONS}) OR outflow_transaction_id IN ({TRANSACTIONS})"
            ),
            &format!(
                "DELETE FROM transfers
                 WHERE inflow_transaction_id IN ({TRANSACTIONS}) OR outflow_transaction_id IN ({TRANSACTIONS})"
            ),
            &format!("DELETE FROM transactions WHERE id IN ({TRANSACTIONS})"),
            "DELETE FROM trades
             WHERE id IN (SELECT entryable_id FROM entries WHERE account_id = ?1 AND entryable_type = 'Trade')",
            "DELETE FROM valuations
             WHERE id IN (SELECT entryable_id FROM entries WHERE account_id = ?1 AND entryable_type = 'Valuation')",
            "DELETE FROM entries WHERE account_id = ?1",
            "DELETE FROM holdings WHERE account_id = ?1",
            "DELETE FROM balances WHERE account_id = ?1",
            "DELETE FROM import_mappings WHERE mappable_type = 'Account' AND mappable_id = ?1",
            "UPDATE syncs SET parent_id = NULL
             WHERE parent_id IN (SELECT id FROM syncs WHERE syncable_type = 'Account' AND syncable_id = ?1)",
            "DELETE FROM syncs WHERE syncable_type = 'Account' AND syncable_id = ?1",
            "DELETE FROM active_storage_attachments WHERE record_type = 'Account' AND record_id = ?1",
            "DELETE FROM accounts WHERE id = ?1",
        ] {
            db.execute(sql, [self.id])?;
        }
        if let Some(detail) = self.detail {
            db.execute(
                "DELETE FROM addresses WHERE addressable_type = ?1 AND addressable_id = ?2",
                params![self.kind.name, detail],
            )?;
            db.execute(
                &format!("DELETE FROM {} WHERE id = ?", self.kind.path),
                [detail],
            )?;
        }
        Ok(())
    }
}
