//! What templates use: the data for the layout, and small pieces of HTML.

use askama::Template;
use askama::filters::Safe;
use axum::http::StatusCode;
use axum::response::{Html, IntoResponse, Response};

use super::assets::Assets;
use super::request::{Current, Flash};
use crate::error::Result;

pub struct Page<'a> {
    pub assets: &'a Assets,
    pub path: &'a str,
    pub current: Option<&'a Current>,
    pub flash: Option<&'a Flash>,
}

impl<'a> Page<'a> {
    pub fn new(
        assets: &'a Assets,
        path: &'a str,
        current: Option<&'a Current>,
        flash: Option<&'a Flash>,
    ) -> Self {
        Self {
            assets,
            path,
            current,
            flash,
        }
    }

    pub fn theme(&self) -> &str {
        self.current.map_or("system", |current| &current.user.theme)
    }
}

pub fn show(template: &impl Template) -> Result<Response> {
    show_with(StatusCode::OK, template)
}

/// Shows a form again with its problems. Turbo needs this status to accept a page as the answer to a form.
pub fn show_problems(template: &impl Template) -> Result<Response> {
    show_with(StatusCode::UNPROCESSABLE_ENTITY, template)
}

pub fn show_with(status: StatusCode, template: &impl Template) -> Result<Response> {
    Ok((status, Html(template.render()?)).into_response())
}

/// An icon from https://lucide.dev (ISC licence), as SVG.
pub fn icon(name: &str, classes: &str) -> Safe<String> {
    let icons = include_str!("../data/icons.tsv").lines();
    let shapes = icons
        .filter_map(|line| line.split_once('\t'))
        .find_map(|(known, shapes)| (known == name).then_some(shapes))
        .unwrap_or("");
    Safe(format!(
        r#"<svg aria-hidden="true" width="24" height="24" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" class="shrink-0 {classes}">{shapes}</svg>"#
    ))
}

/// The value of `data-turbo-confirm`: what the dialog asks before something is deleted.
pub fn confirm(title: &str, body: &str, button: &str, variant: &str) -> String {
    // The dialog puts the body into the page as HTML, unlike the other texts, and it can contain a name that
    // somebody typed.
    let body = body
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    serde_json::json!({ "title": title, "body": body, "confirmText": button, "variant": variant })
        .to_string()
}

pub fn confirm_delete(what: &str) -> String {
    confirm(
        &format!("Delete {what}?"),
        &format!("Are you sure you want to delete {what}? This is not reversible."),
        &format!("Delete {what}"),
        "destructive",
    )
}

/// Joins problems the way a sentence does: "a, b, and c".
pub fn sentence(parts: &[&str]) -> String {
    match parts {
        [] => String::new(),
        [only] => (*only).to_owned(),
        [first, second] => format!("{first} and {second}"),
        [start @ .., last] => format!("{}, and {last}", start.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_a_confirmation_are_not_html() {
        let json: serde_json::Value =
            serde_json::from_str(&confirm_delete("<img src=x onerror=alert(1)> \"A\" & B"))
                .unwrap();
        let body = json["body"].as_str().unwrap();
        assert!(!body.contains('<') && body.contains("&lt;img") && body.contains("&amp; B"));
        assert!(json["title"].as_str().unwrap().contains("\"A\" & B?"));
    }

    fn templates(folder: &std::path::Path) -> String {
        let entries = std::fs::read_dir(folder).unwrap();
        let read = |path: std::path::PathBuf| match path.is_dir() {
            true => templates(&path),
            false => std::fs::read_to_string(path).unwrap(),
        };
        entries.map(|entry| read(entry.unwrap().path())).collect()
    }

    #[test]
    fn every_icon_in_a_template_exists() {
        let text = templates(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("templates"));
        // The first argument of `icon` itself, and of the macros that pass it on.
        let mut names: Vec<&str> = [
            "icon(\"",
            "icon_button(\"",
            "round_icon(\"",
            "primary_link(\"",
        ]
        .iter()
        .flat_map(|start| text.split(start).skip(1))
        .filter_map(|rest| rest.split('"').next())
        .collect();
        names.extend(crate::model::options::GOALS.map(|(_, icon, _)| icon));
        names.extend([
            "arrow-up",
            "arrow-down",
            "minus",
            "plus",
            "pie-chart",
            "credit-card",
            "map",
        ]);
        assert!(names.len() > 20);
        for name in names {
            assert!(icon(name, "").0.contains("><"), "no icon {name}");
        }
    }

    #[test]
    fn every_script_in_a_template_exists() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let text = templates(&root.join("templates"));
        let names = text.split("data-controller=\"").skip(1);
        let names = names.filter_map(|rest| rest.split('"').next());
        let names: std::collections::BTreeSet<&str> =
            names.flat_map(str::split_whitespace).collect();
        assert!(names.len() > 10);
        for name in names {
            let file = name.replace("--", "/").replace('-', "_");
            let file = format!("assets/js/controllers/{file}_controller.js");
            assert!(root.join(&file).is_file(), "no script {file}");
        }
    }

    #[test]
    fn sentences() {
        assert_eq!(sentence(&["a"]), "a");
        assert_eq!(sentence(&["a", "b"]), "a and b");
        assert_eq!(sentence(&["a", "b", "c"]), "a, b, and c");
    }
}
