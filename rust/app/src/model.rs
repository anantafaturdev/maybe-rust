//! Questions to the database and changes to it, by subject. Everything that changes more than one row must be
//! called inside `Pool::write`, so that it happens completely or not at all.

pub mod family;
pub mod invitation;
pub mod options;
pub mod session;
pub mod setting;
pub mod user;

use crate::clock;

/// The current time, in the form that the database stores.
fn now() -> String {
    clock::timestamp(clock::now())
}
