//! The categories page, the form of a category and deleting one.

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use rusqlite::Connection;

use super::access::missing;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use super::transaction_form::leave;
use super::ui::{self, Page};
use crate::error::Result;
use crate::id::Id;
use crate::model::category::{self, Draft};
use crate::model::label::{self, Choice};

const LIST: &str = "/categories";
const BREADCRUMBS: &[&str] = &["Home", "Categories"];

struct Row {
    id: Id,
    name: String,
    color: String,
    icon: String,
    is_sub: bool,
    /// By transactions, which need another category first.
    is_used: bool,
}

#[derive(Template)]
#[template(path = "categories/index.html")]
struct Index<'a> {
    page: Page<'a>,
    incomes: Vec<Row>,
    expenses: Vec<Row>,
}

#[derive(Template)]
#[template(path = "categories/form.html")]
struct Form {
    /// None for a new one.
    id: Option<Id>,
    name: String,
    color: String,
    icon: String,
    parent: Option<Id>,
    is_income: bool,
    parents: Vec<Choice>,
    /// Then it cannot be a subcategory itself.
    has_parts: bool,
    problem: &'static str,
}

/// Also for a tag, which is why it says so little about categories.
#[derive(Template)]
#[template(path = "organise/delete.html")]
pub struct Delete {
    pub title: &'static str,
    pub explanation: String,
    pub action: String,
    /// The texts of the button, without and with a replacement.
    pub leave: String,
    pub replace: String,
    pub field: &'static str,
    pub label: &'static str,
    pub prompt: &'static str,
    pub replacements: Vec<Choice>,
}

impl Delete {
    /// Nothing is chosen at first.
    fn none(&self) -> &'static [Id] {
        &[]
    }
}

impl Form {
    fn title(&self) -> &'static str {
        match self.id {
            None => "New category",
            Some(_) => "Edit category",
        }
    }

    fn button(&self) -> &'static str {
        match self.id {
            None => "Create Category",
            Some(_) => "Update Category",
        }
    }

    fn action(&self) -> String {
        match self.id {
            None => LIST.into(),
            Some(id) => format!("{LIST}/{id}"),
        }
    }

    fn classification(&self) -> &'static str {
        if self.is_income { "income" } else { "expense" }
    }

    fn icons(&self) -> [&'static str; 41] {
        category::ICONS
    }

    fn is_color(&self, known: &str) -> bool {
        self.color == known
    }

    fn is_icon(&self, known: &str) -> bool {
        self.icon == known
    }

    fn chosen_parent(&self) -> Vec<Id> {
        self.parent.into_iter().collect()
    }

    /// With what can be its parent.
    fn load_parents(&mut self, db: &Connection, family: Id) -> Result<()> {
        self.has_parts = self.id.is_some() && category::has_subcategories(db, self.id)?;
        let mut categories = label::categories(db, family)?;
        categories.retain(|category| category.parent.is_none() && Some(category.id) != self.id);
        self.parents = categories.into_iter().map(Choice::from).collect();
        Ok(())
    }
}

/// The id in the address.
fn address_id(request: &Request) -> Option<Id> {
    request.text("id").parse().ok()
}

fn find(db: &Connection, family: Id, id: Option<Id>) -> Result<Option<label::Category>> {
    let categories = label::categories(db, family)?;
    Ok(categories
        .into_iter()
        .find(|category| Some(category.id) == id))
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let (categories, used) = request
        .app
        .db
        .read(|db| Ok((label::categories(db, family)?, category::used(db, family)?)))?;
    let (incomes, expenses): (Vec<_>, Vec<_>) = categories
        .into_iter()
        .partition(|category| category.is_income);
    let rows = |list: Vec<label::Category>| {
        list.into_iter()
            .map(|category| Row {
                is_used: used.contains(&category.id),
                is_sub: category.parent.is_some(),
                id: category.id,
                name: category.name,
                color: category.color,
                icon: category.icon,
            })
            .collect()
    };
    ui::show(&Index {
        page: request.page(Some(current)),
        incomes: rows(incomes),
        expenses: rows(expenses),
    })
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let form = request.app.db.read(|db| {
        let color = category::random_color(db)?;
        let mut form = Form {
            id: None,
            name: String::new(),
            color: color.to_owned(),
            icon: "shapes".into(),
            parent: None,
            is_income: false,
            parents: Vec::new(),
            has_parts: false,
            problem: "",
        };
        form.load_parents(db, family)?;
        Ok(form)
    })?;
    show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form)
}

pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let id = address_id(request);
    let form = request.app.db.read(|db| {
        let Some(found) = find(db, family, id)? else {
            return Ok(None);
        };
        let mut form = Form {
            id: Some(found.id),
            name: found.name,
            color: found.color,
            icon: found.icon,
            parent: found.parent,
            is_income: found.is_income,
            parents: Vec::new(),
            has_parts: false,
            problem: "",
        };
        form.load_parents(db, family)?;
        Ok(Some(form))
    })?;
    match form {
        Some(form) => show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &form),
        None => missing(request, current),
    }
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    save(request, current, None)
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(id) = address_id(request) else {
        return missing(request, current);
    };
    save(request, current, Some(id))
}

