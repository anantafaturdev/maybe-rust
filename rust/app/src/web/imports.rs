//! The pages of a CSV import: upload, configure, clean, assign, publish, and the list of imports.

use std::borrow::Cow;
use std::fs;

use askama::Template;
use axum::http::StatusCode;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use jiff::Timestamp;
use jiff::tz::TimeZone;
use rusqlite::Connection;
use serde_json::json;

use super::layout::Layout;
use super::request::{Current, Request, redirect};
use super::ui::{self, Page, Pages, confirm, show, show_problems};
use crate::error::Result;
use crate::id::Id;
use crate::model::account::{Account, KINDS};
use crate::model::import::{
    self, Import, Mapping, NUMBER_FORMATS, SEPARATORS, STRATEGIES, Step, Type,
};
use crate::model::{job, label, options};

const LIST: &str = "/imports";

#[derive(Template)]
#[template(path = "imports/index.html")]
struct Index<'a> {
    page: Page<'a>,
    imports: Vec<Listed>,
    confirm_revert: String,
    confirm_delete: String,
}

struct Listed {
    id: Id,
    label: String,
    badge: (&'static str, &'static str),
    can_revert: bool,
}

#[derive(Template)]
#[template(path = "imports/new.html")]
struct New<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    choices: Choices,
}

#[derive(Template)]
#[template(path = "imports/dialog.html")]
struct NewDialog {
    choices: Choices,
}

struct Choices {
    /// The import that was started and not finished, if there is one.
    pending: Option<(Id, &'static str)>,
    kinds: Vec<(&'static str, &'static str, &'static str)>,
    account: String,
}

/// The line of steps at the top of each page of one import.
struct Steps {
    steps: Vec<(&'static str, String, bool, bool)>,
    previous: String,
}

#[derive(Template)]
#[template(path = "imports/upload.html")]
struct Upload<'a> {
    page: Page<'a>,
    import: &'a Import,
    steps: Steps,
    /// Id, name and whether it is chosen. Empty if no account can be chosen.
    accounts: Vec<(Id, String, bool)>,
    can_choose_account: bool,
}

#[derive(Template)]
#[template(path = "imports/configuration.html")]
struct Configuration<'a> {
    page: Page<'a>,
    import: &'a Import,
    steps: Steps,
    sample: import::Sample,
    /// The values of the columns, for the choice of the value that means income.
    values: String,
    offer_template: bool,
    number_formats: Vec<&'static str>,
}

impl Configuration<'_> {
    fn is(&self, name: &str, value: &str) -> bool {
        self.import.setting(name) == value
    }

    fn inflow_values(&self) -> &[String] {
        let column = self.import.setting("entity_type_col_label");
        let found = self.sample.values.iter().find(|(name, _)| name == column);
        found.map_or(&[], |(_, values)| values)
    }
}

#[derive(Template)]
#[template(path = "imports/clean.html")]
struct Clean<'a> {
    page: Page<'a>,
    import: &'a Import,
    steps: Steps,
    columns: Vec<(&'static str, String)>,
    rows: Vec<Cells>,
    is_clean: bool,
    errors_only: bool,
    pages: Pages,
}

struct Cells {
    id: Id,
    /// Field, value and what is wrong with it.
    cells: Vec<(&'static str, String, String)>,
}

/// Only the cells of one row, for the frames of the page that is open.
#[derive(Template)]
#[template(path = "imports/row.html")]
struct RowPage<'a> {
    import: &'a Import,
    row: Cells,
}

#[derive(Template)]
#[template(path = "imports/confirm.html")]
struct Confirm<'a> {
    page: Page<'a>,
    import: &'a Import,
    steps: Steps,
    step: Step,
    number: usize,
    total: usize,
    lines: Vec<Mapping>,
    /// Value and text of everything that can be chosen, the same for each line.
    choices: Vec<(String, String)>,
    empty: &'static str,
    pages: Pages,
    next: String,
    has_no_account: bool,
    has_unassigned: bool,
}

