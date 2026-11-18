//! OAuth refresh tokens in the system keyring: the Secret Service on Linux
//! (gnome-keyring, KeePassXC, KWallet's compatibility layer — whatever owns
//! `org.freedesktop.secrets` on the desktop) and the login Keychain on macOS.
//!
//! Tokens never touch a file or a log: they go from the OAuth exchange
//! straight into the keyring and back. Each Google account is one item,
//! found by its attributes. `oo7` runs on async-io, the same reactor GPUI's
//! executors use, so these calls run on GPUI's background executor without
//! a second runtime. The Keychain calls are blocking, so they too belong on a
//! background executor, never the UI thread.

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
    Keyring(backend::Error),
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

impl From<backend::Error> for Error {
    fn from(e: backend::Error) -> Self {
        Error::Keyring(e)
    }
}

/// Refresh tokens per Google account, in the user's default keyring.
pub struct TokenStore {
    keyring: backend::Keyring,
}

impl TokenStore {
    /// Connects to the system keyring: the Secret Service (or oo7's file
    /// backend inside a Flatpak sandbox), or the login Keychain on macOS.
    pub async fn connect() -> Result<Self, Error> {
        Ok(Self {
            keyring: backend::Keyring::connect().await?,
        })
    }

    /// Stores or replaces the refresh token for `account` (the Google
    /// account's e-mail address).
    pub async fn store(&self, account: &str, token: &RefreshToken) -> Result<(), Error> {
        Ok(self.keyring.store(account, token.expose()).await?)
    }

    /// The refresh token for `account`, if one is stored.
    pub async fn load(&self, account: &str) -> Result<Option<RefreshToken>, Error> {
        let Some(secret) = self.keyring.load(account).await? else {
            return Ok(None);
        };
        let token = std::str::from_utf8(&secret).map_err(|_| Error::Corrupt)?;
        Ok(Some(RefreshToken::new(token)))
    }

    /// Removes the refresh token for `account` (sign-out). Removing one that
    /// does not exist is not an error.
    pub async fn delete(&self, account: &str) -> Result<(), Error> {
        Ok(self.keyring.delete(account).await?)
    }
}

/// The Secret Service, through `oo7`: one item per account, found by its
/// attributes.
#[cfg(not(target_os = "macos"))]
mod backend {
    use std::collections::HashMap;

    pub use oo7::Error;

    /// The attributes of one account's refresh-token item.
    pub(super) fn attributes(account: &str) -> HashMap<&'static str, String> {
        HashMap::from([
            ("application", super::APPLICATION.to_string()),
            ("kind", super::KIND_REFRESH_TOKEN.to_string()),
            ("account", account.to_string()),
        ])
    }

    /// The label the keyring UI (Seahorse, KeePassXC) shows for the item.
    fn label(account: &str) -> String {
        format!("chronos: Google refresh token for {account}")
    }

    pub struct Keyring(oo7::Keyring);

    impl Keyring {
        pub async fn connect() -> Result<Self, Error> {
            Ok(Self(oo7::Keyring::new().await?))
        }

        pub async fn store(&self, account: &str, secret: &str) -> Result<(), Error> {
            self.0.unlock().await?;
            self.0
                .create_item(&label(account), &attributes(account), secret, true)
                .await?;
            Ok(())
        }

        pub async fn load(&self, account: &str) -> Result<Option<Vec<u8>>, Error> {
            self.0.unlock().await?;
            let items = self.0.search_items(&attributes(account)).await?;
            let Some(item) = items.first() else {
                return Ok(None);
            };
            item.unlock().await?;
            Ok(Some(item.secret().await?.to_vec()))
        }

        pub async fn delete(&self, account: &str) -> Result<(), Error> {
            self.0.delete(&attributes(account)).await
        }
    }
}

/// The login Keychain, through Security.framework: one generic password per
/// account (service `chronos`, account `google-refresh-token:<e-mail>`).
#[cfg(target_os = "macos")]
mod backend {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    pub use security_framework::base::Error;

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    pub(super) fn keychain_account(account: &str) -> String {
        format!("{}:{account}", super::KIND_REFRESH_TOKEN)
    }

    pub struct Keyring;

    impl Keyring {
        pub async fn connect() -> Result<Self, Error> {
            Ok(Self)
        }

        pub async fn store(&self, account: &str, secret: &str) -> Result<(), Error> {
            set_generic_password(
                super::APPLICATION,
                &keychain_account(account),
                secret.as_bytes(),
            )
        }

        pub async fn load(&self, account: &str) -> Result<Option<Vec<u8>>, Error> {
            match get_generic_password(super::APPLICATION, &keychain_account(account)) {
                Ok(secret) => Ok(Some(secret)),
                Err(e) if e.code() == NOT_FOUND => Ok(None),
                Err(e) => Err(e),
            }
        }

        pub async fn delete(&self, account: &str) -> Result<(), Error> {
            match delete_generic_password(super::APPLICATION, &keychain_account(account)) {
                Err(e) if e.code() != NOT_FOUND => Err(e),
                _ => Ok(()),
            }
        }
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

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn items_are_keyed_by_application_kind_and_account() {
        let a = backend::attributes("someone@example.com");
        assert_eq!(a["application"], "chronos");
        assert_eq!(a["kind"], "google-refresh-token");
        assert_eq!(a["account"], "someone@example.com");
        assert_eq!(a.len(), 3);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn two_accounts_never_share_an_item() {
        assert_ne!(
            backend::attributes("a@example.com"),
            backend::attributes("b@example.com")
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_items_are_keyed_by_kind_and_account() {
        assert_eq!(
            backend::keychain_account("someone@example.com"),
            "google-refresh-token:someone@example.com"
        );
        assert_ne!(
            backend::keychain_account("a@example.com"),
            backend::keychain_account("b@example.com")
        );
    }
}
