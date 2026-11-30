//! Signing accounts in and out, between the OAuth flow ([`crate::auth`]),
//! the keyring ([`crate::secrets`]) and Google's revoke endpoint.
//!
//! The steps that touch the keyring and Google go through [`Keys`], so
//! their order is tested without either; [`Keyring`] is the real one.
//! Deleting the account's local data is the poller's job
//! (`Command::ForgetAccount`), so no pass writes after it.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use futures_lite::FutureExt as _;

use crate::auth::{self, ClientKind, OAuthClient, SignIn};
use crate::secrets::{self, RefreshToken, TokenStore};

/// How long the user has to finish Google's consent screen.
pub const CONSENT_TIMEOUT: Duration = Duration::from_secs(300);

/// Where refresh tokens live and how a grant is revoked.
pub trait Keys {
    fn store(
        &self,
        account: &str,
        token: &RefreshToken,
    ) -> impl Future<Output = Result<(), Error>> + Send;
    fn load(
        &self,
        account: &str,
    ) -> impl Future<Output = Result<Option<RefreshToken>, Error>> + Send;
    fn delete(&self, account: &str) -> impl Future<Output = Result<(), Error>> + Send;
    /// Revokes the grant behind `token` at Google.
    fn revoke(&self, token: &RefreshToken) -> impl Future<Output = Result<(), Error>> + Send;
}

/// The Secret Service keyring and Google's revoke endpoint.
pub struct Keyring(TokenStore);

impl Keyring {
    pub async fn connect() -> Result<Self, Error> {
        Ok(Self(TokenStore::connect().await?))
    }
}

impl Keys for Keyring {
    async fn store(&self, account: &str, token: &RefreshToken) -> Result<(), Error> {
        Ok(self.0.store(account, token).await?)
    }

    async fn load(&self, account: &str) -> Result<Option<RefreshToken>, Error> {
        Ok(self.0.load(account).await?)
    }

    async fn delete(&self, account: &str) -> Result<(), Error> {
        Ok(self.0.delete(account).await?)
    }

    async fn revoke(&self, token: &RefreshToken) -> Result<(), Error> {
        Ok(auth::revoke(token).await?)
    }
}

/// An account that finished signing in; its refresh token is in the
/// keyring.
#[derive(Debug)]
pub struct SignedIn {
    pub email: String,
    pub client: OAuthClient,
    /// The Workspace domain the account belongs to (the ID token's `hd`).
    pub hosted_domain: Option<String>,
    pub refresh: RefreshToken,
    /// Requested scopes the user unticked on the consent screen.
    pub missing_scopes: Vec<&'static str>,
}

/// Starts a sign-in with the build's client of `kind`: the consent URL to
/// open, and the listener waiting for the browser. `again` names the
/// account that signs in again, pre-selected on Google's page; its `kind`
/// is the client it signed in with before
/// ([`ClientKind::for_known_account`]).
pub fn start(kind: ClientKind, again: Option<&str>) -> Result<SignIn, Error> {
    let client = OAuthClient::built_in(kind)?;
    Ok(SignIn::start(client, again)?)
}

/// Waits for the browser (at most [`CONSENT_TIMEOUT`]), exchanges the
/// code and stores the refresh token. `again` is the account that signs in
/// again: another account coming back is refused, its token not kept.
///
/// `cancel` stops the wait when it completes (the user pressed Esc), and
/// the listener closes. It is only heeded until Google's answer arrives:
/// once a token exists it is stored, so the keyring never misses a token
/// Google issued nor holds one the app does not know about.
pub async fn finish(
    sign_in: SignIn,
    again: Option<&str>,
    keys: &impl Keys,
    cancel: impl Future<Output = ()>,
) -> Result<SignedIn, Error> {
    let client = sign_in.client().clone();
    let tokens = async { Ok(sign_in.finish(CONSENT_TIMEOUT).await?) }
        .or(async {
            cancel.await;
            Err(Error::Cancelled)
        })
        .await?;
    keep(client, tokens, again, keys).await
}

