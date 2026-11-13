//! OAuth refresh tokens in the Secret Service keyring (gnome-keyring,
//! KeePassXC, KWallet's compatibility layer — whatever owns
//! `org.freedesktop.secrets` on the desktop).
//!
//! Tokens never touch a file or a log: they go from the OAuth exchange
//! straight into the keyring and back. Each Google account is one item,
//! found by its attributes. `oo7` runs on async-io, the same reactor GPUI's
//! executors use, so these calls run on GPUI's background executor without
//! a second runtime.

use std::collections::HashMap;
use std::fmt;

/// The attributes that identify chronos' items. `application` keeps them
/// apart from every other app's secrets; `kind` leaves room for other
/// secret types later.
const APPLICATION: &str = "chronos";
const KIND_REFRESH_TOKEN: &str = "google-refresh-token";

/// An OAuth refresh token. `Debug` and `Display` never print it.
#[derive(Clone, PartialEq, Eq)]
pub struct RefreshToken(String);

impl RefreshToken {
    pub fn new(token: impl Into<String>) -> Self {
        Self(token.into())
    }

    /// The token itself, for the token endpoint request only.
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RefreshToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RefreshToken(<redacted>)")
    }
}

#[derive(Debug)]
pub enum Error {
    /// The keyring could not be reached or refused the request (locked and
    /// the unlock prompt was dismissed, no Secret Service provider, …).
    Keyring(oo7::Error),
    /// The stored secret is not valid UTF-8: not written by chronos.
    Corrupt,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Keyring(e) => write!(f, "keyring: {e}"),
            Error::Corrupt => f.write_str("keyring item is not a chronos token"),
        }
    }
}

impl std::error::Error for Error {}

impl From<oo7::Error> for Error {
    fn from(e: oo7::Error) -> Self {
        Error::Keyring(e)
    }
}

/// The attributes of one account's refresh-token item.
fn attributes(account: &str) -> HashMap<&'static str, String> {
    HashMap::from([
        ("application", APPLICATION.to_string()),
        ("kind", KIND_REFRESH_TOKEN.to_string()),
        ("account", account.to_string()),
    ])
}

/// The label the keyring UI (Seahorse, KeePassXC) shows for the item.
fn label(account: &str) -> String {
    format!("chronos: Google refresh token for {account}")
}

/// Refresh tokens per Google account, in the user's default keyring.
pub struct TokenStore {
    keyring: oo7::Keyring,
}

impl TokenStore {
    /// Connects to the Secret Service (or oo7's file backend inside a
    /// Flatpak sandbox).
    pub async fn connect() -> Result<Self, Error> {
        Ok(Self {
            keyring: oo7::Keyring::new().await?,
        })
    }

    /// Stores or replaces the refresh token for `account` (the Google
    /// account's e-mail address).
    pub async fn store(&self, account: &str, token: &RefreshToken) -> Result<(), Error> {
        self.keyring.unlock().await?;
        self.keyring
            .create_item(&label(account), &attributes(account), token.expose(), true)
            .await?;
        Ok(())
    }

    /// The refresh token for `account`, if one is stored.
    pub async fn load(&self, account: &str) -> Result<Option<RefreshToken>, Error> {
        self.keyring.unlock().await?;
        let items = self.keyring.search_items(&attributes(account)).await?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        item.unlock().await?;
        let secret = item.secret().await?;
        let token = std::str::from_utf8(&secret).map_err(|_| Error::Corrupt)?;
        Ok(Some(RefreshToken::new(token)))
    }

    /// Removes the refresh token for `account` (sign-out). Removing one that
    /// does not exist is not an error.
    pub async fn delete(&self, account: &str) -> Result<(), Error> {
        self.keyring.delete(&attributes(account)).await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_never_shows_up_in_debug_output() {
        let token = RefreshToken::new("1//0secret-refresh-token");
        let shown = format!("{token:?} {:?}", Some(token.clone()));
        assert!(!shown.contains("secret"), "{shown}");
    }

    #[test]
    fn items_are_keyed_by_application_kind_and_account() {
        let a = attributes("someone@example.com");
        assert_eq!(a["application"], "chronos");
        assert_eq!(a["kind"], "google-refresh-token");
        assert_eq!(a["account"], "someone@example.com");
        assert_eq!(a.len(), 3);
    }

    #[test]
    fn two_accounts_never_share_an_item() {
        assert_ne!(attributes("a@example.com"), attributes("b@example.com"));
    }
}
