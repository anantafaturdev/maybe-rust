//! What templates use: the data for the layout, and small pieces of HTML.

use std::borrow::Borrow;

use askama::Template;
use askama::filters::Safe;
use axum::http::StatusCode;
use axum::http::header::CONTENT_TYPE;
use axum::response::{Html, IntoResponse, Response};

use jiff::civil::Date;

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

/// Changes to the page that is open, or none. https://turbo.hotwired.dev/handbook/streams
pub fn stream(actions: &str) -> Response {
    let headers = [(CONTENT_TYPE, "text/vnd.turbo-stream.html; charset=utf-8")];
    (headers, actions.to_owned()).into_response()
}

/// Such as "December 26, 2026".
pub fn long_date(date: impl Borrow<Date>) -> String {
    date.borrow().strftime("%B %d, %Y").to_string()
}

pub const PAGE_SIZES: [usize; 4] = [10, 20, 30, 50];
/// How many links to other pages there are, at most.
const SHOWN_PAGES: usize = 7;

/// Where somebody is in a list that is too long for one page.
pub struct Pages {
    /// Starts at 1.
    pub current: usize,
    /// Rows on a page.
    pub limit: usize,
    /// Nobody can choose how many rows a page has.
    pub is_fixed: bool,
    total: usize,
    /// The address of the first page, with a question mark and everything else that has to stay.
    address: String,
}

impl Pages {
    /// Unusual values become usual ones. The page can still be behind the end: see `end_at`.
    pub fn new(page: &str, limit: &str, address: String) -> Self {
        let limit = limit.parse().ok();
        Self {
            current: page.parse().unwrap_or(1).clamp(1, 1_000_000),
            limit: limit
                .filter(|limit| PAGE_SIZES.contains(limit))
                .unwrap_or(10),
            is_fixed: false,
            total: 0,
            address,
        }
    }

    /// Returns whether there is such a page. If not, this becomes the last one.
    pub fn end_at(&mut self, total: usize) -> bool {
        self.total = total;
        let is_known = self.current <= self.count();
        self.current = self.current.min(self.count());
        is_known
    }

    pub fn skipped(&self) -> usize {
        (self.current - 1) * self.limit
    }

    pub fn count(&self) -> usize {
        self.total.div_ceil(self.limit).max(1)
    }

    pub fn link(&self, page: impl Borrow<usize>) -> String {
        let page = page.borrow();
        let mark = if self.address.ends_with('?') { "" } else { "&" };
        format!("{}{mark}page={page}&per_page={}", self.address, self.limit)
    }

    /// The pages with a link: the first, those around this one, and the last. None is a gap.
    pub fn shown(&self) -> Vec<Option<usize>> {
        let last = self.count();
        if last <= SHOWN_PAGES {
            return (1..=last).map(Some).collect();
        }
        let start = self.current.saturating_sub(SHOWN_PAGES / 2);
        let start = start.clamp(1, last - SHOWN_PAGES + 1);
        let place = |position| match position {
            0 => Some(1),
            1 if start > 1 => None,
            5 if start + SHOWN_PAGES <= last => None,
            6 => Some(last),
            _ => Some(start + position),
        };
        (0..SHOWN_PAGES).map(place).collect()
    }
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
            "menu_link(\"",
            "key(\"",
            "mark(\"",
        ]
        .iter()
        .flat_map(|start| text.split(start).skip(1))
        .filter_map(|rest| rest.split('"').next())
        .collect();
        names.extend(crate::model::options::GOALS.map(|(_, icon, _)| icon));
        names.extend(crate::model::account::KINDS.iter().map(|kind| kind.icon));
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
    fn links_to_pages() {
        let shown = |current: &str, total| {
            let mut pages = Pages::new(current, "10", "/?".into());
            pages.end_at(total);
            let text = |page: Option<usize>| page.map_or("-".into(), |page| page.to_string());
            pages
                .shown()
                .into_iter()
                .map(text)
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(shown("1", 0), "1");
        assert_eq!(shown("9", 11), "1 2");
        assert_eq!(shown("1", 70), "1 2 3 4 5 6 7");
        assert_eq!(shown("1", 71), "1 2 3 4 5 - 8");
        assert_eq!(shown("4", 200), "1 2 3 4 5 - 20");
        assert_eq!(shown("5", 200), "1 - 4 5 6 - 20");
        assert_eq!(shown("16", 200), "1 - 15 16 17 - 20");
        assert_eq!(shown("17", 200), "1 - 16 17 18 19 20");
        assert_eq!(shown("20", 200), "1 - 16 17 18 19 20");

        let mut pages = Pages::new("3", "7", "/?tab=a".into());
        assert_eq!((pages.limit, pages.skipped()), (10, 20));
        assert!(!pages.end_at(20));
        assert_eq!(pages.link(1), "/?tab=a&page=1&per_page=10");
        assert_eq!(Pages::new("-1", "50", String::new()).current, 1);
    }

    #[test]
    fn sentences() {
        assert_eq!(sentence(&["a"]), "a");
        assert_eq!(sentence(&["a", "b"]), "a and b");
        assert_eq!(sentence(&["a", "b", "c"]), "a, b, and c");
    }
}
