//! Changes open pages: they load again when something of their household changed in the background, and the chat
//! gets its answer while it is written. One WebSocket per page, which `application.js` connects to Turbo.

use std::sync::Arc;

use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use tokio::sync::{broadcast, watch};

use super::App;
use super::request;
use crate::id::Id;

/// Turbo loads the page again and morphs it into the open one.
const REFRESH: &str = r#"<turbo-stream action="refresh"></turbo-stream>"#;

/// What open pages of a household, or of one person, are sent.
#[derive(Clone)]
struct Change {
    to: Id,
    streams: Arc<str>,
}

pub struct Live {
    changes: broadcast::Sender<Change>,
    stopping: watch::Sender<bool>,
}

impl Default for Live {
    fn default() -> Self {
        Self {
            changes: broadcast::channel(64).0,
            stopping: watch::channel(false).0,
        }
    }
}

impl Live {
    pub fn changed(&self, family: Id) {
        self.send(family, REFRESH);
    }

    /// Sends Turbo Streams to the open pages of one person, or of a household.
    pub fn send(&self, to: Id, streams: &str) {
        // Fails only when no page is open.
        let _ = self.changes.send(Change {
            to,
            streams: streams.into(),
        });
    }

    /// Closes every connection, because the server waits for them before it stops.
    pub fn stop(&self) {
        let _ = self.stopping.send(true);
    }
}

pub async fn connect(
    State(app): State<Arc<App>>,
    ConnectInfo(_): ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Response {
    // Another site could open a WebSocket with the cookie of the user.
    if !request::is_own_site(&headers) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let looked_up = {
        let app = app.clone();
        tokio::task::spawn_blocking(move || request::signed_in_ids(&app, &headers)).await
    };
    let Ok(Ok(Some(ids))) = looked_up else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    upgrade
        .max_message_size(1024)
        .on_upgrade(move |socket| serve(app, socket, ids))
}

async fn serve(app: Arc<App>, mut socket: WebSocket, (family, user): (Id, Id)) {
    let mut changes = app.live.changes.subscribe();
    let mut stopping = app.live.stopping.subscribe();
    loop {
        tokio::select! {
            change = changes.recv() => {
                let streams = match change {
                    Ok(change) if change.to == family || change.to == user => change.streams,
                    Ok(_) => continue,
                    // Too many at once: one of them may have been ours.
                    Err(broadcast::error::RecvError::Lagged(_)) => REFRESH.into(),
                    Err(broadcast::error::RecvError::Closed) => return,
                };
                if socket.send(Message::text(&*streams)).await.is_err() {
                    return;
                }
            }
            message = socket.recv() => {
                // Browsers send nothing but the answers to pings, until they leave.
                if !matches!(message, Some(Ok(_))) {
                    return;
                }
            }
            _ = stopping.changed() => return,
        }
    }
}
