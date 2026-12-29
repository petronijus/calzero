//! OAuth refresh tokens, and the user's own OAuth clients
//! ([`crate::clients`]), in the system keyring: the Secret Service on Linux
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

use sha2::{Digest, Sha256};

/// The attributes that identify calzero' items. `application` keeps them
/// apart from every other app's secrets; `kind` tells a Google calendar
/// account's refresh token apart from the Microsoft identity used for Teams
/// conferencing, so the two never share an item.
const APPLICATION: &str = "calzero";
const KIND_GOOGLE: &str = "google-refresh-token";
const KIND_MICROSOFT: &str = "microsoft-refresh-token";
/// Which OAuth client got a Google account's token: an item of its own, so
/// an older calzero still reads the token.
const KIND_ISSUER: &str = "google-token-client";
/// The user's own OAuth clients: one item, not an account's.
const KIND_CLIENTS: &str = "oauth-clients";
const CLIENTS: &str = "own";

/// An OAuth refresh token. `Debug` and `Display` never print it.
#[derive(Clone, PartialEq, Eq)]
pub struct RefreshToken {
    token: String,
    client_id: Option<String>,
}

impl RefreshToken {
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            token: token.into(),
            client_id: None,
        }
    }

    /// The same token, got by the OAuth client `client_id`.
    pub fn issued_to(self, client_id: impl Into<String>) -> Self {
        Self {
            client_id: Some(client_id.into()),
            ..self
        }
    }

    /// The token itself, for the token endpoint request only.
    pub fn expose(&self) -> &str {
        &self.token
    }

    /// The OAuth client that got it, the only one it works with. `None`
    /// when nobody noted it (a token an older calzero stored).
    pub fn client_id(&self) -> Option<&str> {
        self.client_id.as_deref()
    }

    /// What the keyring keeps beside the token: its client and which token
    /// that was, so it says nothing about one stored later.
    fn issuer(&self) -> Option<String> {
        let id = self.client_id()?;
        Some(format!("{id}\n{}", self.fingerprint()))
    }

    /// With its client, when `issuer` is about this very token.
    fn with_issuer(self, issuer: Option<&str>) -> Self {
        match issuer.and_then(|i| i.split_once('\n')) {
            Some((id, of)) if of == self.fingerprint() => self.issued_to(id),
            _ => self,
        }
    }

    fn fingerprint(&self) -> String {
        let digest = Sha256::digest(self.token.as_bytes());
        digest.iter().map(|b| format!("{b:02x}")).collect()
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
    /// The stored secret is not valid UTF-8: not written by calzero.
    Corrupt,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Keyring(e) => write!(f, "keyring: {e}"),
            Error::Corrupt => f.write_str("the keyring item was not written by calzero"),
        }
    }
}

impl std::error::Error for Error {}

