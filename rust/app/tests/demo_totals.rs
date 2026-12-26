//! Compares every total and every point of every chart with what the Rails app calculated: `calculations.json`, which
//! `./reference capture demo a` saves. Skipped without that file. For another copy of the data, set REFERENCE_DATABASE
//! and REFERENCE_RESULTS. Prints only how many numbers there are, because that copy can be private.

mod demo;

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;

use app::db::{Database, Pool};
use app::id::Id;
use app::import::import;
use app::model::account::Account;
use app::model::balance_sheet::BalanceSheet;
use app::model::cashflow::{Cashflow, Total};
use app::model::family::Family;
use app::model::period::Period;
use app::model::series::Series;
use app::model::sync;
use app::model::typical_month::Months;
use app::money::{Amount, Currency};
use jiff::civil::Date;
use rusqlite::Connection;
use serde_json::Value;

/// How many numbers were compared and how many are different, by subject.
#[derive(Default)]
struct Counts(BTreeMap<&'static str, (u32, u32)>);

impl Counts {
    fn compare(&mut self, subject: &'static str, ours: &str, theirs: &Value) {
        self.count(subject, theirs.as_str() == Some(ours));
    }

    fn amount(&mut self, subject: &'static str, ours: Amount, theirs: &Value) {
        self.compare(subject, &ours.round().to_string(), theirs);
    }

    fn count(&mut self, subject: &'static str, is_same: bool) {
        let (all, different) = self.0.entry(subject).or_default();
        *all += 1;
        *different += u32::from(!is_same);
    }

    fn series(&mut self, subject: &'static str, ours: &Series, theirs: &Value, is_weekly: bool) {
        let theirs = theirs.as_array().unwrap();
        let last = ours.points.len() - 1;
        let is_shown = |day: usize| !is_weekly || day.is_multiple_of(7) || day == last;
        let points = ours.points.iter().enumerate();
        let points: Vec<_> = points.filter(|(day, _)| is_shown(*day)).collect();
        self.count(subject, points.len() == theirs.len());
        for ((_, point), theirs) in points.into_iter().zip(theirs) {
            let change = point.end - point.start;
            let ours = format!("{} {} ({change})", point.date, point.end);
            self.compare(subject, &ours, theirs);
        }
    }
}

fn results() -> Option<PathBuf> {
    let file = demo::results().join("calculations.json");
    if !file.is_file() {
        demo::skip(&format!(
            "there is no {}. Make it with: cd rust/reference && ./reference capture demo a",
            file.display()
        ));
        return None;
    }
    Some(file)
}

/// The day on which Rails calculated a household.
fn today_of(theirs: &Value) -> Date {
    theirs["today"].as_str().unwrap().parse().unwrap()
}

fn sum(totals: &[Total]) -> Amount {
    totals.iter().map(|total| total.amount).sum()
}

#[test]
fn all_totals_are_those_of_rails() {
    let (Some(results), Some(mut source)) = (results(), demo::demo()) else {
        return;
    };
    if let Ok(database) = std::env::var("REFERENCE_DATABASE") {
        source.database = Some(database);
    }
    let theirs: Value =
        serde_json::from_reader(BufReader::new(File::open(results).unwrap())).unwrap();
    // Households without users have no results. All others have to be on the same day, because the sync of Rails, whose
    // results are compared, does not follow their time zones.
    let households = theirs.as_object().unwrap().iter();
    let households: Vec<_> = households
        .filter(|(_, theirs)| theirs.get("skipped").is_none())
        .collect();
    let today = today_of(households.first().expect("no household was calculated").1);
    assert!(
        households
            .iter()
            .all(|(_, theirs)| today_of(theirs) == today)
    );

    let file = demo::new_file("totals.sqlite3");
    assert!(import(&source, &file).unwrap().passed());

    // Everything is calculated again, as the sync before the capture did.
    let db = Database::open(&file).unwrap();
    let delete = format!(
        "DELETE FROM balances; DELETE FROM holdings WHERE {}",
        demo::calculated(today)
    );
    db.writer.execute_batch(&delete).unwrap();
    let db = Pool::new(db);
    sync::update_missing(&db, today).unwrap().unwrap();
    drop(db);
    let db = Database::open(&file).unwrap().writer;

    let mut counts = Counts::default();
    for (name, theirs) in households {
        let id = name.rsplit(' ').next().unwrap().parse().unwrap();
        compare_family(&db, &Family::find(&db, id).unwrap(), theirs, &mut counts);
    }
    let _ = std::fs::remove_file(&file);

    let (all, different) = counts
        .0
        .values()
        .fold((0, 0), |(a, b), (c, d)| (a + c, b + d));
    let _ = writeln!(
        io::stderr(),
        "compared {all} numbers with Rails on {today}, {different} differ: {:?}",
        counts.0
    );
    assert!(all > 0 && different == 0);
}

fn compare_family(db: &Connection, family: &Family, theirs: &Value, counts: &mut Counts) {
    let today = today_of(theirs);
    let currency = Currency::new(&family.currency, &family.locale);

    let sheet = BalanceSheet::load(db, family, today).unwrap();
    assert!(sheet.missing.is_empty(), "no rates today");
    counts.amount("net worth", sheet.net_worth(), &theirs["net_worth"]);
    let groups: Vec<_> = sheet
        .sides()
        .iter()
        .flat_map(|(.., side)| &side.groups)
        .collect();
    let their_groups = theirs["groups"].as_array().unwrap();
    counts.count("groups", groups.len() == their_groups.len());
    for (ours, theirs) in groups.iter().zip(their_groups) {
        counts.compare("groups", ours.kind.title, &theirs[0]);
        counts.amount("groups", ours.total, &theirs[1]);
        let weight = theirs[2].as_f64().unwrap();
        counts.count("groups", (ours.weight.0 - weight).abs() < 1e-6);
        // By name, because the order of accounts with equal names is not defined.
        let mut balances: Vec<_> = ours
            .accounts
            .iter()
            .map(|row| (row.account.name.clone(), row.account.balance.to_string()))
            .collect();
        let theirs = theirs[3].as_array().unwrap().iter();
        let mut theirs: Vec<_> = theirs
            .map(|a| {
                (
                    a[0].as_str().unwrap().to_owned(),
                    a[1].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        balances.sort();
        theirs.sort();
        counts.count("groups", balances == theirs);
    }

    let accounts = Account::visible_in(db, family.id).unwrap();
    for (key, theirs) in theirs["periods"].as_object().unwrap() {
        let period = Period::new(key, today);
        assert_eq!(period.key, key);
        let series = Series::load(db, &accounts, currency.clone(), &period, false).unwrap();
        counts.series("net worth charts", &series, &theirs["net_worth"], false);

        let cashflow = Cashflow::load(db, family, &period).unwrap();
        for (ours, theirs) in [
            (&cashflow.income, &theirs["income"]),
            (&cashflow.expense, &theirs["expense"]),
        ] {
            let total = sum(ours);
            counts.amount("income and expenses", total, &theirs["total"]);
            // Categories without a parent. Theirs also lists subcategories, which are part of these.
            let mut found: Vec<_> = ours
                .iter()
                .map(|t| {
                    (
                        t.name.clone(),
                        t.amount.round().to_string(),
                        t.amount.to_f64() / total.to_f64() * 100.0,
                    )
                })
                .collect();
            let theirs = theirs["categories"].as_array().unwrap().iter();
            let mut wanted: Vec<_> = theirs
                .filter(|c| c[1].is_null())
                .map(|c| {
                    (
                        c[0].as_str().unwrap().to_owned(),
                        c[2].as_str().unwrap().to_owned(),
                        c[3].as_f64().unwrap(),
                    )
                })
                .collect();
            found.sort_by(|a, b| a.partial_cmp(b).unwrap());
            wanted.sort_by(|a, b| a.partial_cmp(b).unwrap());
            counts.count("categories", found.len() == wanted.len());
            for (ours, theirs) in found.iter().zip(&wanted) {
                counts.count("categories", (&ours.0, &ours.1) == (&theirs.0, &theirs.1));
                counts.count("categories", (ours.2 - theirs.2).abs() < 1e-6);
            }
        }

        for (name, theirs) in theirs["accounts"].as_object().unwrap() {
            let id: Id = name.rsplit(' ').next().unwrap().parse().unwrap();
            let account = Account::find(db, family.id, id).unwrap().unwrap();
            let currency = Currency::new(&account.currency, &family.locale);
            let is_liability = account.kind.is_liability;
            let series = Series::load(db, &[account], currency, &period, is_liability).unwrap();
            // Rails shows one point a week in the longest chart of an account, but every day of the net worth.
            counts.series("account charts", &series, theirs, key == "last_5_years");
        }
    }

    let forever = Period {
        start: "0001-01-01".parse().unwrap(),
        end: "9999-12-31".parse().unwrap(),
        ..Period::new("last_day", today)
    };
    let all = Cashflow::load(db, family, &forever).unwrap();
    counts.amount("all time", sum(&all.income), &theirs["all_time"]["income"]);
    counts.amount(
        "all time",
        sum(&all.expense),
        &theirs["all_time"]["expense"],
    );

    let months = Months::load(db, family).unwrap();
    let theirs = &theirs["typical_month"];
    let (income, expense) = (months.all(true), months.all(false));
    counts.amount("typical month", income.median, &theirs["median_income"]);
    counts.amount("typical month", expense.median, &theirs["median_expense"]);
    counts.amount("typical month", expense.average, &theirs["average_expense"]);
    let mut statement = db
        .prepare("SELECT id, name FROM categories WHERE family_id = ?")
        .unwrap();
    let rows = statement.query_map([family.id], |row| {
        Ok((row.get::<_, Id>(0)?, row.get::<_, String>(1)?))
    });
    let mut ours: Vec<_> = rows
        .unwrap()
        .map(|row| {
            let (id, name) = row.unwrap();
            let typical = months.of(Some(id), false);
            [
                name,
                typical.median.round().to_string(),
                typical.average.round().to_string(),
            ]
        })
        .collect();
    let categories = theirs["categories"].as_array().unwrap().iter();
    let mut theirs: Vec<_> = categories
        .map(|c| [0, 1, 2].map(|i| c[i].as_str().unwrap().to_owned()))
        .collect();
    ours.sort();
    theirs.sort();
    counts.count("typical month", ours.len() == theirs.len());
    for (ours, theirs) in ours.iter().zip(&theirs) {
        counts.count("typical month", ours == theirs);
        counts.count("typical month", ours[2] == theirs[2]);
    }
}
