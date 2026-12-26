//! The numbers of the home page, for the demo data of the reference stack (`rust/reference`). Skipped when that stack
//! is not running.

mod demo;

use app::db::{Database, Pool};
use app::id::Id;
use app::import::import;
use app::model::account::Account;
use app::model::balance_sheet::BalanceSheet;
use app::model::cashflow::Cashflow;
use app::model::family::Family;
use app::model::period::{PERIODS, Period};
use app::model::series::Series;
use app::model::sync;
use app::money::Currency;
use rusqlite::{Connection, params};

/// The last day with balances in the demo data.
const TODAY: &str = "2026-12-26";

/// What the Rails app shows for the same data.
struct Expected {
    family: &'static str,
    net_worth: &'static str,
    groups: &'static [(&'static str, &'static str, &'static str)],
    /// The end and the change of the chart of 30 days.
    chart: [&'static str; 3],
    /// Income and expenses of 30 days, and how many categories they have.
    cashflow: (&'static str, usize, &'static str, usize),
}

const EXPECTED: [Expected; 2] = [
    Expected {
        family: "Demo Family",
        net_worth: "$744,617.11",
        groups: &[
            ("Cash", "$152,900.48", "15.35%"),
            ("Investments", "$465,393.18", "46.71%"),
            ("Crypto", "$3,500.00", "0.35%"),
            ("Properties", "$350,000.00", "35.13%"),
            ("Vehicles", "$22,500.00", "2.26%"),
            ("Other Assets", "$2,000.00", "0.20%"),
            ("Credit Cards", "$5,926.55", "2.35%"),
            ("Loans", "$244,950.00", "97.33%"),
            ("Other Liabilities", "$800.00", "0.32%"),
        ],
        chart: ["$744,683.11", "$381,964.49", "105.3%"],
        cashflow: ("$34,043.42", 4, "$25,890.35", 11),
    },
    Expected {
        family: "Keluarga Demo",
        net_worth: "Rp321.069.199,50",
        groups: &[
            ("Cash", "Rp117.277.199,50", "36.96%"),
            ("Crypto", "Rp80.000.000,00", "25.21%"),
            ("ETF", "Rp120.040.000,00", "37.83%"),
            ("Credit Cards", "-Rp3.752.000,00", "100.00%"),
        ],
        chart: ["Rp321.069.199,50", "Rp6.773.699,50", "2.2%"],
        cashflow: ("Rp12.500.000,00", 1, "Rp6.075.300,50", 5),
    },
];

#[test]
fn numbers_are_those_of_the_balances() {
    let Some(source) = demo::demo() else { return };
    let file = demo::new_file("dashboard.sqlite3");
    assert!(import(&source, &file).unwrap().passed());
    let today = TODAY.parse().unwrap();
    // Without the balances and holdings that Rails calculated.
    let db = Database::open(&file).unwrap();
    let delete = format!(
        "DELETE FROM balances; DELETE FROM holdings WHERE {}",
        demo::CALCULATED
    );
    db.writer.execute_batch(&delete).unwrap();
    let db = Pool::new(db);
    let done = sync::update_missing(&db, today).unwrap().unwrap();
    assert_eq!((done.holdings.new, done.balances.new), (7_071, 31_368));
    assert_eq!(sync::update_missing(&db, today).unwrap(), None);
    drop(db);
    let db = Database::open(&file).unwrap().writer;

    for expected in &EXPECTED {
        let sql = "SELECT id FROM families WHERE name = ?";
        let id: Id = db
            .query_row(sql, [expected.family], |row| row.get(0))
            .unwrap();
        let family = Family::find(&db, id).unwrap();
        let currency = Currency::new(&family.currency, &family.locale);

        let sheet = BalanceSheet::load(&db, &family, today).unwrap();
        assert_eq!(sheet.net_worth().format(&currency), expected.net_worth);
        let groups: Vec<_> = sheet
            .sides()
            .iter()
            .flat_map(|(.., side)| &side.groups)
            .map(|group| {
                (
                    group.kind.title,
                    group.total_text.clone(),
                    group.weight.format(2),
                )
            })
            .collect();
        let wanted = expected.groups.iter();
        let wanted: Vec<_> = wanted
            .map(|(name, total, weight)| (*name, (*total).to_owned(), (*weight).to_owned()))
            .collect();
        assert_eq!(groups, wanted);

        let month = Period::new("last_30_days", today);
        let accounts = Account::visible_in(&db, id).unwrap();
        let chart = Series::load(&db, &accounts, currency.clone(), &month, false).unwrap();
        let trend = chart.trend();
        assert_eq!(
            [trend.current(), trend.value(), trend.percent_text()],
            expected.chart
        );

        let cashflow = Cashflow::load(&db, &family, &month).unwrap();
        let total = |totals: &[app::model::cashflow::Total]| {
            let sum: app::money::Amount = totals.iter().map(|total| total.amount).sum();
            sum.format(&currency)
        };
        let (income, expense) = (&cashflow.income, &cashflow.expense);
        assert_eq!(
            (
                total(income).as_str(),
                income.len(),
                total(expense).as_str(),
                expense.len()
            ),
            expected.cashflow
        );

        for (key, ..) in PERIODS {
            let period = Period::new(key, today);
            let series = Series::load(&db, &accounts, currency.clone(), &period, false).unwrap();
            // Every 13th day of a long period is enough, because each needs a query per account.
            let step = if series.points.len() > 100 { 13 } else { 1 };
            for point in series.points.iter().rev().step_by(step) {
                let (start, end) = from_balances(&db, &family, &point.date.to_string());
                let found = (point.start.to_f64(), point.end.to_f64());
                assert!(
                    (found.0 - start).abs() < 0.0001 && (found.1 - end).abs() < 0.0001,
                    "{} {key} {}: {found:?}, but the balances say {:?}",
                    expected.family,
                    point.date,
                    (start, end)
                );
            }
        }
    }
}

/// The same sums, asked for in the simplest way: for one day, the last balance and the last rate of each account.
fn from_balances(db: &Connection, family: &Family, date: &str) -> (f64, f64) {
    db.query_row(
        "WITH latest AS (
             SELECT (SELECT b.id FROM balances b WHERE b.account_id = a.id AND b.date <= ?2 ORDER BY b.date DESC LIMIT 1) AS id,
                    coalesce((SELECT r.rate FROM exchange_rates r WHERE r.from_currency = a.currency AND r.to_currency = ?3
                              AND r.date <= ?2 ORDER BY r.date DESC LIMIT 1), 1) AS rate
             FROM accounts a WHERE a.family_id = ?1 AND a.status IN ('draft', 'active'))
         SELECT total(b.start_balance * b.flows_factor * l.rate) / 10000, total(b.end_balance * b.flows_factor * l.rate) / 10000
         FROM latest l JOIN balances b ON b.id = l.id",
        params![family.id, date, family.currency],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
    .unwrap()
}
