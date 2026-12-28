//! Stylesheets, scripts and images, under the same addresses as in the Rails app.
//!
//! `assets/build.mjs` makes the folder with them. It has the files, `.manifest.json` with the file for each name,
//! and `scripts.json` with the scripts that every page loads.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::response::{IntoResponse, Response};
use serde_json::json;

use super::App;
use super::ui::ICONS;
use crate::error::{Error, Result};

/// The name of a file changes with its content.
const FOREVER: &str = "public, max-age=31536000, immutable";

#[derive(Default)]
pub struct Assets {
    folder: PathBuf,
    /// The file for each name. The file's name contains a hash of its content.
    files: BTreeMap<String, String>,
    /// The script of all pages, and then those that it always needs. Empty without assets.
    scripts: Vec<String>,
}

impl Assets {
    pub fn load(folder: Option<&Path>) -> Result<Self> {
        let Some(folder) = folder else {
            eprintln!("ASSETS_DIR is not set, so pages have no styles and scripts");
            return Ok(Self::default());
        };
        let read = |name: &str| {
            let file = folder.join(name);
            fs::read_to_string(&file).map_err(|error| Error::from(error).at(file.display()))
        };
        let problem = |name, error| Error::Message(format!("{name}: {error}"));
        let files = serde_json::from_str(&read(".manifest.json")?)
            .map_err(|error| problem(".manifest.json", error))?;
        let scripts = serde_json::from_str(&read("scripts.json")?)
            .map_err(|error| problem("scripts.json", error))?;
        Ok(Self {
            folder: folder.to_owned(),
            files,
            scripts,
        })
    }

    pub fn script(&self) -> Option<String> {
        self.scripts.first().map(|file| format!("/assets/{file}"))
    }

    /// Browsers would only find out that they need these after they have the first one, so pages list them.
    pub fn more_scripts(&self) -> impl Iterator<Item = String> {
        let more = self.scripts.iter().skip(1);
        more.map(|file| format!("/assets/{file}"))
    }

    pub fn url(&self, name: &str) -> String {
        let file = self.files.get(name).map_or(name, String::as_str);
        format!("/assets/{file}")
    }
}

/// Only files from the list, so an address can never lead to another file.
pub(super) async fn serve(State(app): State<Arc<App>>, UrlPath(file): UrlPath<String>) -> Response {
    if file == ICONS.file {
        let headers = [
            (CONTENT_TYPE, "image/svg+xml"),
            (CACHE_CONTROL, FOREVER),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ];
        return (headers, ICONS.content.as_str()).into_response();
    }
    if !app.assets.files.values().any(|known| *known == file) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let kind = match file.rsplit_once('.').map(|(_, ending)| ending) {
        Some("css") => "text/css; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    };
    let path = app.assets.folder.join(&file);
    match tokio::task::spawn_blocking(move || fs::read(path)).await {
        Ok(Ok(content)) => {
            let headers = [
                (CONTENT_TYPE, kind),
                (CACHE_CONTROL, FOREVER),
                (X_CONTENT_TYPE_OPTIONS, "nosniff"),
            ];
            (headers, content).into_response()
        }
        _ => StatusCode::NOT_FOUND.into_response(),
    }
}

/// What a phone needs to put the app on its home screen.
pub(super) async fn web_app(State(app): State<Arc<App>>) -> Response {
    let icon = |purpose: &str| json!({ "src": app.assets.url("logo-pwa.png"), "type": "image/png", "sizes": "512x512", "purpose": purpose });
    let manifest = json!({
        "name": "Maybe",
        "short_name": "Maybe",
        "description": "Maybe is your personal finance assistant.",
        "icons": [icon("any"), icon("maskable")],
        "start_url": "/",
        "scope": "/",
        "display": "standalone",
        "display_override": ["fullscreen", "minimal-ui"],
        // What a phone shows when somebody holds the icon of the app.
        "shortcuts": [
            { "name": "Add expense", "url": "/transactions/new", "icons": [icon("any")] },
            { "name": "Add income", "url": "/transactions/new?nature=inflow", "icons": [icon("any")] },
            { "name": "Transactions", "url": "/transactions?clear_filters=true", "icons": [icon("any")] },
        ],
        "theme_color": "#F9F9F9",
        "background_color": "#F9F9F9",
    });
    let headers = [(CONTENT_TYPE, "application/manifest+json")];
    (headers, manifest.to_string()).into_response()
}
