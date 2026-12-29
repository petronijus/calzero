//! calzero — a native, keyboard-first Google Calendar client for the Linux
//! desktop. The library holds everything that can be tested without a
//! window; `main.rs` only starts the app.

pub mod account;
pub mod auth;
pub mod avatars;
pub mod browsers;
pub mod calendar;
pub mod clients;
pub mod control;
pub mod event;
pub mod google;
mod http;
pub mod ics;
pub mod layout;
pub mod legacy;
pub mod lookup;
pub mod ms;
mod oauth;
pub mod people;
pub mod places;
pub mod recurrence;
pub mod secrets;
pub mod series;
pub mod store;
pub mod sync;
pub mod upcoming;
pub mod update;
pub mod version;
pub mod view;
