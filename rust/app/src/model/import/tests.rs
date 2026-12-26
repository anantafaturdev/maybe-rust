use super::*;
use crate::model::account::{self, Kind};
use crate::model::details::Details;

struct World {
    db: Connection,
    family: Family,
}

/// A household in an empty database that only lives in memory.
fn world() -> World {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("../../schema.sql")).unwrap();
    db.execute_batch(include_str!("../../app_schema.sql"))
        .unwrap();
    let id = Family::create(&db).unwrap();
    db.execute("UPDATE families SET currency = 'USD' WHERE id = ?", [id])
        .unwrap();
    let family = Family::find(&db, id).unwrap();
    World { db, family }
}

impl World {
    fn account(&self, name: &str) -> Id {
        let kind = Kind::by_name("Depository").unwrap();
        let new = account::New {
            kind,
            name,
            subtype: None,
            currency: "USD",
            balance: Amount::ZERO,
            details: &Details::empty(kind),
            is_draft: false,
        };
        account::create(&self.db, self.family.id, self.family.today(), &new).unwrap()
    }

    fn find(&self, id: Id) -> Import {
        Import::find(&self.db, self.family.id, id).unwrap().unwrap()
    }

    /// An import of a file, with its columns chosen and its rows and assignments made.
    fn import(
        &self,
        kind: Type,
        account: Option<Id>,
        separator: char,
        text: &str,
        settings: &[(&str, &str)],
    ) -> Import {
        let id = Import::create(&self.db, &self.family, kind, account).unwrap();
        self.find(id)
            .upload(&self.db, text, separator, account)
            .unwrap();
        let chosen = |name: &str| settings.iter().find(|(n, _)| *n == name).map(|(_, v)| *v);
        self.find(id).configure(&self.db, chosen).unwrap();
        let import = self.find(id);
        import.generate_rows(&self.db, &self.family).unwrap();
        import.sync_mappings(&self.db).unwrap();
        import
    }

    /// The first column of every row of a query, joined by `|`.
    fn list(&self, sql: &str) -> Vec<String> {
        let mut statement = self.db.prepare(sql).unwrap();
        let rows = statement.query_map([], |row| row.get(0)).unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }

    fn entries(&self) -> Vec<String> {
        self.list(
            "SELECT e.date || ' ' || e.name || ' ' || e.amount || ' ' || a.name || ' ' || coalesce(c.name, '-')
             FROM entries e JOIN accounts a ON a.id = e.account_id
             LEFT JOIN transactions t ON t.id = e.entryable_id LEFT JOIN categories c ON c.id = t.category_id
             WHERE e.entryable_type <> 'Valuation' ORDER BY e.date, e.name",
        )
    }
}

const COLUMNS: [(&str, &str); 8] = [
    ("date_col_label", "Date"),
    ("date_format", "%Y-%m-%d"),
    ("amount_col_label", "Amount"),
    ("name_col_label", "Name"),
    ("account_col_label", "Account"),
    ("category_col_label", "Category"),
    ("tags_col_label", "Tags"),
    ("notes_col_label", "Notes"),
];

#[test]
fn files_of_old_imports_are_removed() {
    let world = world();
    let text = "Date,Amount,Name\n2026-12-01,1,Tea\n";
    let import = |status: &str, updated: &str| {
        let account = Some(world.account("Checking"));
        let import = world.import(Type::Transaction, account, ',', text, &COLUMNS);
        let sql = "UPDATE imports SET status = ?2, updated_at = ?3 WHERE id = ?1";
        world
            .db
            .execute(sql, params![import.id, status, updated])
            .unwrap();
        import.id
    };
    let now = now();
    let old = import("complete", "2020-01-01 00:00:00.000000");
    let kept = [
        import("complete", &now),
        import("pending", "2020-01-01 00:00:00.000000"),
    ];
    forget_old_files(&world.db).unwrap();
    assert!(!world.find(old).is_uploaded);
    assert!(kept.iter().all(|id| world.find(*id).is_uploaded));
}

#[test]
fn transactions_are_published_and_reverted() {
    let world = world();
    world.account("Checking");
    let text = "Date;Amount;Account;Name;Category;Tags;Notes\n\
                2026-12-01;-1.234,56;Checking;Rent;Housing;Fixed|Home|Fixed;\"With; separator\"\n\
                2026-12-02;50;New one;Refund;;;\n";
    let mut settings = COLUMNS.to_vec();
    settings.push(("number_format", "1.234,56"));
    let import = world.import(Type::Transaction, None, ';', text, &settings);
    assert!(
        import
            .is_publishable(&world.db, world.family.today())
            .unwrap()
    );
    import.publish(&world.db, &world.family).unwrap();
    assert_eq!(
        world.entries(),
        [
            "2026-12-01 Rent 12345600 Checking Housing",
            "2026-12-02 Refund -500000 New one -"
        ]
    );
    assert_eq!(
        world.list("SELECT t.name FROM taggings g JOIN tags t ON t.id = g.tag_id ORDER BY t.name"),
        ["Fixed", "Home"]
    );
    assert_eq!(
        world.list("SELECT notes FROM entries WHERE notes IS NOT NULL"),
        ["With; separator"]
    );

    import.revert(&world.db).unwrap();
    assert!(world.entries().is_empty());
    // The account that the import added goes, the one from before stays, like categories and tags.
    assert_eq!(world.list("SELECT name FROM accounts"), ["Checking"]);
    assert_eq!(world.list("SELECT name FROM categories"), ["Housing"]);
    assert_eq!(import.row_count(&world.db).unwrap(), 2);
}