impl Confirm<'_> {
    fn can_create(&self, line: &Mapping) -> bool {
        line.step != Step::AccountType && !line.key.is_empty()
    }

    fn is_new(&self, line: &Mapping) -> bool {
        line.create_when_empty && line.mappable.is_none()
    }

    /// The value that is chosen, if it is one of `choices`.
    fn chosen(&self, line: &Mapping) -> String {
        match (line.step, line.mappable) {
            (Step::AccountType, _) => line.value.clone(),
            (_, Some(id)) => id.to_string(),
            (_, None) => String::new(),
        }
    }
}

#[derive(Template)]
#[template(path = "imports/show.html")]
struct Show<'a> {
    page: Page<'a>,
    import: &'a Import,
    steps: Steps,
    preview: Vec<import::Preview>,
}

impl Upload<'_> {
    fn is_separator(&self, value: &str) -> bool {
        value.starts_with(self.import.col_sep)
    }
}

fn find(db: &Connection, request: &Request, current: &Current) -> Result<Option<Import>> {
    match request.text("id").parse::<Id>() {
        Ok(id) => Import::find(db, current.family.id, id),
        Err(()) => Ok(None),
    }
}

/// Runs `work` with the import in the address, or says that there is none.
fn with_import(
    request: &mut Request,
    current: &Current,
    work: impl FnOnce(&mut Request, Import) -> Result<Response>,
) -> Result<Response> {
    let import = request.app.db.read(|db| find(db, request, current))?;
    match import {
        Some(import) => work(request, import),
        None => super::access::missing(request, current),
    }
}

fn path(import: &Import, page: &str) -> String {
    format!("{LIST}/{}{page}", import.id)
}

fn steps(db: &Connection, current: &Current, import: &Import, at: &str) -> Result<Steps> {
    let today = current.family.today();
    let configured = import.is_uploaded && import.row_count(db)? > 0;
    let cleaned = configured && import.is_clean(db, today)?;
    let publishable = cleaned && import.mappings(db)?.iter().all(|m| m.is_valid(import));
    let mut list = vec![
        ("Upload", "/upload", import.is_uploaded),
        ("Configure", "/configuration", configured),
        ("Clean", "/clean", cleaned),
        ("Map", "/confirm", publishable),
        ("Confirm", "", import.is_complete()),
    ];
    if import.steps().is_empty() {
        list.remove(3);
    }
    let place = list.iter().position(|(_, page, _)| *page == at);
    let previous = place
        .and_then(|place| place.checked_sub(1))
        .and_then(|place| list.get(place))
        .map_or_else(|| LIST.to_owned(), |(_, page, _)| path(import, page));
    Ok(Steps {
        steps: list
            .into_iter()
            .map(|(name, page, done)| (name, path(import, page), done, page == at))
            .collect(),
        previous,
    })
}

/// Such as "Dec 26, 2026 at 3:04 PM", in the time zone of the household.
pub fn moment(stored: &str, zone: Option<&str>) -> String {
    let text = format!("{}Z", stored.replacen(' ', "T", 1));
    let Ok(time) = text.parse::<Timestamp>() else {
        return String::new();
    };
    let zone = zone
        .and_then(|zone| jiff::tz::db().get(zone).ok())
        .unwrap_or(TimeZone::UTC);
    let time = zone.to_datetime(time);
    time.strftime("%b %-d, %Y at %-I:%M %p").to_string()
}

fn badge(status: &str) -> (&'static str, &'static str) {
    match status {
        "importing" => (
            "Processing rows",
            "animate-pulse bg-orange-500/5 text-orange-500",
        ),
        "reverting" => ("Reverting", "bg-orange-500/5 text-orange-500"),
        "complete" => ("Complete", "bg-green-500/5 text-green-500"),
        "failed" => ("Failed", "bg-red-500/5 text-red-500"),
        "revert_failed" => ("Revert failed", "bg-red-500/5 text-red-500"),
        _ => ("In progress", "bg-gray-500/5 text-secondary"),
    }
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    let imports = request.app.db.read(|db| {
        let mut listed = Vec::new();
        for import in Import::all_in(db, current.family.id)? {
            let account = match import.account {
                Some(id) => Account::find(db, current.family.id, id)?.map(|a| a.name + " "),
                None => None,
            };
            listed.push(Listed {
                id: import.id,
                label: format!(
                    "{}{}: {}",
                    account.unwrap_or_default(),
                    import.kind.title(),
                    moment(&import.updated_at, current.family.timezone.as_deref())
                ),
                badge: badge(&import.status),
                can_revert: import.can_revert(),
            });
        }
        Ok(listed)
    })?;
    show(&Index {
        page: request.page(Some(current)),
        imports,
        confirm_revert: confirm(
            "Revert import?",
            "This will delete transactions that were imported, but you will still be able to review and re-import your data at any time.",
            "Revert",
            "destructive",
        ),
        confirm_delete: ui::confirm_delete("import"),
    })
}

