//! Microsoft 365 for conferencing: signing one work/school account in and
//! creating a Teams meeting for an event through Microsoft Graph.
//!
//! calzero stays a Google Calendar client; a Microsoft account is only a
//! way to get a Teams join link. The sign-in is the same OAuth 2.0 flow as
//! Google (PKCE + loopback, [`crate::oauth`]), against the Microsoft
//! identity platform; the refresh token goes into the keyring
//! ([`crate::secrets::TokenStore::store_microsoft`]). [`graph`] turns a
//! fresh access token and an event's time into a Teams meeting's join URL.

pub mod auth;
pub mod graph;
