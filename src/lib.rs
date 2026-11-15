//! chronos — a native, keyboard-first Google Calendar client for the Linux
//! desktop. The library holds everything that can be tested without a
//! window; `main.rs` only starts the app.

pub mod auth;
pub mod calendar;
pub mod event;
mod http;
pub mod layout;
pub mod recurrence;
pub mod secrets;
pub mod series;
pub mod store;
