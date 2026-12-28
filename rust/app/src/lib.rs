// Errors are returned, so a bad value stops an import with a message instead of a crash.
#![cfg_attr(
    not(test),
    deny(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

pub mod ai;
pub mod auth;
pub mod bitcoin;
pub mod clock;
pub mod config;
pub mod db;
pub mod error;
pub mod explorer;
pub mod http;
pub mod id;
pub mod imap;
pub mod import;
pub mod mail;
pub mod model;
pub mod money;
pub mod okx;
pub mod pluang;
pub mod prices;
pub mod storage;
pub mod telegram;
pub mod web;