fn choices(db: &Connection, request: &Request, current: &Current) -> Result<Choices> {
    let wanted = Type::by_name(request.text("type"));
    let has_accounts = Account::any(db, current.family.id)?;
    let pending = Import::all_in(db, current.family.id)?
        .into_iter()
        .find(|import| import.status == "pending")
        .filter(|import| wanted.is_none_or(|kind| kind == import.kind))
        .map(|import| (import.id, import.kind.title()));
    let all = [
        (Type::Transaction, "Import transactions", "file-spreadsheet"),
        (Type::Trade, "Import investments", "square-percent"),
        (Type::Account, "Import accounts", "building"),
        (Type::Mint, "Import from Mint", "download"),
    ];
    let kinds = all
        .into_iter()
        .filter(|(kind, ..)| has_accounts || *kind == Type::Account)
        .filter(|(kind, ..)| {
            wanted.is_none_or(|w| w == *kind || (w == Type::Transaction && *kind == Type::Mint))
        })
        .map(|(kind, text, icon)| (kind.name(), text, icon))
        .collect();
    Ok(Choices {
        pending,
        kinds,
        account: request.text("account_id").to_owned(),
    })
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let choices = request.app.db.read(|db| choices(db, request, current))?;
    if request.frame() == Some("modal") {
        return show(&NewDialog { choices });
    }
    let layout = request
        .app
        .db
        .read(|db| Layout::load(db, request, current, &["Home", "Imports"]))?;
    show(&New {
        page: request.page(Some(current)),
        layout,
        choices,
    })
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(kind) = Type::by_name(request.text("import[type]")) else {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY.into_response());
    };
    let account = request.text("import[account_id]").parse::<Id>().ok();
    let id = request.app.db.write(|db| {
        let account = match account {
            Some(id) => Account::find(db, current.family.id, id)?.map(|a| a.id),
            None => None,
        };
        Import::create(db, &current.family, kind, account)
    })?;
    redirect(&format!("{LIST}/{id}/upload"))
}

pub fn upload_page(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        show_upload(request, current, &import, false)
    })
}

fn show_upload(
    request: &mut Request,
    current: &Current,
    import: &Import,
    is_wrong: bool,
) -> Result<Response> {
    let (steps, accounts) = request.app.db.read(|db| {
        let accounts = Account::visible_in(db, current.family.id)?
            .into_iter()
            .map(|a| (a.id, a.name, Some(a.id) == import.account))
            .collect();
        Ok((steps(db, current, import, "/upload")?, accounts))
    })?;
    if is_wrong {
        request.alert_now("Must be valid CSV with headers and at least one row of data");
    }
    let page = Upload {
        page: request.page(Some(current)),
        import,
        steps,
        accounts,
        can_choose_account: matches!(import.kind, Type::Transaction | Type::Trade),
    };
    if is_wrong {
        show_problems(&page)
    } else {
        show(&page)
    }
}

pub fn upload(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        if import.status != "pending" {
            return redirect(&path(&import, ""));
        }
        let text = match request.file("import[csv_file]") {
            Some(file) => Cow::from(String::from_utf8(fs::read(&file.path)?).unwrap_or_default()),
            None => Cow::from(request.text("import[raw_file_str]")),
        };
        let separator = if request.text("import[col_sep]") == ";" {
            ';'
        } else {
            ','
        };
        if !import::is_usable(&text, separator) {
            drop(text);
            return show_upload(request, current, &import, true);
        }
        let account = request.text("import[account_id]").parse::<Id>().ok();
        request.app.db.write(|db| {
            let account = match account {
                Some(id) => Account::find(db, current.family.id, id)?.map(|a| a.id),
                None => None,
            };
            import.upload(db, &text, separator, account)
        })?;
        drop(text);
        request.notice("CSV uploaded successfully.");
        redirect(&path(&import, "/configuration?template_hint=true"))
    })
}

