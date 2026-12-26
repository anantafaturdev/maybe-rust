//! Accounts and their kinds.

use rusqlite::{Connection, OptionalExtension, params};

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
    /// In "New cash".
    pub singular: &'static str,
    pub color: &'static str,
    pub is_liability: bool,
    /// Values and labels.
    subtypes: &'static [(&'static str, &'static str)],
}

/// In the order in which they are shown.
pub const KINDS: [Kind; 10] = [
    Kind {
        name: "Depository",
        key: "depository",
        path: "depositories",
        title: "Cash",
        singular: "cash",
        color: "#875BF7",
        is_liability: false,
        subtypes: &[
            ("checking", "Checking"),
            ("savings", "Savings"),
            ("hsa", "HSA"),
            ("cd", "CD"),
            ("money_market", "MM"),
        ],
    },
    Kind {
        name: "Investment",
        key: "investment",
        path: "investments",
        title: "Investments",
        singular: "investment",
        color: "#1570EF",
        is_liability: false,
        subtypes: &[
            ("brokerage", "Brokerage"),
            ("pension", "Pension"),
            ("retirement", "Retirement"),
            ("401k", "401(k)"),
            ("roth_401k", "Roth 401(k)"),
            ("529_plan", "529 Plan"),
            ("hsa", "HSA"),
            ("mutual_fund", "Mutual Fund"),
            ("ira", "IRA"),
            ("roth_ira", "Roth IRA"),
            ("angel", "Angel"),
        ],
    },
    Kind {
        name: "Crypto",
        key: "crypto",
        path: "cryptos",
        title: "Crypto",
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
        singular: "property",
        color: "#06AED4",
        is_liability: false,
        subtypes: &[
            ("single_family_home", "Single Family Home"),
            ("multi_family_home", "Multi-Family Home"),
            ("condominium", "Condo"),
            ("townhouse", "Townhouse"),
            ("investment_property", "Investment Property"),
            ("second_home", "Second Home"),
        ],
    },
    Kind {
        name: "Vehicle",
        key: "vehicle",
        path: "vehicles",
        title: "Vehicles",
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
        singular: "credit card",
        color: "#F13636",
        is_liability: true,
        subtypes: &[("credit_card", "Credit Card")],
    },
    Kind {
        name: "Loan",
        key: "loan",
        path: "loans",
        title: "Loans",
        singular: "loan",
        color: "#D444F1",
        is_liability: true,
        subtypes: &[
            ("mortgage", "Mortgage"),
            ("student", "Student"),
            ("auto", "Auto"),
            ("other", "Other"),
        ],
    },
    Kind {
        name: "OtherLiability",
        key: "other_liability",
        path: "other_liabilities",
        title: "Other Liabilities",
        singular: "other liability",
        color: "#737373",
        is_liability: true,
        subtypes: &[],
    },
];

impl Kind {
    pub fn by_name(name: &str) -> Option<&'static Self> {
        KINDS.iter().find(|kind| kind.name == name)
    }

    pub fn by_key(key: &str) -> Option<&'static Self> {
        KINDS.iter().find(|kind| kind.key == key)
    }

    fn label(&self, subtype: Option<&str>) -> &'static str {
        let known = self.subtypes.iter().find(|(key, _)| Some(*key) == subtype);
        known.map_or(self.title, |(_, label)| label)
    }
}

/// All accounts of all households.
pub fn ids(db: &Connection) -> Result<Vec<Id>> {
    let mut statement = db.prepare("SELECT id FROM accounts ORDER BY id")?;
    let rows = statement.query_map([], |row| row.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub struct Account {
    pub id: Id,
    pub name: String,
    pub kind: &'static Kind,
    /// Such as "Savings", or the title of the kind.
    pub label: &'static str,
    pub currency: String,
    pub balance: Amount,
}

impl Account {
    /// The accounts of a household that count, by name. Leaves out those that were disabled or are being deleted.
    pub fn visible_in(db: &Connection, family: Id) -> Result<Vec<Self>> {
        let mut statement = db.prepare(
            "SELECT id, coalesce(name, ''), accountable_type, subtype, coalesce(currency, 'USD'), coalesce(balance, 0)
             FROM accounts WHERE family_id = ? AND status IN ('draft', 'active')
             ORDER BY name COLLATE NOCASE, id",
        )?;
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
        let sql = "SELECT id, coalesce(name, ''), accountable_type, subtype, coalesce(currency, 'USD'), coalesce(balance, 0)
                   FROM accounts WHERE family_id = ? AND id = ?";
        let found = db
            .query_row(sql, params![family, id], Self::from_row)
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
        Ok(Some(Self {
            id: row.get(0)?,
            name: row.get(1)?,
            kind,
            label: kind.label(subtype.as_deref()),
            currency: row.get(4)?,
            balance: row.get(5)?,
        }))
    }

    /// For the coloured circle in front of the name.
    pub fn initial(&self) -> String {
        self.name.chars().take(1).collect()
    }
}
