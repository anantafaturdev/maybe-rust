//! Sends stored files to the browser, a part at a time, so that the memory does not grow with the file.

use std::io::{self, Read};
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Body;
use axum::http::header::CONTENT_LENGTH;
use axum::response::{IntoResponse, Response};
use futures_core::Stream;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{Receiver, Sender, channel};
use tokio::task::spawn_blocking;

use crate::storage::Stored;

const PART: u64 = 64 * 1024;

type Content = Box<dyn Read + Send>;

struct Parts(Receiver<io::Result<Vec<u8>>>);

impl Stream for Parts {
    type Item = io::Result<Vec<u8>>;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(context)
    }
}

/// The answer with the content of a file. Called on a worker thread, which does not wait until everything is sent.
pub fn send(file: Stored) -> Response {
    let (sender, parts) = channel(1);
    Handle::current().spawn(read(file.content, sender));
    let mut response = Body::from_stream(Parts(parts)).into_response();
    if let Some(length) = file.length {
        response.headers_mut().insert(CONTENT_LENGTH, length.into());
    }
    response
}

/// Reads the next part when the browser has taken the one before. A slow browser does not keep a worker thread.
async fn read(mut content: Content, sender: Sender<io::Result<Vec<u8>>>) {
    loop {
        let done = spawn_blocking(move || {
            let mut part = Vec::new();
            let read = (&mut content).take(PART).read_to_end(&mut part);
            read.map(|_| (content, part))
        });
        match done
            .await
            .unwrap_or_else(|error| Err(io::Error::other(error)))
        {
            Ok((_, part)) if part.is_empty() => return,
            Ok((rest, part)) => {
                content = rest;
                // Fails when the browser is gone.
                if sender.send(Ok(part)).await.is_err() {
                    return;
                }
            }
            Err(error) => {
                eprintln!("a stored file could not be sent completely: {error}");
                // The connection breaks, so that the browser knows that something is missing.
                let _ = sender.send(Err(error)).await;
                return;
            }
        }
    }
}