/// Saves what was typed, or shows it again with what is wrong. A field that was not sent stays as it is.
fn save(request: &mut Request, current: &Current, id: Option<Id>) -> Result<Response> {
    enum Done {
        Saved,
        Problem(Box<Form>),
        Missing,
    }
    let family = current.family.id;
    let done = request.app.db.write(|db| {
        let old = match id {
            None => None,
            Some(id) => match find(db, family, Some(id))? {
                Some(old) => Some(old),
                None => return Ok(Done::Missing),
            },
        };
        let sent = |field: &str| request.param(&format!("category[{field}]"));
        let color = sent("color")
            .or(old.as_ref().map(|old| old.color.as_str()))
            .unwrap_or(category::COLORS[0]);
        let icon = sent("lucide_icon")
            .or(old.as_ref().map(|old| old.icon.as_str()))
            .unwrap_or("");
        let parent = match sent("parent_id") {
            Some(text) => text.parse().ok(),
            None => old.as_ref().and_then(|old| old.parent),
        };
        let draft = Draft {
            name: sent("name")
                .or(old.as_ref().map(|old| old.name.as_str()))
                .unwrap_or(""),
            color,
            icon,
            parent,
            is_income: match sent("classification") {
                Some(text) => text == "income",
                None => old.as_ref().is_some_and(|old| old.is_income),
            },
        };
        match draft.save(db, family, id)? {
            Ok(_) => Ok(Done::Saved),
            Err(problem) => {
                let mut form = Form {
                    id,
                    name: draft.name.to_owned(),
                    // What is not a color must not get into the page.
                    color: Some(draft.color)
                        .filter(|color| category::is_color(color))
                        .unwrap_or(category::COLORS[0])
                        .to_owned(),
                    icon: draft.icon.to_owned(),
                    parent: draft.parent,
                    is_income: draft.is_income,
                    parents: Vec::new(),
                    has_parts: false,
                    problem,
                };
                form.load_parents(db, family)?;
                Ok(Done::Problem(Box::new(form)))
            }
        }
    })?;
    match done {
        Done::Missing => missing(request, current),
        Done::Problem(form) => show_dialog(
            request,
            current,
            StatusCode::UNPROCESSABLE_ENTITY,
            BREADCRUMBS,
            form.as_ref(),
        ),
        Done::Saved => {
            request.notice(match id {
                None => "Category created successfully",
                Some(_) => "Category updated successfully",
            });
            leave(request, &request.page_behind_or(LIST))
        }
    }
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    remove(request, current, None)
}

/// Deletes a category after giving its transactions to the chosen one.
pub fn replace(request: &mut Request, current: &Current) -> Result<Response> {
    let replacement = request.text("replacement_category_id").parse().ok();
    remove(request, current, replacement)
}

fn remove(request: &mut Request, current: &Current, replacement: Option<Id>) -> Result<Response> {
    let Some(id) = address_id(request) else {
        return missing(request, current);
    };
    let family = current.family.id;
    let is_deleted = request
        .app
        .db
        .write(|db| category::delete(db, family, id, replacement))?;
    if !is_deleted {
        return missing(request, current);
    }
    request.notice("Category deleted successfully");
    redirect(&request.page_behind_or(LIST))
}

pub fn deletion_page(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let id = address_id(request);
    let dialog = request.app.db.read(|db| {
        let mut categories = label::categories(db, family)?;
        let Some(position) = categories.iter().position(|category| Some(category.id) == id) else {
            return Ok(None);
        };
        let category = categories.remove(position);
        let name = category.name;
        Ok(Some(Delete {
            title: "Delete category?",
            explanation: format!(
                "By deleting this category, every transaction that has the \"{name}\" category will be \
                 uncategorized. Instead of leaving them uncategorized, you can also assign a new category below."
            ),
            action: format!("{LIST}/{}/deletions", category.id),
            leave: format!("Delete \"{name}\" and leave uncategorized"),
            replace: format!("Delete \"{name}\" and assign new category"),
            field: "replacement_category_id",
            label: "Category",
            prompt: "Select category",
            replacements: categories.into_iter().map(Choice::from).collect(),
        }))
    })?;
    match dialog {
        Some(dialog) => show_dialog(request, current, StatusCode::OK, BREADCRUMBS, &dialog),
        None => missing(request, current),
    }
}

pub fn delete_all(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    request
        .app
        .db
        .write(|db| category::delete_all(db, family))?;
    request.notice("All categories deleted");
    redirect(&request.page_behind_or(LIST))
}

/// Adds the usual categories.
pub fn defaults(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    request
        .app
        .db
        .write(|db| category::add_defaults(db, family))?;
    request.notice("Default categories created successfully");
    redirect(&request.page_behind_or(LIST))
}