pub fn sample_csv(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |_, import| {
        let kind = import.kind.name().trim_end_matches("Import").to_lowercase();
        let headers = [
            (CONTENT_TYPE, "text/csv".to_owned()),
            (
                CONTENT_DISPOSITION,
                format!("attachment; filename=\"{kind}_sample.csv\""),
            ),
        ];
        Ok((headers, import.kind.sample(import.has_account())).into_response())
    })
}

pub fn configuration_page(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        if !import.is_uploaded {
            return redirect(&path(&import, "/upload"));
        }
        let (steps, sample, has_template) = request.app.db.read(|db| {
            Ok((
                steps(db, current, &import, "/configuration")?,
                import.sample(db)?,
                import.template(db)?.is_some(),
            ))
        })?;
        let values: serde_json::Map<String, serde_json::Value> = sample
            .values
            .iter()
            .map(|(name, values)| (name.clone(), json!(values)))
            .collect();
        let offer_template = has_template && request.text("template_hint") == "true";
        show(&Configuration {
            page: request.page(Some(current)),
            import: &import,
            steps,
            sample,
            values: serde_json::Value::from(values).to_string(),
            offer_template,
            number_formats: NUMBER_FORMATS.iter().map(|(name, ..)| *name).collect(),
        })
    })
}

pub fn configure(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        if import.status != "pending" || !import.is_uploaded {
            return redirect(&path(&import, ""));
        }
        let result = request.app.db.write(|db| {
            import.configure(db, |name| request.param(&format!("import[{name}]")))?;
            let import = Import::find(db, current.family.id, import.id)?.ok_or("no import")?;
            import.generate_rows(db, &current.family)?;
            import.sync_mappings(db)
        });
        if let Err(error) = result {
            request.alert(&error.to_string());
            return redirect(&path(&import, "/configuration"));
        }
        request.notice("Import configured successfully.");
        redirect(&path(&import, "/clean"))
    })
}

pub fn apply_template(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        let applied = request.app.db.write(|db| match import.template(db)? {
            Some(template) => import.apply_template(db, template).map(|()| true),
            None => Ok(false),
        })?;
        if applied {
            request.notice("Template applied.");
        } else {
            request.alert("No template found, please manually configure your import.");
        }
        redirect(&path(&import, "/configuration"))
    })
}

fn cells(import: &Import, row: &import::Row, today: jiff::civil::Date) -> Cells {
    let problems = row.problems(import, today);
    let cells = import
        .kind
        .columns(import.has_account())
        .into_iter()
        .map(|field| {
            let wrong: Vec<&str> = problems
                .iter()
                .filter(|(name, _)| *name == field)
                .map(|(_, text)| text.as_str())
                .collect();
            (field, row.get(field).to_owned(), wrong.join(", "))
        })
        .collect();
    Cells { id: row.id, cells }
}

pub fn clean(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        let errors_only = request.text("view") == "errors";
        let address = format!(
            "{}?view={}",
            path(&import, "/clean"),
            if errors_only { "errors" } else { "all" }
        );
        let mut pages = Pages::new(request.text("page"), request.text("per_page"), address);
        let today = current.family.today();
        let found = request.app.db.read(|db| {
            let steps = steps(db, current, &import, "/clean")?;
            let mut wrong = 0;
            let mut total = 0;
            let mut rows = Vec::new();
            let mut all = Vec::new();
            import.each_row(db, |row| {
                let is_wrong = !row.problems(&import, today).is_empty();
                wrong += usize::from(is_wrong);
                if is_wrong || !errors_only {
                    total += 1;
                    all.push(row.id);
                }
                Ok(())
            })?;
            pages.end_at(total);
            for id in all.into_iter().skip(pages.skipped()).take(pages.limit) {
                if let Some(row) = import.row(db, id)? {
                    rows.push(cells(&import, &row, today));
                }
            }
            let is_clean = wrong == 0 && import.row_count(db)? > 0;
            Ok((import.row_count(db)? > 0).then_some((steps, rows, is_clean)))
        })?;
        let Some((steps, rows, is_clean)) = found else {
            request.alert("Please configure your import before proceeding.");
            return redirect(&path(&import, "/configuration"));
        };
        let columns = import
            .kind
            .columns(import.has_account())
            .into_iter()
            .map(|field| (field, import::title(field)))
            .collect();
        show(&Clean {
            page: request.page(Some(current)),
            import: &import,
            steps,
            columns,
            rows,
            is_clean,
            errors_only,
            pages,
        })
    })
}

