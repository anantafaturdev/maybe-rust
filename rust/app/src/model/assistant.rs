//! What the chat model is told, and the four functions with which it can look things up in the data of a household.
//! Their names, parameters and answers are those of the Rails app.

use jiff::civil::Date;
use jiff::{ToSpan, Unit};
use rusqlite::{Connection, params};
use serde_json::{Map, Value, json};

use super::account::{Account, Status};
use super::balance_sheet::BalanceSheet;
use super::cashflow::Cashflow;
use super::family::Family;
use super::label;
use super::period::Period;
use super::series::Series;
use super::to_date;
use super::transaction::{self, Filter};
use super::typical_month::Months;
use crate::error::Result;
use crate::id::Id;
use crate::money::{Amount, Currency};

/// Transactions on a page. Small, so that the model filters instead of reading everything.
const PAGE: usize = 50;

pub fn instructions(family: &Family) -> String {
    let currency = Currency::new(&family.currency, &family.locale);
    let (format, separator, delimiter) = currency.marks();
    include_str!("../data/ai_chat.txt")
        .replace("{date_format}", &family.date_format)
        .replace("{symbol}", &currency.symbol)
        .replace("{code}", &currency.code)
        .replace("{precision}", &currency.precision().to_string())
        .replace("{format}", format)
        .replace("{separator}", separator)
        .replace("{delimiter}", delimiter)
        .replace("{today}", &family.today().to_string())
}

pub(super) fn tool(name: &str, description: &str, properties: Value, required: &[&str]) -> Value {
    let parameters = json!({
        "type": "object", "properties": properties, "required": required, "additionalProperties": false
    });
    let function = json!({ "name": name, "description": description, "parameters": parameters });
    json!({ "type": "function", "function": function })
}