/// Stores a sign-in's refresh token under its account.
async fn keep(
    client: OAuthClient,
    tokens: auth::Tokens,
    again: Option<&str>,
    keys: &impl Keys,
) -> Result<SignedIn, Error> {
    let email = tokens.identity.email.clone();
    if let Some(expected) = again
        && !expected.eq_ignore_ascii_case(&email)
    {
        return Err(Error::OtherAccount {
            expected: expected.to_owned(),
            signed_in: email,
        });
    }
    keys.store(&email, &tokens.refresh).await?;
    Ok(SignedIn {
        missing_scopes: tokens.missing_scopes(),
        hosted_domain: tokens.identity.hosted_domain.clone(),
        email,
        client,
        refresh: tokens.refresh,
    })
}

/// Forgets `account`'s token on this computer; with `revoke`, first
/// revokes calzero's access at Google, which signs the account out of
/// calzero on every computer (Google ends the whole grant of the OAuth
/// client, not one token). When Google cannot be reached the token stays,
/// so the sign-out can be tried again; nothing is half done. An account
/// without a token (never signed in here) has nothing to revoke.
pub async fn sign_out(account: &str, revoke: bool, keys: &impl Keys) -> Result<(), Error> {
    if revoke && let Some(token) = keys.load(account).await? {
        keys.revoke(&token).await?;
    }
    keys.delete(account).await
}

#[derive(Debug)]
pub enum Error {
    Auth(auth::Error),
    Keyring(secrets::Error),
    /// The user stopped waiting for the browser.
    Cancelled,
    /// Signing an account in again, Google came back with another one.
    OtherAccount {
        expected: String,
        signed_in: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Auth(e) => e.fmt(f),
            Error::Keyring(e) => e.fmt(f),
            Error::Cancelled => f.write_str("cancelled"),
            Error::OtherAccount {
                expected,
                signed_in,
            } => write!(
                f,
                "Google signed {signed_in} in, not {expected}; choose {expected} on Google's page"
            ),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Auth(e) => Some(e),
            Error::Keyring(e) => Some(e),
            Error::Cancelled | Error::OtherAccount { .. } => None,
        }
    }
}

impl From<auth::Error> for Error {
    fn from(e: auth::Error) -> Self {
        Error::Auth(e)
    }
}

