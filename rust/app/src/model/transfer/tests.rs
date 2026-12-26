//! The first eight are test/models/family/auto_transfer_matchable_test.rb of the Rails app, in the same order.

use super::super::account::Account;
use super::*;

const TODAY: &str = "2026-12-26";
const YESTERDAY: &str = "2026-12-25";

fn id(number: u32) -> Id {
    format!("{number:032x}").parse().unwrap()
}

/// A family with accounts 10 (cash), 11 (credit card) and 12 (loan), and another one with account 20.
struct Household {
    db: Connection,
    next: std::cell::Cell<u32>,
}

const BANK: u32 = 10;
const CARD: u32 = 11;
const LOAN: u32 = 12;
const STRANGER: u32 = 20;

impl Household {
    fn new() -> Self {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(include_str!("../../schema.sql")).unwrap();
        db.pragma_update(None, "foreign_keys", true).unwrap();
        for family in [1, 2] {
            db.execute(
                "INSERT INTO families (id, created_at, updated_at) VALUES (?, '', '')",
                [id(family)],
            )
            .unwrap();
        }
        for (account, family, kind) in [
            (BANK, 1, "Depository"),
            (CARD, 1, "CreditCard"),
            (LOAN, 1, "Loan"),
            (STRANGER, 2, "Depository"),
        ] {
            db.execute(
                "INSERT INTO accounts (id, family_id, name, accountable_type, currency, balance, created_at, updated_at)
                 VALUES (?, ?, ?, ?, 'USD', 0, '', '')",
                params![id(account), id(family), format!("Account {account}"), kind],
            )
            .unwrap();
        }
        Self {
            db,
            next: 100.into(),
        }
    }

    /// Returns the id of the transaction. The entry has the same one.
    fn add(&self, date: &str, account: u32, amount: i64, currency: &str) -> Id {
        let number = self.next.replace(self.next.get() + 1);
        let sql = "INSERT INTO transactions (id, created_at, updated_at) VALUES (?, '', '')";
        self.db.execute(sql, [id(number)]).unwrap();
        self.db
            .execute(
                "INSERT INTO entries (id, account_id, entryable_type, entryable_id, amount, currency, date, name, created_at, updated_at)
                 VALUES (?1, ?2, 'Transaction', ?1, ?3, ?4, ?5, '', ?6, '')",
                params![id(number), id(account), amount * 10_000, currency, date, format!("{number}")],
            )
            .unwrap();
        id(number)
    }

    fn find(&self) -> usize {
        match_all(&self.db, id(1)).unwrap()
    }

    fn pairs(&self) -> Vec<(Id, Id, String)> {
        let sql = "SELECT inflow_transaction_id, outflow_transaction_id, status FROM transfers ORDER BY 1";
        let mut statement = self.db.prepare(sql).unwrap();
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)));
        rows.unwrap().map(Result::unwrap).collect()
    }

    fn kind(&self, transaction: Id) -> String {
        let sql = "SELECT kind FROM transactions WHERE id = ?";
        self.db
            .query_row(sql, [transaction], |row| row.get(0))
            .unwrap()
    }

    fn load_exchange_rates(&self) {
        for (date, rate, inverse) in [
            ("2026-12-22", "1.36", "0.735294"),
            ("2026-12-23", "1.37", "0.729927"),
            ("2026-12-24", "1.38", "0.724638"),
            (YESTERDAY, "1.39", "0.719424"),
            (TODAY, "1.4", "0.714286"),
        ] {
            for (from, to, rate) in [("USD", "CAD", rate), ("CAD", "USD", inverse)] {
                self.db
                    .execute(
                        "INSERT INTO exchange_rates (from_currency, to_currency, date, rate, created_at, updated_at)
                         VALUES (?, ?, ?, ?, '', '')",
                        [from, to, date, rate],
                    )
                    .unwrap();
            }
        }
    }

    fn transfer(&self) -> Transfer {
        let sql = "SELECT id FROM transfers";
        let transfer = self.db.query_row(sql, [], |row| row.get(0)).unwrap();
        Transfer::find(&self.db, id(1), transfer).unwrap().unwrap()
    }

    fn side(&self, entry: Id) -> Side {
        Side::find(&self.db, id(1), entry).unwrap().unwrap()
    }
}

#[test]
fn matches_transfers() {
    let home = Household::new();
    let outflow = home.add(YESTERDAY, BANK, 500, "USD");
    let inflow = home.add(TODAY, CARD, -500, "USD");
    assert_eq!(home.find(), 1);
    assert_eq!(home.pairs(), [(inflow, outflow, "pending".to_owned())]);
    assert_eq!(home.find(), 0, "only once");
}

