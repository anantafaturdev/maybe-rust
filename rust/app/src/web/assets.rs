//! Stylesheets, scripts and images, under the same addresses as in the Rails app.
//!
//! `assets/build.mjs` makes the folder with them. It has the files, `.manifest.json` with the file for each name,
//! and `importmap.json` with the file for each script.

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
use crate::error::{Error, Result};

#[derive(Default)]
pub struct Assets {
    folder: PathBuf,
    /// The file for each name. The file's name contains a hash of its content.
    files: BTreeMap<String, String>,
    /// JSON for `<script type="importmap">`.
    pub importmap: String,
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
        let files = serde_json::from_str(&read(".manifest.json")?)
            .map_err(|error| Error::Message(format!(".manifest.json: {error}")))?;
        Ok(Self {
            folder: folder.to_owned(),
            files,
            importmap: read("importmap.json")?,
        })
    }

    /// All scripts are needed on every page. Browsers would only find out one after the other what the scripts
    /// import, so pages list them.
    pub fn scripts(&self) -> impl Iterator<Item = String> {
        let scripts = self.files.values().filter(|file| file.ends_with(".js"));
        scripts.map(|file| format!("/assets/{file}"))
    }

    pub fn url(&self, name: &str) -> String {
        let file = self.files.get(name).map_or(name, String::as_str);
        format!("/assets/{file}")
    }
}

/// Only files from the list, so an address can never lead to another file.
pub(super) async fn serve(State(app): State<Arc<App>>, UrlPath(file): UrlPath<String>) -> Response {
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
                (CACHE_CONTROL, "public, max-age=31536000, immutable"),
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
        "theme_color": "#F9F9F9",
        "background_color": "#F9F9F9",
    });
    let headers = [(CONTENT_TYPE, "application/manifest+json")];
    (headers, manifest.to_string()).into_response()
}
