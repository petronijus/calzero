//! chronos — a native, keyboard-first Google Calendar client for the Linux
//! desktop. The library holds everything that can be tested without a
//! window; `main.rs` only starts the app.

pub mod auth;
mod http;
pub mod layout;
pub mod secrets;