#[test]
fn matches_transfers_in_other_currencies() {
    let home = Household::new();
    home.load_exchange_rates();
    for (outflow, inflow, matched) in [
        (500, -700, 1),
        // Within the lower and upper bound of 5%.
        (1000, -1330, 1),
        (1500, -2189, 1),
        (1000, -1320, 0),
    ] {
        home.add(YESTERDAY, BANK, outflow, "USD");
        home.add(TODAY, CARD, inflow, "CAD");
        assert_eq!(home.find(), matched, "{outflow} {inflow}");
    }
}

#[test]
fn equal_numbers_in_another_currency_are_no_match() {
    let home = Household::new();
    home.load_exchange_rates();
    let outflow = home.add(YESTERDAY, BANK, 500, "USD");
    home.add(TODAY, CARD, -500, "CAD");
    let inflow = home.add(TODAY, CARD, -500, "USD");
    assert_eq!(home.find(), 1);
    assert_eq!(home.pairs(), [(inflow, outflow, "pending".to_owned())]);
}

#[test]
fn the_closest_dates_win() {
    let home = Household::new();
    let days = [YESTERDAY, TODAY].map(|day| {
        let outflow = home.add(day, BANK, 500, "USD");
        (
            home.add(day, CARD, -500, "USD"),
            outflow,
            "pending".to_owned(),
        )
    });
    assert_eq!(candidates(&home.db, id(1), None).unwrap().len(), 4);
    assert_eq!(home.find(), 2);
    assert_eq!(home.pairs(), days);
}

#[test]
fn rejected_pairs_stay_rejected() {
    let home = Household::new();
    let outflow = home.add(TODAY, BANK, 500, "USD");
    let inflow = home.add(TODAY, CARD, -500, "USD");
    let sql = "INSERT INTO rejected_transfers (inflow_transaction_id, outflow_transaction_id, created_at, updated_at)
               VALUES (?, ?, '', '')";
    home.db.execute(sql, [inflow, outflow]).unwrap();
    assert_eq!(home.find(), 0);
    // Matching by hand still offers it.
    let offered = candidates(&home.db, id(1), Some(inflow)).unwrap();
    assert!(offered.len() == 1 && offered[0].is_rejected);
    // Another inflow is not affected.
    home.add(TODAY, CARD, -500, "USD");
    assert_eq!(home.find(), 1);
}

#[test]
fn accounts_that_are_not_in_use_do_not_count() {
    for (status, matched) in [
        ("disabled", 0),
        ("pending_deletion", 0),
        ("draft", 1),
        ("active", 1),
    ] {
        for account in [BANK, CARD] {
            let home = Household::new();
            home.add(TODAY, BANK, 500, "USD");
            home.add(TODAY, CARD, -500, "USD");
            let sql = "UPDATE accounts SET status = ? WHERE id = ?";
            home.db.execute(sql, params![status, id(account)]).unwrap();
            assert_eq!(home.find(), matched, "{status} {account}");
        }
    }
}

#[test]
fn four_days_apart_at_most() {
    for (date, matched) in [
        ("2026-12-16", 0),
        ("2026-12-21", 0),
        ("2026-12-22", 1),
        ("2026-12-30", 1),
        ("2026-12-31", 0),
    ] {
        let home = Household::new();
        home.add(date, BANK, 500, "USD");
        home.add(TODAY, CARD, -500, "USD");
        assert_eq!(home.find(), matched, "{date}");
    }
}

#[test]
fn a_missing_exchange_rate_is_no_match() {
    let home = Household::new();
    home.load_exchange_rates();
    home.add(TODAY, BANK, 500, "USD");
    home.add(TODAY, CARD, -700, "GBP");
    // The rate of the day of the outflow is needed, not another one.
    home.add("2026-12-27", BANK, 500, "USD");
    home.add("2026-12-27", CARD, -700, "CAD");
    home.db
        .execute("DELETE FROM exchange_rates WHERE date = ?", [TODAY])
        .unwrap();
    assert_eq!(home.find(), 0);
}

#[test]
fn only_exact_amounts_between_accounts_of_one_family() {
    let home = Household::new();
    home.add(TODAY, BANK, 500, "USD");
    home.add(TODAY, BANK, -500, "USD");
    home.add(TODAY, STRANGER, -500, "USD");
    home.add(TODAY, CARD, -499, "USD");
    home.add(TODAY, CARD, 501, "USD");
    assert_eq!(home.find(), 0);
}

#[test]
fn the_kind_depends_on_the_account_that_pays() {
    for (from, kind) in [
        (BANK, "funds_movement"),
        (CARD, "cc_payment"),
        (LOAN, "loan_payment"),
    ] {
        let home = Household::new();
        let outflow = home.add(TODAY, from, 500, "USD");
        let to = if from == BANK { CARD } else { BANK };
        let inflow = home.add(TODAY, to, -500, "USD");
        assert_eq!(home.find(), 1);
        assert_eq!(home.kind(inflow), "funds_movement");
        assert_eq!(home.kind(outflow), kind);
    }
}