/// The functions, as they are offered in a request.
pub fn tools(db: &Connection, family: &Family) -> Result<Vec<Value>> {
    let today = family.today();
    let month_ago = today.saturating_sub(30.days());
    let accounts: Vec<String> = Account::visible_in(db, family.id)?
        .into_iter()
        .map(|account| account.name)
        .collect();
    let mut categories: Vec<String> = label::categories(db, family.id)?
        .into_iter()
        .map(|category| category.name)
        .collect();
    categories.push(transaction::UNCATEGORIZED.into());
    let names = |table: &str| -> Result<Vec<String>> {
        let mut statement = db.prepare(&format!(
            "SELECT name FROM {table} WHERE family_id = ? ORDER BY name"
        ))?;
        let rows = statement.query_map([family.id], |row| row.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    let several = |description: &str, of: &[String]| json!({ "type": "array", "description": description, "items": { "enum": of }, "minItems": 1, "uniqueItems": true });
    let text = |description: &str| json!({ "type": "string", "description": description });
    let transactions = include_str!("../data/ai_get_transactions.txt")
        .replace("{month_ago}", &month_ago.to_string())
        .replace("{today}", &today.to_string());
    Ok(vec![
        tool(
            "get_transactions",
            &transactions,
            json!({
                "page": { "type": "integer", "description": "Page number" },
                "order": { "enum": ["asc", "desc"], "description": "Order of the transactions by date" },
                "search": text("Search for transactions by name"),
                "amount": text("Amount for transactions (must be used with amount_operator)"),
                "amount_operator": { "type": "string", "description": "Operator for amount (must be used with amount)", "enum": ["equal", "less", "greater"] },
                "start_date": text("Start date for transactions in YYYY-MM-DD format"),
                "end_date": text("End date for transactions in YYYY-MM-DD format"),
                "accounts": several("Filter transactions by account name", &accounts),
                "categories": several("Filter transactions by category name", &categories),
                "merchants": several("Filter transactions by merchant name", &names("merchants")?),
            }),
            // Not page_size: the app decides it, and a required parameter that is not listed confuses some models.
            &["order", "page"],
        ),
        tool(
            "get_accounts",
            "Use this to see what accounts the user has along with their current and historical balances",
            json!({}),
            &[],
        ),
        tool(
            "get_balance_sheet",
            "Use this to get the user's balance sheet with varying amounts of historical data.\n\n\
             This is great for answering questions like:\n\
             - What is the user's net worth?  What is it composed of?\n\
             - How has the user's wealth changed over time?\n",
            json!({}),
            &[],
        ),
        tool(
            "get_income_statement",
            include_str!("../data/ai_get_income_statement.txt"),
            json!({
                "start_date": text("Start date for aggregation period in YYYY-MM-DD format"),
                "end_date": text("End date for aggregation period in YYYY-MM-DD format"),
            }),
            &["start_date", "end_date"],
        ),
    ])
}

pub(super) fn read_arguments(name: &str, arguments: &str) -> Result<Value> {
    match arguments.trim() {
        "" => Ok(Value::Object(Map::new())),
        text => serde_json::from_str(text)
            .map_err(|_| format!("the arguments of {name} cannot be read").into()),
    }
}

/// Runs a function. The arguments are JSON text, as the model wrote it.
pub fn call(
    db: &Connection,
    family: &Family,
    today: Date,
    name: &str,
    arguments: &str,
) -> Result<Value> {
    let arguments = read_arguments(name, arguments)?;
    match name {
        "get_accounts" => accounts(db, family, today),
        "get_balance_sheet" => balance_sheet(db, family, today),
        "get_income_statement" => income_statement(db, family, today, &arguments),
        "get_transactions" => transactions(db, family, &arguments, false),
        _ => Err(format!("there is no function called {name}").into()),
    }
}

/// The balance on the same day of every month, and on the last day.
fn monthly(
    db: &Connection,
    today: Date,
    accounts: &[Account],
    currency: Currency,
    start: Date,
    is_less_better: bool,
) -> Result<Value> {
    let period = Period {
        start,
        end: today,
        ..Period::new("", today)
    };
    let series = Series::load(db, accounts, currency, &period, is_less_better)?;
    let mut values = Vec::new();
    let mut next = start;
    for point in &series.points {
        if point.date == next || point.date == today {
            values.push(point.end.format(&series.currency));
        }
        if point.date == next {
            // Like Postgres, from the date before: after January 31 come February 28 and March 28.
            next = next.saturating_add(1.month());
        }
    }
    Ok(json!({
        "start_date": start.to_string(), "end_date": today.to_string(), "interval": "1 month", "values": values
    }))
}

fn five_years_ago(today: Date) -> Date {
    today.saturating_sub(5.years())
}

/// The day of the first entry of the household, or of an account.
fn first_day(db: &Connection, column: &str, id: Id, today: Date) -> Result<Date> {
    let sql = format!(
        "SELECT coalesce(min(e.date), ?2) FROM entries e JOIN accounts a ON a.id = e.account_id WHERE {column} = ?1"
    );
    Ok(db.query_row(&sql, params![id, today.to_string()], |row| to_date(row, 0))?)
}

fn accounts(db: &Connection, family: &Family, today: Date) -> Result<Value> {
    let mut list = Vec::new();
    for account in Account::all_in(db, family.id)? {
        // The day before the first entry.
        let start = first_day(db, "a.id", account.id, today)?.saturating_sub(1.day());
        let currency = Currency::new(&account.currency, &family.locale);
        let liability = account.kind.is_liability;
        let history = monthly(
            db,
            today,
            std::slice::from_ref(&account),
            // In its own currency.
            currency.clone(),
            start.max(five_years_ago(today)),
            liability,
        )?;
        list.push(json!({
            "name": account.name,
            "balance": account.balance.to_string(),
            "currency": account.currency,
            "balance_formatted": account.balance.format(&currency),
            "classification": if liability { "liability" } else { "asset" },
            "type": account.kind.name,
            "start_date": start.to_string(),
            "is_plaid_linked": account.is_linked,
            "status": match account.status {
                Status::Draft => "draft",
                Status::Active => "active",
                Status::Disabled => "disabled",
                Status::Deleting => "pending_deletion",
            },
            "historical_balances": history,
        }));
    }
    Ok(json!({ "as_of_date": today.to_string(), "accounts": list }))
}

fn balance_sheet(db: &Connection, family: &Family, today: Date) -> Result<Value> {
    let oldest: Date = db.query_row(
        "SELECT coalesce(min(e.date), ?2) FROM entries e JOIN accounts a ON a.id = e.account_id WHERE a.family_id = ?1",
        params![family.id, today.to_string()],
        |row| to_date(row, 0),
    )?;
    let start = oldest.max(five_years_ago(today));
    let sheet = BalanceSheet::load(db, family, today)?;
    let history = |liability: Option<bool>| -> Result<Value> {
        if start == today {
            return Ok(json!([]));
        }
        let chosen: Vec<Account> = Account::visible_in(db, family.id)?
            .into_iter()
            .filter(|account| liability.is_none_or(|wanted| account.kind.is_liability == wanted))
            .collect();
        monthly(db, today, &chosen, sheet.currency.clone(), start, false)
    };
    let money = |amount: Amount| amount.format(&sheet.currency);
    let (assets, liabilities) = (sheet.assets.total, sheet.liabilities.total);
    let ratio = if assets.is_zero() {
        0.0
    } else {
        liabilities.to_f64() / assets.to_f64() * 100.0
    };
    Ok(json!({
        "as_of_date": today.to_string(),
        "oldest_account_start_date": oldest.to_string(),
        "currency": family.currency,
        "net_worth": { "current": money(sheet.net_worth()), "monthly_history": history(None)? },
        "assets": { "current": money(assets), "monthly_history": history(Some(false))? },
        "liabilities": { "current": money(liabilities), "monthly_history": history(Some(true))? },
        "insights": { "debt_to_asset_ratio": format!("{ratio:.0}%") },
    }))
}

fn income_statement(
    db: &Connection,
    family: &Family,
    today: Date,
    arguments: &Value,
) -> Result<Value> {
    let date = |name: &str| -> Result<Date> {
        let text = arguments.get(name).and_then(Value::as_str).unwrap_or("");
        text.parse()
            .map_err(|_| format!("{name} must be a date such as 2026-01-31").into())
    };
    let (start, end) = (date("start_date")?, date("end_date")?);
    // A model cannot make the app add up more than it keeps.
    let long = start
        .until((Unit::Year, end))
        .is_ok_and(|span| span.get_years() > 100);
    if start > end || long {
        return Err("the dates of get_income_statement make no period".into());
    }
    let period = Period {
        start,
        end,
        ..Period::new("", today)
    };
    let cashflow = Cashflow::load(db, family, &period)?;
    let currency = Currency::new(&family.currency, &family.locale);
    let money = |amount: Amount| amount.format(&currency);
    let categories = label::categories(db, family.id)?;

    // Of income or of expenses: the total, and every category with its subcategories.
    let side = |is_income: bool| {
        let own = |id: Option<Id>| -> Amount {
            let sums = cashflow.sums.iter();
            sums.filter(|(of, income, _)| *of == id && *income == is_income)
                .map(|(.., amount)| *amount)
                .sum()
        };
        let total: Amount = cashflow
            .sums
            .iter()
            .filter(|(_, income, _)| *income == is_income)
            .map(|(.., amount)| *amount)
            .sum();
        let share = |amount: Amount| {
            let share = if total.is_zero() {
                0.0
            } else {
                amount.to_f64() / total.to_f64() * 100.0
            };
            format!("{share:.1}%")
        };
        let row = |name: &str, amount: Amount| json!({ "name": name, "total": money(amount), "percentage_of_total": share(amount) });
        let mut roots: Vec<(Amount, Value)> = categories
            .iter()
            .filter(|category| category.parent.is_none())
            .map(|root| {
                let children = categories.iter().filter(|c| c.parent == Some(root.id));
                let amount =
                    own(Some(root.id)) + children.clone().map(|c| own(Some(c.id))).sum::<Amount>();
                let mut value = row(&root.name, amount);
                let inner: Vec<Value> = children.map(|c| row(&c.name, own(Some(c.id)))).collect();
                if let Some(object) = value.as_object_mut() {
                    object.insert("subcategory_totals".into(), inner.into());
                }
                (amount, value)
            })
            .collect();
        let mut none = row(transaction::UNCATEGORIZED, own(None));
        if let Some(object) = none.as_object_mut() {
            object.insert("subcategory_totals".into(), json!([]));
        }
        roots.push((own(None), none));
        roots.sort_by_key(|root| std::cmp::Reverse(root.0));
        let list: Vec<Value> = roots.into_iter().map(|(_, value)| value).collect();
        (total, json!({ "total": money(total), "by_category": list }))
    };
    let (income, income_json) = side(true);
    let (expense, expense_json) = side(false);
    let months = Months::load(db, family)?;
    let net = income - expense;
    let savings = if income.is_zero() {
        0.0
    } else {
        // Rails rounds to two decimals, and then writes three.
        (net.to_f64() / income.to_f64() * 10_000.0).round() / 100.0
    };
    Ok(json!({
        "currency": family.currency,
        "period": { "start_date": start.to_string(), "end_date": end.to_string() },
        "income": income_json,
        "expense": expense_json,
        "insights": {
            "net_income": money(net),
            "savings_rate": format!("{savings:.3}%"),
            "median_monthly_income": money(months.all(true).median),
            "median_monthly_expenses": money(months.all(false).median),
            "avg_monthly_expenses": money(months.all(false).average),
        },
    }))
}

/// What was asked for, if all of it can be done. The list of the web pages ignores a filter that it does not understand,
/// but then an answer would be about other transactions than the model believes.
fn check_filters(
    db: &Connection,
    family: &Family,
    fields: &mut [(&str, Vec<String>)],
) -> Result<()> {
    let accounts = Account::visible_in(db, family.id)?;
    let categories = label::categories(db, family.id)?;
    let mut has = (false, false);
    for (field, values) in fields {
        for value in values.iter() {
            let is_known = match *field {
                "q[start_date]" | "q[end_date]" => value.parse::<Date>().is_ok(),
                "q[amount]" => {
                    has.0 = true;
                    Amount::plain(value).is_some()
                }
                "q[amount_operator]" => {
                    has.1 = true;
                    matches!(value.as_str(), "equal" | "less" | "greater")
                }
                "q[accounts][]" => accounts.iter().any(|account| account.name == *value),
                "q[categories][]" => {
                    value == transaction::UNCATEGORIZED
                        || categories.iter().any(|category| category.name == *value)
                }
                _ => true,
            };
            if !is_known {
                return Err(format!("{value} is not a possible value for {field}").into());
            }
        }
        if *field == "q[categories][]" {
            // A category stands for its subcategories as well.
            let inner: Vec<String> = categories
                .iter()
                .filter(|category| {
                    let parent = categories.iter().find(|c| Some(c.id) == category.parent);
                    parent.is_some_and(|parent| values.contains(&parent.name))
                })
                .map(|category| category.name.clone())
                .collect();
            values.extend(inner);
        }
    }
    if has.0 != has.1 {
        return Err("amount and amount_operator only work together".into());
    }
    Ok(())
}

/// `get_transactions` for somebody who can change them: with ids and names, exact totals, and nothing left out silently.
pub fn detailed_transactions(db: &Connection, family: &Family, arguments: &Value) -> Result<Value> {
    transactions(db, family, arguments, true)
}

fn transactions(
    db: &Connection,
    family: &Family,
    arguments: &Value,
    is_detailed: bool,
) -> Result<Value> {
    let texts = |name: &str| -> Vec<String> {
        match arguments.get(name) {
            Some(Value::String(text)) => vec![text.clone()],
            Some(Value::Number(number)) => vec![number.to_string()],
            Some(Value::Array(list)) => list
                .iter()
                .filter_map(|value| value.as_str().map(str::to_owned))
                .collect(),
            _ => Vec::new(),
        }
    };
    let mut fields: Vec<(&str, Vec<String>)> = [
        ("q[search]", "search"),
        ("q[start_date]", "start_date"),
        ("q[end_date]", "end_date"),
        ("q[amount]", "amount"),
        ("q[amount_operator]", "amount_operator"),
        ("q[accounts][]", "accounts"),
        ("q[categories][]", "categories"),
        ("q[merchants][]", "merchants"),
    ]
    .into_iter()
    .map(|(field, name)| (field, texts(name)))
    .collect();
    if is_detailed {
        check_filters(db, family, &mut fields)?;
    }
    let filter = Filter::new(|wanted| {
        let found = fields.iter().find(|(field, _)| *field == wanted);
        let values = found
            .map(|(_, values)| values.as_slice())
            .unwrap_or_default();
        values.iter().map(String::as_str)
    });
    let totals = if is_detailed {
        transaction::exact_totals(db, family, &filter)?
    } else {
        transaction::totals(db, family, &filter)?
    };
    let page = arguments.get("page").and_then(Value::as_u64).unwrap_or(1);
    let page = usize::try_from(page).unwrap_or(1).clamp(1, 1_000_000);
    let is_oldest_first = arguments.get("order").and_then(Value::as_str) == Some("asc");
    let skip = (page - 1).saturating_mul(PAGE);
    let ids = transaction::page_by_date(db, family.id, &filter, is_oldest_first, skip, PAGE)?;

    let mut statement = db.prepare(
        "SELECT e.date, e.amount, coalesce(e.currency, ''), coalesce(a.name, ''), c.name, m.name, t.kind, e.name
         FROM entries e JOIN accounts a ON a.id = e.account_id JOIN transactions t ON t.id = e.entryable_id
         LEFT JOIN categories c ON c.id = t.category_id LEFT JOIN merchants m ON m.id = t.merchant_id
         WHERE e.id = ?",
    )?;
    let mut list = Vec::new();
    for id in ids {
        let value = statement.query_row([id], |row| {
            let date: String = row.get(0)?;
            let amount: Amount = row.get(1)?;
            let code: String = row.get(2)?;
            let currency = Currency::new(&code, &family.locale);
            let mut value = json!({
                "date": date,
                "amount": amount.abs().to_string(),
                "currency": code,
                "formatted_amount": amount.abs().format(&currency),
                "classification": if amount < Amount::ZERO { "income" } else { "expense" },
                "account": row.get::<_, String>(3)?,
                "category": row.get::<_, Option<String>>(4)?,
                "merchant": row.get::<_, Option<String>>(5)?,
                "is_transfer": transaction::is_transfer(&row.get::<_, String>(6)?),
            });
            if is_detailed && let Some(object) = value.as_object_mut() {
                object.insert("id".into(), id.to_string().into());
                object.insert("name".into(), row.get::<_, String>(7)?.into());
            }
            Ok(value)
        })?;
        list.push(value);
    }
    let currency = Currency::new(&family.currency, &family.locale);
    let first = skip.saturating_add(1);
    let last = skip.saturating_add(list.len());
    let mut answer = json!({
        "transactions": list,
        "total_results": totals.count,
        "page": page,
        "page_size": PAGE,
        "total_pages": totals.count.div_ceil(PAGE).max(1),
        "total_income": totals.income.format(&currency),
        "total_expenses": totals.expense.format(&currency),
    });
    if is_detailed && let Some(object) = answer.as_object_mut() {
        let count = totals.count;
        let is_whole = page == 1 && last == count;
        object.insert("is_complete".into(), is_whole.into());
        if !is_whole {
            let note = format!(
                "TRUNCATED: this lists only number {first} to {last} of {count}. The totals are about all {count}. \
                 Read the other pages, or tell the person that the list is not complete."
            );
            object.insert("note".into(), note.into());
        }
        if !totals.missing.is_empty() {
            let note = format!(
                "The totals are not exact, because there is no exchange rate for {}. Tell the person.",
                totals.missing.currencies().join(", ")
            );
            object.insert("warning".into(), note.into());
        }
    }
    Ok(answer)
}
