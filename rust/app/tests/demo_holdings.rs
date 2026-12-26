//! Calculates the holdings of the demo data (`rust/reference`) and compares them with those that Rails stored.
//! Skipped when that stack is not running.

mod demo;

use app::db::{Database, Pool};
use app::import::{check, import};
use app::model::holding::{Changes, update_all};
use jiff::civil::{Date, date};

/// The day on which Rails calculated the demo data.
const TODAY: Date = date(2026, 12, 26);

#[test]
fn every_row_is_the_one_that_rails_stored() {
    let Some(source) = demo::demo() else { return };
    let file = demo::new_file("holdings.sqlite3");
    assert!(import(&source, &file).unwrap().passed());

    let calculate = || {
        let db = Pool::new(Database::open(&file).unwrap());
        update_all(&db, TODAY).unwrap()
    };
    let expected = Changes {
        accounts: 30,
        rows: 7_073,
        ..Changes::default()
    };
    assert_eq!(calculate(), expected);

    // Again, but now every value has to be written. The rows keep their ids, by which `check` finds them. Only what
    // the bank reports today, two securities in one account, cannot be calculated.
    let db = Database::open(&file).unwrap();
    // Prices of the linked account stay, because on days without another price its stored ones count.
    let wrong = format!(
        "UPDATE holdings SET qty = 7, amount = 7,
             price = iif(account_id IN (SELECT id FROM accounts WHERE plaid_account_id IS NULL), 7, price)
         WHERE {}",
        demo::CALCULATED
    );
    assert_eq!(db.writer.execute(&wrong, []).unwrap(), 7_071);
    db.close().unwrap();
    let expected = Changes {
        changed: 7_071,
        ..expected
    };
    assert_eq!(calculate(), expected);

    let report = check(&source, &file).unwrap();
    for table in &report.tables {
        if table.name == "holdings" {
            assert_eq!((table.missing, table.extra), (0, 0));
            let different: Vec<_> = table.different.iter().collect();
            assert_eq!(different, [(&"updated_at".to_owned(), &7_071)]);
        } else {
            assert!(table.passed(), "{}", table.name);
        }
    }
}