#[test]
fn wrong_rows_are_pointed_out() {
    let world = world();
    let account = world.account("Checking");
    let text = "Date,Amount,Name,Currency\nnot a date,abc,Bad,XXX\n1990-01-01,1,Old,\n";
    let mut settings = COLUMNS.to_vec();
    settings.push(("currency_col_label", "Currency"));
    let import = world.import(Type::Transaction, Some(account), ',', text, &settings);
    let mut found = Vec::new();
    import
        .each_row(&world.db, |row| {
            let problems = row.problems(&import, world.family.today());
            found.push(problems.into_iter().map(|p| p.0).collect::<Vec<_>>());
            Ok(())
        })
        .unwrap();
    assert_eq!(found, [vec!["amount", "date", "currency"], vec!["date"]]);
    assert!(import.publish(&world.db, &world.family).is_err());
    assert!(world.entries().is_empty());
}

#[test]
fn trades_are_published() {
    let world = world();
    let account = world.account("Broker");
    let text = "date,ticker,qty,price\n2026-12-01,acme,10,12.5\n2026-12-02,ACME,-4,13\n";
    let settings = [
        ("date_col_label", "date"),
        ("date_format", "%Y-%m-%d"),
        ("qty_col_label", "qty"),
        ("ticker_col_label", "ticker"),
        ("price_col_label", "price"),
    ];
    let import = world.import(Type::Trade, Some(account), ',', text, &settings);
    import.publish(&world.db, &world.family).unwrap();
    assert_eq!(world.list("SELECT ticker FROM securities"), ["ACME"]);
    assert_eq!(
        world.list("SELECT qty || ' ' || price FROM trades ORDER BY qty"),
        ["-40000 130000", "100000 125000"]
    );
    assert_eq!(
        world.list(
            "SELECT cast(amount AS TEXT) FROM entries WHERE entryable_type = 'Trade' ORDER BY date"
        ),
        ["1250000", "-520000"]
    );

    // A quantity that was typed wrong is pointed out, not published as nothing.
    let rows = import.row_count(&world.db).unwrap();
    let mut first = None;
    import
        .each_row(&world.db, |row| {
            first.get_or_insert(row.id);
            Ok(())
        })
        .unwrap();
    import
        .change_row(&world.db, first.unwrap(), "qty", "ten")
        .unwrap();
    assert!(!import.is_clean(&world.db, world.family.today()).unwrap());
    assert_eq!(rows, 2);
}

#[test]
fn accounts_are_published_with_their_kinds() {
    let world = world();
    let text = "type,name,amount\nChecking,Old bank,1500\nCard,Old card,-90\n";
    let settings = [
        ("entity_type_col_label", "type"),
        ("name_col_label", "name"),
        ("amount_col_label", "amount"),
    ];
    let import = world.import(Type::Account, None, ',', text, &settings);
    assert!(
        !import
            .is_publishable(&world.db, world.family.today())
            .unwrap()
    );
    for mapping in import.mappings(&world.db).unwrap() {
        let kind = if mapping.key == "Card" {
            "CreditCard"
        } else {
            "Depository"
        };
        import.assign(&world.db, mapping.id, kind).unwrap();
    }
    import.publish(&world.db, &world.family).unwrap();
    assert_eq!(
        world.list(
            "SELECT name || ' ' || accountable_type || ' ' || balance FROM accounts ORDER BY name"
        ),
        [
            "Old bank Depository 15000000",
            "Old card CreditCard -900000"
        ]
    );
    import.revert(&world.db).unwrap();
    assert!(world.list("SELECT name FROM accounts").is_empty());
}

#[test]
fn mint_says_which_way_the_money_went() {
    let world = world();
    world.account("Checking");
    let text = "Date,Amount,Account Name,Description,Category,Labels,Currency,Notes,Transaction Type\n\
                12/01/2026,8.55,Checking,Coffee,,,USD,,debit\n\
                12/02/2026,2500.00,Checking,Salary,,,USD,,credit\n";
    let import = world.import(Type::Mint, None, ',', text, &[]);
    import.publish(&world.db, &world.family).unwrap();
    assert_eq!(
        world.entries(),
        [
            "2026-12-01 Coffee 85500 Checking -",
            "2026-12-02 Salary -25000000 Checking -"
        ]
    );
}