impl From<secrets::Error> for Error {
    fn from(e: secrets::Error) -> Self {
        Error::Keyring(e)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use futures_lite::future::block_on;

    use super::*;
    use crate::auth::{AccessToken, Identity, Tokens};

    /// Keys in memory; `revoke_fails` stands for Google out of reach.
    #[derive(Default)]
    struct FakeKeys {
        tokens: Mutex<HashMap<String, RefreshToken>>,
        revoked: Mutex<Vec<RefreshToken>>,
        revoke_fails: bool,
    }

    impl Keys for FakeKeys {
        async fn store(&self, account: &str, token: &RefreshToken) -> Result<(), Error> {
            self.tokens
                .lock()
                .unwrap()
                .insert(account.into(), token.clone());
            Ok(())
        }

        async fn load(&self, account: &str) -> Result<Option<RefreshToken>, Error> {
            Ok(self.tokens.lock().unwrap().get(account).cloned())
        }

        async fn delete(&self, account: &str) -> Result<(), Error> {
            self.tokens.lock().unwrap().remove(account);
            Ok(())
        }

        async fn revoke(&self, token: &RefreshToken) -> Result<(), Error> {
            if self.revoke_fails {
                return Err(auth::Error::TimedOut.into());
            }
            self.revoked.lock().unwrap().push(token.clone());
            Ok(())
        }
    }

    fn tokens(email: &str, refresh: &str) -> Tokens {
        Tokens {
            identity: Identity {
                email: email.into(),
                hosted_domain: None,
            },
            access: AccessToken::new("access".into(), 3600, std::time::SystemTime::now()),
            refresh: RefreshToken::new(refresh),
            granted_scopes: vec!["https://www.googleapis.com/auth/calendar".into()],
        }
    }

    fn client() -> OAuthClient {
        OAuthClient::new("id", "secret")
    }

    #[test]
    fn a_sign_in_keeps_the_token_under_the_signed_in_account() {
        let keys = FakeKeys::default();
        let signed = block_on(keep(client(), tokens("a@example.com", "r1"), None, &keys)).unwrap();
        assert_eq!(signed.email, "a@example.com");
        assert_eq!(
            block_on(keys.load("a@example.com")).unwrap(),
            Some(RefreshToken::new("r1"))
        );
        assert!(
            !signed.missing_scopes.is_empty(),
            "contacts were not granted"
        );

        // Signing in again replaces the token.
        block_on(keep(
            client(),
            tokens("a@example.com", "r2"),
            Some("A@example.com"),
            &keys,
        ))
        .unwrap();
        assert_eq!(
            block_on(keys.load("a@example.com")).unwrap(),
            Some(RefreshToken::new("r2"))
        );
    }

    #[test]
    fn sign_out_revokes_then_forgets_the_token() {
        let keys = FakeKeys::default();
        block_on(keys.store("a@example.com", &RefreshToken::new("r1"))).unwrap();
        block_on(sign_out("a@example.com", true, &keys)).unwrap();
        assert_eq!(*keys.revoked.lock().unwrap(), [RefreshToken::new("r1")]);
        assert_eq!(block_on(keys.load("a@example.com")).unwrap(), None);
    }

    #[test]
    fn a_sign_out_google_did_not_hear_keeps_the_token() {
        let keys = FakeKeys {
            revoke_fails: true,
            ..FakeKeys::default()
        };
        block_on(keys.store("a@example.com", &RefreshToken::new("r1"))).unwrap();
        assert!(block_on(sign_out("a@example.com", true, &keys)).is_err());
        assert_eq!(
            block_on(keys.load("a@example.com")).unwrap(),
            Some(RefreshToken::new("r1")),
            "kept, so the sign-out can be tried again"
        );
    }

    #[test]
    fn an_account_without_a_token_signs_out_without_google() {
        let keys = FakeKeys {
            revoke_fails: true,
            ..FakeKeys::default()
        };
        block_on(sign_out("a@example.com", true, &keys)).unwrap();
    }

    #[test]
    fn removing_from_this_computer_leaves_the_grant_alone() {
        let keys = FakeKeys {
            revoke_fails: true,
            ..FakeKeys::default()
        };
        block_on(keys.store("a@example.com", &RefreshToken::new("r1"))).unwrap();
        block_on(sign_out("a@example.com", false, &keys)).unwrap();
        assert!(keys.revoked.lock().unwrap().is_empty());
        assert_eq!(block_on(keys.load("a@example.com")).unwrap(), None);
    }

    #[test]
    fn signing_in_again_as_someone_else_keeps_nothing() {
        let keys = FakeKeys::default();
        let Err(Error::OtherAccount {
            expected,
            signed_in,
        }) = block_on(keep(
            client(),
            tokens("b@example.com", "r1"),
            Some("a@example.com"),
            &keys,
        ))
        else {
            panic!("expected the other account to be refused");
        };
        assert_eq!(
            (expected.as_str(), signed_in.as_str()),
            ("a@example.com", "b@example.com")
        );
        assert!(keys.tokens.lock().unwrap().is_empty());
    }

    #[test]
    fn a_cancelled_sign_in_closes_its_listener() {
        let sign_in = SignIn::start(client(), None).unwrap();
        let port: u16 = sign_in
            .url()
            .split("127.0.0.1%3A")
            .nth(1)
            .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|p| p.parse().ok())
            .expect("the redirect port in the consent URL");
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
        let keys = FakeKeys::default();
        let result = block_on(finish(sign_in, None, &keys, async {}));
        assert!(matches!(result, Err(Error::Cancelled)));
        assert!(
            std::net::TcpStream::connect(("127.0.0.1", port)).is_err(),
            "nobody listens after the cancel"
        );
    }

    #[test]
    fn a_kind_the_build_lacks_is_refused_and_named() {
        // A work account whose client this build does not have is never
        // signed in with another one.
        if OAuthClient::built_in(ClientKind::Workspace).is_ok() {
            return;
        }
        let Err(Error::Auth(auth::Error::NotConfigured(kind))) =
            start(ClientKind::Workspace, Some("someone@work.example"))
        else {
            panic!("expected the missing client");
        };
        assert_eq!(kind, ClientKind::Workspace);
    }
}
