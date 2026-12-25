//! Stylesheets, scripts and images, under the same addresses as in the Rails app.
//!
//! Building them is not part of this program yet. `dev.sh` copies them from the Rails image: the folder has the
//! files, `.manifest.json` with the file for each name, and `importmap.json` with the file for each script.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Path as UrlPath, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::response::{IntoResponse, Response};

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