#[test]
fn a_transaction_is_used_once() {
    let home = Household::new();
    let outflow = home.add(TODAY, BANK, 500, "USD");
    let first = home.add(TODAY, CARD, -500, "USD");
    home.add(TODAY, LOAN, -500, "USD");
    assert_eq!(home.find(), 1);
    // Of two that are equally close, the older one.
    assert_eq!(home.pairs(), [(first, outflow, "pending".to_owned())]);
    assert_eq!(home.find(), 0);
}

#[test]
fn confirming_rejecting_and_removing() {
    let home = Household::new();
    let outflow = home.add(TODAY, CARD, 500, "USD");
    let inflow = home.add(TODAY, BANK, -500, "USD");
    home.find();
    assert!(!home.transfer().is_confirmed);
    assert_eq!(home.transfer().name(), "Transfer to Account 10");
    home.transfer().set_notes(&home.db, "Rent").unwrap();
    home.transfer().confirm(&home.db).unwrap();
    assert!(home.transfer().is_confirmed);
    assert_eq!(home.transfer().notes, "Rent");
    let other_family = Transfer::find(&home.db, id(2), home.transfer().id).unwrap();
    assert!(other_family.is_none());

    // Removing alone does not remember anything, so it is found again.
    home.transfer().remove(&home.db).unwrap();
    assert_eq!(
        [home.kind(inflow), home.kind(outflow)],
        ["standard", "standard"]
    );
    assert_eq!(home.find(), 1);
    home.transfer().reject(&home.db).unwrap();
    assert_eq!(
        [home.kind(inflow), home.kind(outflow)],
        ["standard", "standard"]
    );
    assert_eq!(home.find(), 0);

    // Somebody changes their mind, twice.
    let (one, other) = (home.side(outflow), home.side(inflow));
    assert_eq!(connect(&home.db, &one, &other).unwrap(), Ok(()));
    assert!(home.transfer().is_confirmed);
    assert_eq!(home.kind(outflow), "cc_payment");
    home.transfer().reject(&home.db).unwrap();
    assert!(home.pairs().is_empty());
}

#[test]
fn matching_by_hand_has_rules() {
    let home = Household::new();
    let outflow = home.side(home.add(TODAY, BANK, 500, "USD"));
    for (date, account, amount, currency, answer) in [
        (
            TODAY,
            BANK,
            -500,
            "USD",
            Err("Must be from different accounts"),
        ),
        (TODAY, CARD, -400, "USD", Err("Must have opposite amounts")),
        (TODAY, CARD, 500, "USD", Err("Must have opposite amounts")),
        (TODAY, CARD, 5, "EUR", Err("Must have opposite amounts")),
        (
            "2026-12-21",
            CARD,
            -500,
            "USD",
            Err("Must be within 4 days"),
        ),
        // Somebody who chooses it knows better than the exchange rate.
        (TODAY, CARD, -5, "EUR", Ok(())),
        (
            TODAY,
            CARD,
            -500,
            "USD",
            Err("Already part of another transfer"),
        ),
    ] {
        let other = home.side(home.add(date, account, amount, currency));
        let result = connect(&home.db, &outflow, &other).unwrap();
        assert_eq!(result, answer, "{date} {account} {amount} {currency}");
    }
    assert_eq!(home.pairs().len(), 1);
}

#[test]
fn the_missing_half_can_be_added() {
    for (amount, name, from) in [
        (500, "Transfer to Account 12", BANK),
        (-500, "Transfer to Account 10", LOAN),
    ] {
        let home = Household::new();
        let one = home.side(home.add(YESTERDAY, BANK, amount, "EUR"));
        let target = Account::find(&home.db, id(1), id(LOAN)).unwrap().unwrap();
        assert_eq!(
            connect_new(&home.db, &one, &one.account).unwrap(),
            Err("Must be from different accounts")
        );
        assert_eq!(connect_new(&home.db, &one, &target).unwrap(), Ok(()));
        assert_eq!(connect_new(&home.db, &one, &target).unwrap(), Err(TAKEN));
        let transfer = home.transfer();
        assert!(transfer.is_confirmed);
        assert_eq!(transfer.outflow.account.id, id(from));
        let new = if amount > 0 {
            &transfer.inflow
        } else {
            &transfer.outflow
        };
        assert_eq!((new.name.as_str(), new.currency.as_str()), (name, "EUR"));
        assert_eq!((new.amount, new.date), (-one.amount, one.date));
        let kind = if from == LOAN {
            "loan_payment"
        } else {
            "funds_movement"
        };
        assert_eq!(home.kind(transfer.outflow.transaction), kind);
    }
}
