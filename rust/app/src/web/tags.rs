//! The pages of tags and merchants. Both have a name and a color.

use std::collections::HashSet;

use askama::Template;
use axum::http::StatusCode;
use axum::response::Response;
use rusqlite::Connection;

use super::access::missing;
use super::categories::Delete;
use super::layout::show_dialog;
use super::request::{Current, Request, redirect};
use super::transaction_form::leave;
use super::ui::{self, Page};
use crate::error::Result;
use crate::id::Id;
use crate::model::category::{COLORS, is_color, random_color};
use crate::model::label::{self, Choice, Label};
use crate::model::{merchant, tag};

/// Which of the two a page is about.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Tag,
    Merchant,
}

impl Kind {
    fn list_path(self) -> &'static str {
        match self {
            Self::Tag => "/tags",
            Self::Merchant => "/family_merchants",
        }
    }

    /// The name of its form, such as in `tag[name]`.
    fn field(self) -> &'static str {
        match self {
            Self::Tag => "tag",
            Self::Merchant => "family_merchant",
        }
    }

    fn breadcrumbs(self) -> &'static [&'static str] {
        match self {
            Self::Tag => &["Home", "Tags"],
            Self::Merchant => &["Home", "Merchants"],
        }
    }

    fn all(self, db: &Connection, family: Id) -> Result<Vec<Label>> {
        match self {
            Self::Tag => label::tags(db, family),
            Self::Merchant => merchant::list(db, family),
        }
    }

    fn save(
        self,
        db: &Connection,
        family: Id,
        id: Option<Id>,
        name: &str,
        color: &str,
    ) -> Result<std::result::Result<Id, &'static str>> {
        match self {
            Self::Tag => tag::save(db, family, id, name, color),
            Self::Merchant => merchant::save(db, family, id, name, color),
        }
    }
}

#[derive(Template)]
#[template(path = "tags/index.html")]
struct Tags<'a> {
    page: Page<'a>,
    tags: Vec<Label>,
    /// Those that transactions have.
    used: HashSet<Id>,
}

#[derive(Template)]
#[template(path = "merchants/index.html")]
struct Merchants<'a> {
    page: Page<'a>,
    merchants: Vec<Label>,
}

#[derive(Template)]
#[template(path = "organise/label_form.html")]
struct Form {
    kind: Kind,
    /// None for a new one.
    id: Option<Id>,
    name: String,
    color: String,
    problem: &'static str,
}

impl Form {
    fn title(&self) -> &'static str {
        match (self.kind, self.id) {
            (Kind::Tag, None) => "New tag",
            (Kind::Tag, Some(_)) => "Edit tag",
            (Kind::Merchant, None) => "New merchant",
            (Kind::Merchant, Some(_)) => "Edit merchant",
        }
    }

    fn button(&self) -> &'static str {
        match (self.kind, self.id) {
            (Kind::Tag, None) => "Create Tag",
            (Kind::Tag, Some(_)) => "Update Tag",
            (Kind::Merchant, None) => "Create Family merchant",
            (Kind::Merchant, Some(_)) => "Update Family merchant",
        }
    }

    fn action(&self) -> String {
        match self.id {
            None => self.kind.list_path().into(),
            Some(id) => format!("{}/{id}", self.kind.list_path()),
        }
    }
}

fn address_id(request: &Request) -> Option<Id> {
    request.text("id").parse().ok()
}

fn find(db: &Connection, kind: Kind, family: Id, id: Option<Id>) -> Result<Option<Label>> {
    let all = kind.all(db, family)?;
    Ok(all.into_iter().find(|label| Some(label.id) == id))
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let (tags, used) = request
        .app
        .db
        .read(|db| Ok((label::tags(db, family)?, tag::used(db, family)?)))?;
    ui::show(&Tags {
        page: request.page(Some(current)),
        tags,
        used,
    })
}

pub fn merchants(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let merchants = request.app.db.read(|db| merchant::list(db, family))?;
    ui::show(&Merchants {
        page: request.page(Some(current)),
        merchants,
    })
}

fn show_new(request: &mut Request, current: &Current, kind: Kind) -> Result<Response> {
    let color = request.app.db.read(random_color)?;
    let form = Form {
        kind,
        id: None,
        name: String::new(),
        color: color.to_owned(),
        problem: "",
    };
    show_dialog(request, current, StatusCode::OK, kind.breadcrumbs(), &form)
}

fn show_edit(request: &mut Request, current: &Current, kind: Kind) -> Result<Response> {
    let id = address_id(request);
    let family = current.family.id;
    let found = request.app.db.read(|db| find(db, kind, family, id))?;
    let Some(found) = found else {
        return missing(request, current);
    };
    let form = Form {
        kind,
        id: Some(found.id),
        name: found.name,
        color: found.color,
        problem: "",
    };
    show_dialog(request, current, StatusCode::OK, kind.breadcrumbs(), &form)
}