fn find_row(request: &Request) -> Option<Id> {
    request.text("row").parse().ok()
}

pub fn show_row(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        let today = current.family.today();
        let row = find_row(request);
        let row = request.app.db.read(|db| match row {
            Some(row) => import.row(db, row),
            None => Ok(None),
        })?;
        match row {
            Some(row) => show(&RowPage {
                import: &import,
                row: cells(&import, &row, today),
            }),
            None => Ok(StatusCode::NOT_FOUND.into_response()),
        }
    })
}

pub fn update_row(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        let Some(row) = find_row(request).filter(|_| import.status == "pending") else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        request.app.db.write(|db| {
            for field in import::FIELDS {
                if let Some(value) = request.param(&format!("import_row[{field}]")) {
                    import.change_row(db, row, field, value)?;
                }
            }
            import.sync_mappings(db)
        })?;
        redirect(&path(&import, &format!("/rows/{row}")))
    })
}

/// Assignments on a page, and how many choices all of them may have together, because each line has every choice.
const LINES: usize = 50;
const MOST_CHOICES: usize = 25_000;

/// What the household has for this step.
fn mappables(db: &Connection, family: Id, step: Step) -> Result<Vec<(String, String)>> {
    let own = |choice: label::Choice| (choice.id.to_string(), choice.name);
    Ok(match step {
        Step::Category => {
            let all = label::categories(db, family)?.into_iter();
            all.map(|category| own(category.into())).collect()
        }
        Step::Tag => {
            let all = label::tags(db, family)?.into_iter();
            all.map(|tag| own(tag.into())).collect()
        }
        Step::Account => {
            let all = Account::all_in(db, family)?.into_iter();
            all.filter(|account| !account.is_linked)
                .map(|account| own(account.into()))
                .collect()
        }
        // The kinds are named as in the Rails app.
        Step::AccountType => KINDS
            .iter()
            .map(|kind| (kind.name.to_owned(), spaced(kind.name)))
            .collect(),
    })
}

/// "CreditCard" is "Credit Card".
fn spaced(name: &str) -> String {
    let mut text = String::new();
    for (place, character) in name.chars().enumerate() {
        if place > 0 && character.is_uppercase() {
            text.push(' ');
        }
        text.push(character);
    }
    text
}

pub fn confirm_page(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        let steps_of_import = import.steps();
        if steps_of_import.is_empty() {
            return redirect(&path(&import, ""));
        }
        let today = current.family.today();
        if !request.app.db.read(|db| import.is_clean(db, today))? {
            request.alert("You have invalid data, please edit until all errors are resolved");
            return redirect(&path(&import, "/clean"));
        }
        let total = steps_of_import.len();
        let number = request.text("step").parse().unwrap_or(1).clamp(1, total);
        let Some(&step) = steps_of_import.get(number - 1) else {
            return redirect(&path(&import, ""));
        };
        let (steps, mut lines, choices, has_accounts) = request.app.db.read(|db| {
            let mut lines = import.mappings(db)?;
            lines.retain(|mapping| mapping.step == step);
            Ok((
                steps(db, current, &import, "/confirm")?,
                lines,
                mappables(db, current.family.id, step)?,
                Account::any(db, current.family.id)?,
            ))
        })?;
        let next = if number == total {
            path(&import, "")
        } else {
            path(&import, &format!("/confirm?step={}", number + 1))
        };
        let has_unassigned = step == Step::Account
            && import.account.is_none()
            && lines.iter().any(|line| line.key.is_empty());

        let address = path(&import, &format!("/confirm?step={number}"));
        let mut pages = Pages::new(request.text("page"), "", address);
        pages.is_fixed = true;
        pages.limit = (MOST_CHOICES / choices.len().max(1)).clamp(10, LINES);
        pages.end_at(lines.len());
        if pages.count() > 1 {
            // Nobody should have to look for them on every page.
            lines.sort_by_key(|line| line.is_valid(&import));
        }
        let lines = lines
            .into_iter()
            .skip(pages.skipped())
            .take(pages.limit)
            .collect();
        show(&Confirm {
            page: request.page(Some(current)),
            import: &import,
            steps,
            step,
            number,
            total,
            next,
            has_no_account: has_unassigned && !has_accounts,
            has_unassigned,
            lines,
            choices,
            empty: match step {
                Step::Account | Step::AccountType => "Select an option",
                Step::Category | Step::Tag => "Leave unassigned",
            },
            pages,
        })
    })
}