impl Error {
    /// Whether asking again by itself makes sense: not after the user
    /// dismissed the keyring's prompt, which would only come up again.
    pub fn may_pass(&self) -> bool {
        matches!(self, Error::Keyring(e) if !backend::dismissed(e))
    }
}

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
    /// account's e-mail address), and which client got it. Without the
    /// latter the token is still good, so that alone is no failure.
    pub async fn store(&self, account: &str, token: &RefreshToken) -> Result<(), Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        self.keyring
            .store(APPLICATION, KIND_GOOGLE, account, token.expose())
            .await?;
        if let Err(e) = self.store_issuer(account, token).await {
            eprintln!("calzero: the OAuth client of {account}'s token was not noted: {e}");
        }
        Ok(())
    }

    async fn store_issuer(&self, account: &str, token: &RefreshToken) -> Result<(), Error> {
        if let Some(issuer) = token.issuer() {
            self.keyring
                .store(APPLICATION, KIND_ISSUER, account, &issuer)
                .await?;
        }
        Ok(())
    }

    /// Notes which client got `account`'s token (`token` says it), unless
    /// another one was stored since.
    pub async fn note_issuer(&self, account: &str, token: &RefreshToken) -> Result<(), Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        let stored = self.keyring.load(APPLICATION, KIND_GOOGLE, account).await?;
        if stored.as_deref() == Some(token.expose().as_bytes()) {
            self.store_issuer(account, token).await?;
        }
        Ok(())
    }

    /// The refresh token for `account`, if one is stored. A token the app
    /// stored under its former name ([`crate::legacy::FORMER_NAME`]) moves
    /// to calzero's item here: stored anew first, the former item removed
    /// only once that worked. A former item that will not go (a dismissed
    /// confirmation) stays, and the next load tries again.
    pub async fn load(&self, account: &str) -> Result<Option<RefreshToken>, Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        if let Some(secret) = self.keyring.load(APPLICATION, KIND_GOOGLE, account).await? {
            if let Err(e) = self.keyring.delete(FORMER, KIND_GOOGLE, account).await {
                eprintln!("calzero: the former chronos keyring item for {account} stays: {e}");
            }
            let issuer = self.keyring.load(APPLICATION, KIND_ISSUER, account).await?;
            let issuer = issuer.and_then(|i| String::from_utf8(i).ok());
            return Ok(Some(token_of(secret)?.with_issuer(issuer.as_deref())));
        }
        let Some(secret) = self.keyring.load(FORMER, KIND_GOOGLE, account).await? else {
            return Ok(None);
        };
        let token = token_of(secret)?;
        self.keyring
            .store(APPLICATION, KIND_GOOGLE, account, token.expose())
            .await?;
        if let Err(e) = self.keyring.delete(FORMER, KIND_GOOGLE, account).await {
            eprintln!("calzero: the former chronos keyring item for {account} stays: {e}");
        }
        Ok(Some(token))
    }

    /// Removes the refresh token for `account` (sign-out), also one still
    /// stored under the app's former name. Removing one that does not exist
    /// is not an error.
    pub async fn delete(&self, account: &str) -> Result<(), Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        self.keyring
            .delete(APPLICATION, KIND_GOOGLE, account)
            .await?;
        // The token is gone, so the sign-out has worked: a note that stays
        // is about that token alone and says nothing of a later one.
        if let Err(e) = self.keyring.delete(APPLICATION, KIND_ISSUER, account).await {
            eprintln!("calzero: the note on {account}'s OAuth client stays: {e}");
        }
        Ok(self.keyring.delete(FORMER, KIND_GOOGLE, account).await?)
    }

    /// Stores or replaces the Microsoft refresh token for `account` (the
    /// Microsoft 365 user's e-mail), used to create Teams meetings. A
    /// separate `kind`, so it never collides with a Google account of the
    /// same address.
    pub async fn store_microsoft(&self, account: &str, token: &RefreshToken) -> Result<(), Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        Ok(self
            .keyring
            .store(APPLICATION, KIND_MICROSOFT, account, token.expose())
            .await?)
    }

    /// The Microsoft refresh token for `account`, if one is stored.
    pub async fn load_microsoft(&self, account: &str) -> Result<Option<RefreshToken>, Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        match self
            .keyring
            .load(APPLICATION, KIND_MICROSOFT, account)
            .await?
        {
            Some(secret) => Ok(Some(token_of(secret)?)),
            None => Ok(None),
        }
    }

    /// Keeps the user's own OAuth clients (`NAME=value` lines), in place
    /// of the ones there.
    pub async fn store_clients(&self, lines: &str) -> Result<(), Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        Ok(self
            .keyring
            .store(APPLICATION, KIND_CLIENTS, CLIENTS, lines)
            .await?)
    }

    /// The user's own OAuth clients, if any were kept.
    pub async fn load_clients(&self) -> Result<Option<String>, Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        self.keyring
            .load(APPLICATION, KIND_CLIENTS, CLIENTS)
            .await?
            .map(|kept| String::from_utf8(kept).map_err(|_| Error::Corrupt))
            .transpose()
    }

    /// Removes the user's own OAuth clients. Removing none is not an error.
    pub async fn delete_clients(&self) -> Result<(), Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        Ok(self
            .keyring
            .delete(APPLICATION, KIND_CLIENTS, CLIENTS)
            .await?)
    }

    /// Removes the Microsoft refresh token for `account` (disconnecting the
    /// Teams identity). Removing one that does not exist is not an error.
    pub async fn delete_microsoft(&self, account: &str) -> Result<(), Error> {
        let _one = ONE_AT_A_TIME.lock().await;
        Ok(self
            .keyring
            .delete(APPLICATION, KIND_MICROSOFT, account)
            .await?)
    }
}

