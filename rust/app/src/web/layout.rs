//! The frame around most pages: navigation, the list of accounts, and the place for the chat.

use askama::Template;
use rusqlite::Connection;

use super::request::{Current, Request, redirect};
use super::ui::{self, Page};
use crate::error::Result;
use crate::model::balance_sheet::{BalanceSheet, Group};
use crate::model::session;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

/// The tabs of the account list, with the link for something new and the place where that leads.
const TABS: [(&str, &str, &str, &str); 3] = [
    (
        "asset",
        "Assets",
        "New asset",
        "classification=asset&step=method_select",
    ),
    (
        "liability",
        "Debts",
        "New debt",
        "classification=liability&step=method_select",
    ),
    ("all", "All", "New account", "step=method_select"),
];

/// Names, addresses and icons. The last one is only on phones, where the chat has no place next to the page.
const NAVIGATION: [(&str, &str, &str); 4] = [
    ("Home", "/", "pie-chart"),
    ("Transactions", "/transactions", "credit-card"),
    ("Budgets", "/budgets", "map"),
    ("Assistant", "/chats", "assistant"),
];

pub struct Layout<'a> {
    pub current: &'a Current,
    pub sheet: BalanceSheet,
    /// The open tab of the account list.
    tab: &'static str,
    /// Whether there is an AI service.
    pub has_ai: bool,
    /// What the chat in the sidebar shows first.
    chat: String,
    /// The last one is the page itself.
    pub breadcrumbs: &'static [&'static str],
}

pub struct Tab<'a> {
    pub id: &'static str,
    pub name: &'static str,
    pub is_open: bool,
    pub new: &'static str,
    pub new_query: &'static str,
    pub groups: Vec<&'a Group>,
}

impl<'a> Layout<'a> {
    pub fn load(
        db: &Connection,
        request: &Request,
        current: &'a Current,
        breadcrumbs: &'static [&'static str],
    ) -> Result<Self> {
        let saved = session::account_tab(db, current.session)?;
        let wanted = request.param("account_sidebar_tab").or(saved.as_deref());
        Ok(Self {
            current,
            sheet: BalanceSheet::load(db, &current.family, current.family.today())?,
            tab: known_tab(wanted).unwrap_or("asset"),
            has_ai: request.app.ai.is_some(),
            chat: match (request.param("chat_view"), current.user.last_viewed_chat) {
                (Some("new"), _) => "/chats/new".into(),
                (Some("all"), _) | (_, None) => "/chats".into(),
                // The list of chats is where somebody left the last one.
                _ if request.path == "/chats" => "/chats".into(),
                (_, Some(chat)) => format!("/chats/{chat}"),
            },
            breadcrumbs,
        })
    }

    pub fn chat_path(&self) -> &str {
        &self.chat
    }

    pub fn tabs(&self) -> impl Iterator<Item = Tab<'_>> {
        let [assets, liabilities] = [&self.sheet.assets.groups, &self.sheet.liabilities.groups];
        TABS.into_iter().map(move |(id, name, new, new_query)| Tab {
            id,
            name,
            is_open: id == self.tab,
            new,
            new_query,
            groups: match id {
                "asset" => assets.iter().collect(),
                "liability" => liabilities.iter().collect(),
                _ => assets.iter().chain(liabilities).collect(),
            },
        })
    }

    pub fn navigation(&self, page: &Page) -> impl Iterator<Item = (&str, &str, &str, bool)> {
        let path = page.path.to_owned();
        NAVIGATION.into_iter().map(move |(name, to, icon)| {
            let is_here = path == to || (to != "/" && path.starts_with(to));
            (name, to, icon, is_here)
        })
    }
}

/// A page with nothing but a dialog, for whoever opens its address directly or sends it with a mistake.
#[derive(Template)]
#[template(path = "layouts/dialog.html")]
struct DialogPage<'a> {
    page: Page<'a>,
    layout: Layout<'a>,
    dialog: String,
}

/// Shows a dialog. The open page only gets the dialog itself, and puts it into one of its frames.
pub fn show_dialog(
    request: &Request,
    current: &Current,
    status: StatusCode,
    breadcrumbs: &'static [&'static str],
    dialog: &impl Template,
) -> Result<Response> {
    if request.frame().is_some() {
        return ui::show_with(status, dialog);
    }
    let dialog = dialog.render()?;
    let load = |db: &Connection| Layout::load(db, request, current, breadcrumbs);
    let layout = request.app.db.read(load)?;
    let page = request.page(Some(current));
    ui::show_with(
        status,
        &DialogPage {
            page,
            layout,
            dialog,
        },
    )
}

fn known_tab(name: Option<&str>) -> Option<&'static str> {
    TABS.map(|(id, ..)| id)
        .into_iter()
        .find(|id| Some(*id) == name)
}

/// Remembers which tab is open. Sent by tabs_controller.js.
pub fn save_tab(request: &mut Request, current: &Current) -> Result<Response> {
    let tab = known_tab(request.param("current_session[tab_value]"));
    if request.text("current_session[tab_key]") == "account_sidebar_tab"
        && let Some(tab) = tab
    {
        let session = current.session;
        request
            .app
            .db
            .write(|db| session::set_account_tab(db, session, tab))?;
    }
    if request.wants_json() {
        return Ok(StatusCode::OK.into_response());
    }
    redirect("/")
}