pub fn update_mapping(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        let Ok(mapping) = request.text("mapping").parse::<Id>() else {
            return Ok(StatusCode::NOT_FOUND.into_response());
        };
        if import.status == "pending" {
            let choice = request
                .param("import_mapping[mappable_id]")
                .or(request.param("import_mapping[value]"))
                .unwrap_or("");
            request
                .app
                .db
                .write(|db| import.assign(db, mapping, choice))?;
        }
        redirect(&request.back_or(&path(&import, "/confirm")))
    })
}

pub fn show_import(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        // The file of an old import that is finished was removed.
        if !import.is_uploaded && import.status == "pending" {
            request.alert("Please finalize your file upload.");
            return redirect(&path(&import, "/upload"));
        }
        let today = current.family.today();
        if import.status == "pending"
            && !request.app.db.read(|db| import.is_publishable(db, today))?
        {
            request.alert("Please finalize your mappings before proceeding.");
            return redirect(&path(&import, "/confirm"));
        }
        let (steps, preview) = request
            .app
            .db
            .read(|db| Ok((steps(db, current, &import, "")?, import.preview(db)?)))?;
        show(&Show {
            page: request.page(Some(current)),
            import: &import,
            steps,
            preview,
        })
    })
}

pub fn publish(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        if import.status != "pending" && import.status != "failed" {
            return redirect(&path(&import, ""));
        }
        let today = current.family.today();
        let (count, publishable) = request
            .app
            .db
            .read(|db| Ok((import.row_count(db)?, import.is_publishable(db, today)?)))?;
        if count > import.kind.max_rows() {
            request.alert(&import.too_many_rows().to_string());
            return redirect(&path(&import, ""));
        }
        if !publishable {
            return redirect(&path(&import, ""));
        }
        let payload = json!({ "import": import.id.to_string() });
        let key = import::job_key(import.id);
        request.app.db.write(|db| {
            import.set_status(db, "importing", None)?;
            job::add(
                db,
                "import_publish",
                Some(current.family.id),
                Some(&key),
                &payload,
            )
        })?;
        request.app.bell.ring();
        request.notice("Your import has started in the background.");
        redirect(&path(&import, ""))
    })
}

pub fn revert(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        if !import.can_revert() {
            return redirect(LIST);
        }
        let payload = json!({ "import": import.id.to_string() });
        let key = import::job_key(import.id);
        request.app.db.write(|db| {
            import.set_status(db, "reverting", None)?;
            job::add(
                db,
                "import_revert",
                Some(current.family.id),
                Some(&key),
                &payload,
            )
        })?;
        request.app.bell.ring();
        request.notice("Import is reverting in the background.");
        redirect(LIST)
    })
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    with_import(request, current, |request, import| {
        // A finished one has to be reverted first, so that nothing is deleted by surprise.
        if import.status != "pending" && import.status != "failed" {
            request.alert("This import cannot be deleted.");
            return redirect(LIST);
        }
        let files = request.app.db.write(|db| import.delete(db))?;
        request.app.storage.delete_all(&files);
        request.notice("Your import has been deleted.");
        redirect(LIST)
    })
}

/// The choices of the configuration form, for the template.
pub fn separators() -> [(&'static str, &'static str); 2] {
    SEPARATORS
}

pub fn strategies() -> [(&'static str, &'static str); 2] {
    STRATEGIES
}

pub fn date_formats() -> impl Iterator<Item = (&'static str, &'static str)> {
    options::DATE_FORMATS.iter()
}