/// Saves what was typed, or shows it again with what is wrong. A field that was not sent stays as it is.
fn save(request: &mut Request, current: &Current, kind: Kind, id: Option<Id>) -> Result<Response> {
    let family = current.family.id;
    let done = request.app.db.write(|db| {
        let old = match id {
            None => None,
            Some(id) => match find(db, kind, family, Some(id))? {
                Some(old) => Some(old),
                None => return Ok(None),
            },
        };
        let sent = |field: &str| request.param(&format!("{}[{field}]", kind.field()));
        let name = sent("name")
            .or(old.as_ref().map(|old| old.name.as_str()))
            .unwrap_or("");
        let color = sent("color")
            .or(old.as_ref().map(|old| old.color.as_str()))
            .unwrap_or(COLORS[0]);
        let saved = kind.save(db, family, id, name, color)?;
        Ok(Some(saved.map(|_| ()).map_err(|problem| {
            Form {
                kind,
                id,
                name: name.to_owned(),
                // What is not a color must not get into the page.
                color: Some(color)
                    .filter(|color| is_color(color))
                    .unwrap_or(COLORS[0])
                    .to_owned(),
                problem,
            }
        })))
    })?;
    match done {
        None => missing(request, current),
        Some(Err(form)) => show_dialog(
            request,
            current,
            StatusCode::UNPROCESSABLE_ENTITY,
            kind.breadcrumbs(),
            &form,
        ),
        Some(Ok(())) => {
            request.notice(match (kind, id) {
                (Kind::Tag, None) => "Tag created",
                (Kind::Tag, Some(_)) => "Tag updated",
                (Kind::Merchant, None) => "New merchant created successfully",
                (Kind::Merchant, Some(_)) => "Merchant updated successfully",
            });
            leave(request, &request.page_behind_or(kind.list_path()))
        }
    }
}

fn save_existing(request: &mut Request, current: &Current, kind: Kind) -> Result<Response> {
    let Some(id) = address_id(request) else {
        return missing(request, current);
    };
    save(request, current, kind, Some(id))
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    show_new(request, current, Kind::Tag)
}

pub fn new_merchant(request: &mut Request, current: &Current) -> Result<Response> {
    show_new(request, current, Kind::Merchant)
}

pub fn edit(request: &mut Request, current: &Current) -> Result<Response> {
    show_edit(request, current, Kind::Tag)
}

pub fn edit_merchant(request: &mut Request, current: &Current) -> Result<Response> {
    show_edit(request, current, Kind::Merchant)
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    save(request, current, Kind::Tag, None)
}

pub fn create_merchant(request: &mut Request, current: &Current) -> Result<Response> {
    save(request, current, Kind::Merchant, None)
}

pub fn update(request: &mut Request, current: &Current) -> Result<Response> {
    save_existing(request, current, Kind::Tag)
}

pub fn update_merchant(request: &mut Request, current: &Current) -> Result<Response> {
    save_existing(request, current, Kind::Merchant)
}

pub fn delete(request: &mut Request, current: &Current) -> Result<Response> {
    remove_tag(request, current, None)
}

/// Deletes a tag after giving the chosen one to what had it.
pub fn replace(request: &mut Request, current: &Current) -> Result<Response> {
    let replacement = request.text("replacement_tag_id").parse().ok();
    remove_tag(request, current, replacement)
}

fn remove_tag(
    request: &mut Request,
    current: &Current,
    replacement: Option<Id>,
) -> Result<Response> {
    let Some(id) = address_id(request) else {
        return missing(request, current);
    };
    let family = current.family.id;
    let is_deleted = request
        .app
        .db
        .write(|db| tag::delete(db, family, id, replacement))?;
    if !is_deleted {
        return missing(request, current);
    }
    request.notice("Tag deleted");
    redirect(&request.page_behind_or("/tags"))
}

pub fn deletion_page(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    let id = address_id(request);
    let dialog = request.app.db.read(|db| {
        let mut tags = label::tags(db, family)?;
        let Some(position) = tags.iter().position(|tag| Some(tag.id) == id) else {
            return Ok(None);
        };
        let tag = tags.remove(position);
        let name = tag.name;
        Ok(Some(Delete {
            title: "Delete tag?",
            explanation: format!(
                "{name} will be removed from transactions and other taggable entities. Instead of leaving them \
                 untagged, you can also assign a new tag below."
            ),
            action: format!("/tags/{}/deletions", tag.id),
            leave: format!("Delete \"{name}\""),
            replace: format!("Delete \"{name}\" and assign new tag"),
            field: "replacement_tag_id",
            label: "Tag",
            prompt: "Select tag",
            replacements: tags.into_iter().map(Choice::from).collect(),
        }))
    })?;
    match dialog {
        Some(dialog) => show_dialog(
            request,
            current,
            StatusCode::OK,
            Kind::Tag.breadcrumbs(),
            &dialog,
        ),
        None => missing(request, current),
    }
}

pub fn delete_all(request: &mut Request, current: &Current) -> Result<Response> {
    let family = current.family.id;
    request.app.db.write(|db| tag::delete_all(db, family))?;
    request.notice("All tags deleted");
    redirect(&request.page_behind_or("/tags"))
}

pub fn delete_merchant(request: &mut Request, current: &Current) -> Result<Response> {
    let Some(id) = address_id(request) else {
        return missing(request, current);
    };
    let family = current.family.id;
    let is_deleted = request
        .app
        .db
        .write(|db| merchant::delete(db, family, id))?;
    if !is_deleted {
        return missing(request, current);
    }
    request.notice("Merchant deleted successfully");
    redirect(&request.page_behind_or("/family_merchants"))
}
