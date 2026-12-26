//! Exporting everything of a household: the job makes a zip file, and the settings page lists what was made.

use std::fs::{self, OpenOptions};
use std::io::BufWriter;
use std::os::unix::fs::OpenOptionsExt;

use askama::Template;
use axum::http::header::{CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::App;
use super::files;
use super::layout::Layout;
use super::request::{Current, Request, redirect};
use super::ui::{Page, show};
use crate::auth::{random, to_hex};
use crate::error::{Error, Result};
use crate::id::Id;
use crate::model::attachment;
use crate::model::export::{self, Export};
use crate::model::family::Family;
use crate::storage;

const RECORD: &str = "FamilyExport";
const FILE: &str = "export_file";
const PROFILE: &str = "/settings/profile";

/// An export as the list shows it.
pub struct Listed {
    pub id: Id,
    pub status: String,
    pub made: String,
    pub filename: String,
}

#[derive(Template)]
#[template(path = "exports/list.html")]
struct List {
    exports: Vec<Listed>,
}

#[derive(Template)]
#[template(path = "exports/new.html")]
struct New<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
}

#[derive(Template)]
#[template(path = "exports/dialog.html")]
struct Dialog;

/// The newest exports of a household, for the list.
pub fn listed(db: &rusqlite::Connection, family: &Family) -> Result<Vec<Listed>> {
    let zone = family.timezone.as_deref();
    Ok(Export::newest(db, family.id)?
        .into_iter()
        .map(|export| Listed {
            id: export.id,
            made: super::imports::moment(&export.created_at, zone),
            filename: export.filename(),
            status: export.status,
        })
        .collect())
}

/// Only admins see the data of everybody in the household.
fn refuse(request: &mut Request) -> Result<Response> {
    request.alert("Access denied");
    redirect("/")
}

pub fn new(request: &mut Request, current: &Current) -> Result<Response> {
    if !current.user.is_admin() {
        return refuse(request);
    }
    if request.frame() == Some("modal") {
        return show(&Dialog);
    }
    let layout = request
        .app
        .db
        .read(|db| Layout::load(db, request, current, &["Home", "Export"]))?;
    show(&New {
        page: request.page(Some(current)),
        layout,
    })
}

pub fn index(request: &mut Request, current: &Current) -> Result<Response> {
    if !current.user.is_admin() {
        return refuse(request);
    }
    let exports = request.app.db.read(|db| listed(db, &current.family))?;
    show(&List { exports })
}

pub fn create(request: &mut Request, current: &Current) -> Result<Response> {
    if !current.user.is_admin() {
        return refuse(request);
    }
    let family = current.family.id;
    let id = request.app.db.write(|db| Export::create(db, family))?;
    let payload = json!({ "export": id.to_string() });
    request.app.later(
        "family_export",
        Some(family),
        Some(&export::job_key(id)),
        &payload,
    )?;
    request.notice("Export started. You'll be able to download it shortly.");
    redirect(PROFILE)
}

pub fn download(request: &mut Request, current: &Current) -> Result<Response> {
    if !current.user.is_admin() {
        return refuse(request);
    }
    let id = request.text("id").parse::<Id>().ok();
    let found = request.app.db.read(|db| {
        let Some(id) = id else { return Ok(None) };
        let Some(export) = Export::find(db, current.family.id, id)? else {
            return Ok(None);
        };
        let blob = attachment::find(db, RECORD, export.id, FILE)?;
        Ok(blob.filter(|_| export.status == "completed"))
    })?;
    let Some(blob) = found else {
        request.alert("Export not ready for download");
        return redirect(PROFILE);
    };
    let headers = [
        (CONTENT_TYPE, "application/zip".to_owned()),
        (
            CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", blob.filename),
        ),
    ];
    Ok((headers, files::send(request.app.storage.open(&blob.key)?)).into_response())
}

/// Makes the file of an export. Called by the worker.
pub fn run(app: &App, family: &Family, id: Id) -> Result<()> {
    let Some(export) = app.db.read(|db| Export::find(db, family.id, id))? else {
        // Deleted with the household in the meantime.
        return Ok(());
    };
    if export.status == "completed" {
        return Ok(());
    }
    app.db
        .write(|db| Export::set_status(db, id, "processing"))?;
    let made = make(app, family, &export);
    if let Err(error) = &made {
        eprintln!("an export failed: {error}");
        app.db.write(|db| Export::set_status(db, id, "failed"))?;
    }
    Ok(())
}

/// Writes the zip into a temporary file, which goes into the storage.
fn make(app: &App, family: &Family, export: &Export) -> Result<()> {
    let name = random::<16>()?;
    let path = std::env::temp_dir().join(format!("export-{}", to_hex(&name)));
    let written = (|| {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        // In one transaction, so that the files agree with each other.
        app.db.read(|db| {
            let transaction = db.unchecked_transaction()?;
            export::write(&transaction, family, BufWriter::new(file))
        })?;
        let size = fs::metadata(&path)?.len();
        let key = storage::new_key()?;
        app.storage.put(&key, &path)?;
        let filename = export.filename();
        let new = attachment::New {
            service: app.storage.service(),
            key: &key,
            filename: &filename,
            content_type: "application/zip",
            size,
        };
        let old = app.db.write(|db| {
            if Export::find(db, family.id, export.id)?.is_none() {
                return Err(Error::from("the export was deleted"));
            }
            let mut old = attachment::attach(db, RECORD, export.id, FILE, &new)?;
            Export::set_status(db, export.id, "completed")?;
            for outdated in Export::take_outdated(db, family.id)? {
                old.extend(attachment::detach(db, RECORD, outdated, None)?);
            }
            Ok(old)
        });
        match old {
            Ok(old) => app.storage.delete_all(&old),
            Err(error) => {
                app.storage.delete_all(&[key]);
                return Err(error);
            }
        }
        Ok(())
    })();
    // Not there if it could not be created.
    let _ = fs::remove_file(&path);
    written
}