#[test]
fn the_choices_of_the_last_import_can_be_used_again() {
    let world = world();
    let account = world.account("Checking");
    let text = "Date,Amount,Name\n2026-12-01,-10,One\n";
    let first = world.import(Type::Transaction, Some(account), ',', text, &COLUMNS);
    assert_eq!(first.template(&world.db).unwrap(), None);
    first.set_status(&world.db, "complete", None).unwrap();
    let second =
        Import::create(&world.db, &world.family, Type::Transaction, Some(account)).unwrap();
    let second = world.find(second);
    let template = second.template(&world.db).unwrap().unwrap();
    assert_eq!(template, first.id);
    second.apply_template(&world.db, template).unwrap();
    assert_eq!(world.find(second.id).setting("amount_col_label"), "Amount");
}

#[test]
fn ten_thousand_rows_are_the_most() {
    let world = world();
    let account = world.account("Checking");
    let mut text = String::from("Date,Amount\n");
    for _ in 0..MAX_ROWS {
        text.push_str("2026-12-01,-1\n");
    }
    let import = world.import(Type::Transaction, Some(account), ',', &text, &COLUMNS);
    import.publish(&world.db, &world.family).unwrap();
    import.revert(&world.db).unwrap();
    text.push_str("2026-12-01,-1\n");
    import.upload(&world.db, &text, ',', Some(account)).unwrap();
    let error = import.generate_rows(&world.db, &world.family).unwrap_err();
    assert!(error.to_string().contains("maximum row count of 10000"));
}

#[test]
fn a_column_with_too_many_different_values_is_refused() {
    let world = world();
    let account = world.account("Checking");
    let file = |count: usize| {
        let rows = (0..count).map(|n| format!("2026-12-01,-1,\"Tag {n}|Always\"\n"));
        format!("Date,Amount,Tags\n{}", rows.collect::<String>())
    };
    // With "Always", this is the most.
    let most = file(MAX_VALUES - 1);
    let import = world.import(Type::Transaction, Some(account), ',', &most, &COLUMNS);
    let tags = import.mappings(&world.db).unwrap();
    assert_eq!(tags.iter().filter(|m| m.step == Step::Tag).count(), 500);
    import
        .upload(&world.db, &file(MAX_VALUES), ',', Some(account))
        .unwrap();
    let error = import.generate_rows(&world.db, &world.family).unwrap_err();
    assert!(
        error
            .to_string()
            .starts_with("The column for tags has more than 500")
    );
}

#[test]
fn an_import_whose_job_is_gone_is_marked_as_failed() {
    let world = world();
    let waiting = Import::create(&world.db, &world.family, Type::Transaction, None).unwrap();
    let lost = Import::create(&world.db, &world.family, Type::Transaction, None).unwrap();
    let reverting = Import::create(&world.db, &world.family, Type::Transaction, None).unwrap();
    world
        .find(waiting)
        .set_status(&world.db, "importing", None)
        .unwrap();
    world
        .find(lost)
        .set_status(&world.db, "importing", None)
        .unwrap();
    world
        .find(reverting)
        .set_status(&world.db, "reverting", None)
        .unwrap();
    let key = job_key(waiting);
    job::add(
        &world.db,
        "import_publish",
        None,
        Some(&key),
        &serde_json::json!({}),
    )
    .unwrap();
    fail_abandoned(&world.db).unwrap();
    assert_eq!(world.find(waiting).status, "importing");
    assert_eq!(world.find(lost).status, "failed");
    assert_eq!(world.find(reverting).status, "revert_failed");
}

#[test]
fn numbers_in_every_format() {
    let clean = |text, format| sanitize_number(text, format);
    assert_eq!(clean("-1,234.56", "1,234.56"), "-1234.56");
    assert_eq!(clean("$ 50", "1,234.56"), "50");
    assert_eq!(clean("1.234,5", "1.234,56"), "1234.5");
    assert_eq!(clean("1 234,56", "1 234,56"), "1234.56");
    assert_eq!(clean("1,234", "1,234"), "1234");
    for wrong in ["", "-", "abc", "1.2.3", "--5"] {
        assert_eq!(clean(wrong, "1,234.56"), "", "{wrong}");
    }
}

#[test]
fn dates_in_the_chosen_format() {
    let date = |text, format| parse_date(text, format).map(|date| date.to_string());
    assert_eq!(
        date("2026-12-01", "%Y-%m-%d").as_deref(),
        Some("2026-12-01")
    );
    assert_eq!(date("1/2/2026", "%m/%d/%Y").as_deref(), Some("2026-01-02"));
    assert_eq!(
        date(" 5/12/2026", "%e/%m/%Y").as_deref(),
        Some("2026-12-05")
    );
    for (wrong, format) in [
        ("not a date", "%Y-%m-%d"),
        ("2026-13-01", "%Y-%m-%d"),
        ("2026-12-01x", "%Y-%m-%d"),
        ("26-12-01", "%Y-%m-%d"),
        ("2026/12/01", "%Y-%m-%d"),
    ] {
        assert_eq!(date(wrong, format), None, "{wrong}");
    }
}