/// The app's former name in the keyring.
const FORMER: &str = crate::legacy::FORMER_NAME;

/// One keyring operation at a time in the whole process: a load that moves
/// a former item reads, stores and deletes, and a sign-out or sign-in in
/// between would otherwise see its work undone (a deleted token stored
/// back, a new token replaced by the older one).
static ONE_AT_A_TIME: async_lock::Mutex<()> = async_lock::Mutex::new(());

fn token_of(secret: Vec<u8>) -> Result<RefreshToken, Error> {
    let token = String::from_utf8(secret).map_err(|_| Error::Corrupt)?;
    Ok(RefreshToken::new(token))
}

/// The Secret Service, through `oo7`: one item per account, found by its
/// attributes.
#[cfg(not(target_os = "macos"))]
mod backend {
    use std::collections::HashMap;

    pub use oo7::Error;

    /// The attributes of one account's refresh-token item.
    pub(super) fn attributes(
        app: &str,
        kind: &str,
        account: &str,
    ) -> HashMap<&'static str, String> {
        HashMap::from([
            ("application", app.to_string()),
            ("kind", kind.to_string()),
            ("account", account.to_string()),
        ])
    }

    /// The label the keyring UI (Seahorse, KeePassXC) shows for the item.
    fn label(kind: &str, account: &str) -> String {
        match kind {
            super::KIND_CLIENTS => "calzero: your own OAuth clients".to_owned(),
            super::KIND_ISSUER => format!("calzero: OAuth client of {account}'s Google token"),
            super::KIND_MICROSOFT => format!("calzero: Microsoft refresh token for {account}"),
            _ => format!("calzero: Google refresh token for {account}"),
        }
    }

    pub fn dismissed(e: &Error) -> bool {
        matches!(e, Error::DBus(oo7::dbus::Error::Dismissed))
    }

    pub struct Keyring(oo7::Keyring);

    impl Keyring {
        pub async fn connect() -> Result<Self, Error> {
            Ok(Self(oo7::Keyring::new().await?))
        }

        pub async fn store(
            &self,
            app: &str,
            kind: &str,
            account: &str,
            secret: &str,
        ) -> Result<(), Error> {
            self.0.unlock().await?;
            self.0
                .create_item(
                    &label(kind, account),
                    &attributes(app, kind, account),
                    secret,
                    true,
                )
                .await?;
            Ok(())
        }

        pub async fn load(
            &self,
            app: &str,
            kind: &str,
            account: &str,
        ) -> Result<Option<Vec<u8>>, Error> {
            self.0.unlock().await?;
            let items = self.0.search_items(&attributes(app, kind, account)).await?;
            let Some(item) = items.first() else {
                return Ok(None);
            };
            item.unlock().await?;
            Ok(Some(item.secret().await?.to_vec()))
        }

        pub async fn delete(&self, app: &str, kind: &str, account: &str) -> Result<(), Error> {
            self.0.delete(&attributes(app, kind, account)).await
        }
    }
}

/// The login Keychain, through Security.framework: one generic password per
/// account (service `calzero`, account `google-refresh-token:<e-mail>`).
#[cfg(target_os = "macos")]
mod backend {
    use security_framework::passwords::{
        delete_generic_password, get_generic_password, set_generic_password,
    };

