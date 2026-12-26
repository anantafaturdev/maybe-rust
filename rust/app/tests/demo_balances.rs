//! Calculates the balances of the demo data (`rust/reference`) and compares them with those that Rails stored.
//! Skipped when that stack is not running.

mod demo;

use app::db::{Database, Pool};
use app::import::{check, import};
use app::model::balance::{Changes, update_all};
use jiff::civil::{Date, date};

/// The day on which Rails calculated the demo data.
const TODAY: Date = date(2026, 12, 26);

/// One account, "Closed Savings", was never calculated by Rails, because nothing in it changed since it was made.
/// When Rails does calculate it, it finds the same: 100 dollars on its only day.
const MISSING: &str =
    "SELECT b.date || ' ' || b.end_balance || ' ' || a.balance || ' ' || a.cash_balance
    FROM balances b JOIN accounts a ON a.id = b.account_id WHERE a.name = 'Closed Savings'";

#[test]
fn every_row_is_the_one_that_rails_stored() {
    let Some(source) = demo::demo() else { return };
    let file = demo::new_file("balances.sqlite3");
    assert!(import(&source, &file).unwrap().passed());

    let calculate = || {
        let db = Pool::new(Database::open(&file).unwrap());
        update_all(&db, TODAY, false).unwrap()
    };
    let expected = Changes {
        accounts: 30,
        days: 31_368,
        new: 1,
        changed: 0,
        removed: 0,
        totals: 1,
    };
    assert_eq!(calculate(), expected);

    // Again, but now every value has to be written. The rows keep their ids, by which `check` finds them.
    let db = Database::open(&file).unwrap();
    let added: String = db.writer.query_row(MISSING, [], |row| row.get(0)).unwrap();
    assert_eq!(added, "2026-06-09 1000000 1000000 1000000");
    let wrong = "UPDATE balances SET balance = 7, cash_balance = 7, start_cash_balance = 7, start_non_cash_balance = 7,
        cash_inflows = 7, cash_outflows = 7, non_cash_inflows = 7, non_cash_outflows = 7, net_market_flows = 7,
        cash_adjustments = 7, non_cash_adjustments = 7, flows_factor = -flows_factor";
    assert_eq!(db.writer.execute(wrong, []).unwrap(), 31_368);
    db.close().unwrap();
    assert_eq!(
        calculate(),
        Changes {
            changed: 31_368,
            new: 0,
            totals: 0,
            ..expected
        }
    );

    let report = check(&source, &file).unwrap();
    let different: Vec<_> = report
        .tables
        .iter()
        .filter(|table| !table.passed())
        .map(|table| {
            let columns: Vec<_> = table
                .different
                .iter()
                .map(|(name, count)| (name.as_str(), *count))
                .collect();
            (table.name.as_str(), table.missing, table.extra, columns)
        })
        .collect();
    assert_eq!(
        different,
        [
            (
                "accounts",
                0,
                0,
                vec![("cash_balance", 1), ("updated_at", 1)]
            ),
            ("balances", 0, 1, vec![("updated_at", 31_367)]),
        ]
    );
}