    pub use security_framework::base::Error;

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;
    /// `errSecUserCanceled` and `errSecAuthFailed`: the user closed the
    /// Keychain's question, or denied it.
    const REFUSED: [i32; 2] = [-128, -25293];

    pub fn dismissed(e: &Error) -> bool {
        REFUSED.contains(&e.code())
    }

    pub(super) fn keychain_account(kind: &str, account: &str) -> String {
        format!("{kind}:{account}")
    }

    pub struct Keyring;

    impl Keyring {
        pub async fn connect() -> Result<Self, Error> {
            Ok(Self)
        }

        pub async fn store(
            &self,
            app: &str,
            kind: &str,
            account: &str,
            secret: &str,
        ) -> Result<(), Error> {
            set_generic_password(app, &keychain_account(kind, account), secret.as_bytes())
        }

        pub async fn load(
            &self,
            app: &str,
            kind: &str,
            account: &str,
        ) -> Result<Option<Vec<u8>>, Error> {
            match get_generic_password(app, &keychain_account(kind, account)) {
                Ok(secret) => Ok(Some(secret)),
                Err(e) if e.code() == NOT_FOUND => Ok(None),
                Err(e) => Err(e),
            }
        }

        pub async fn delete(&self, app: &str, kind: &str, account: &str) -> Result<(), Error> {
            match delete_generic_password(app, &keychain_account(kind, account)) {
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

    #[test]
    fn a_tokens_client_is_known_only_for_that_token() {
        let token = RefreshToken::new("1//0first").issued_to("some-client");
        let noted = token.issuer().unwrap();
        assert!(!noted.contains("first"), "nothing of the token itself");
        let read = |t: &str, noted| RefreshToken::new(t).with_issuer(noted);
        assert_eq!(read("1//0first", Some(&noted)), token);
        // Stored since by a calzero that notes no client, or never noted.
        assert_eq!(read("1//0second", Some(&noted)).client_id(), None);
        assert_eq!(read("1//0first", None).client_id(), None);
        assert_eq!(RefreshToken::new("1//0first").issuer(), None);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn items_are_keyed_by_application_kind_and_account() {
        let a = backend::attributes(APPLICATION, KIND_GOOGLE, "someone@example.com");
        assert_eq!(a["application"], "calzero");
        assert_eq!(a["kind"], "google-refresh-token");
        assert_eq!(a["account"], "someone@example.com");
        assert_eq!(a.len(), 3);
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn two_accounts_never_share_an_item() {
        assert_ne!(
            backend::attributes(APPLICATION, KIND_GOOGLE, "a@example.com"),
            backend::attributes(APPLICATION, KIND_GOOGLE, "b@example.com")
        );
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn a_google_and_a_microsoft_token_for_one_address_are_separate_items() {
        assert_ne!(
            backend::attributes(APPLICATION, KIND_GOOGLE, "me@work.example"),
            backend::attributes(APPLICATION, KIND_MICROSOFT, "me@work.example")
        );
    }

    #[test]
    fn the_former_name_is_another_item() {
        // The migration in `TokenStore::load` reads the former item and
        // removes it: it must never be calzero's own.
        assert_ne!(APPLICATION, crate::legacy::FORMER_NAME);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_items_are_keyed_by_kind_and_account() {
        assert_eq!(
            backend::keychain_account(KIND_GOOGLE, "someone@example.com"),
            "google-refresh-token:someone@example.com"
        );
        assert_ne!(
            backend::keychain_account(KIND_GOOGLE, "a@example.com"),
            backend::keychain_account(KIND_GOOGLE, "b@example.com")
        );
        assert_ne!(
            backend::keychain_account(KIND_GOOGLE, "me@work.example"),
            backend::keychain_account(KIND_MICROSOFT, "me@work.example")
        );
    }
}
