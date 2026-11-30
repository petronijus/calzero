//! Microsoft identity platform sign-in for a desktop app: the OAuth 2.0
//! authorization-code flow with PKCE and a loopback redirect (the shared
//! [`crate::oauth`] core), plus refresh-token rotation.
//!
//! The public client (id and tenant) is compiled in from the build
//! environment (see [`MsApp::built_in`]): a desktop/native app registration
//! in the builder's Microsoft 365 tenant, single-tenant, with the delegated
//! Graph scopes below and "Allow public client flows" on. There is no client
//! secret (a public client has none). The refresh token then goes into the
//! keyring; access tokens live only in memory.

use std::fmt;
use std::io;
use std::time::SystemTime;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use crate::auth::AccessToken;
use crate::http;
use crate::oauth::{self, Loopback};
use crate::secrets::RefreshToken;

/// The delegated scopes calzero asks for: create Teams meetings, read the
/// signed-in user (for the account's name), and a refresh token.
pub const SCOPES: [&str; 5] = [
    "https://graph.microsoft.com/OnlineMeetings.ReadWrite",
    "https://graph.microsoft.com/User.Read",
    "offline_access",
    "openid",
    "profile",
];

/// The short scope whose grant Teams conferencing needs; the response lists
/// granted scopes by their short names.
const MEETINGS_SCOPE: &str = "OnlineMeetings.ReadWrite";

/// The app registration this build carries (client and tenant ids), if any.
/// Neither is a secret — a public client has no secret and these ship in the
/// binary — but they are injected at build time, never committed.
const CLIENT_ID: Option<&str> = option_env!("CALZERO_MS_CLIENT_ID");
const TENANT_ID: Option<&str> = option_env!("CALZERO_MS_TENANT_ID");

/// A Microsoft 365 app registration: the public client id and the tenant it
/// is registered in.
#[derive(Clone)]
pub struct MsApp {
    client_id: String,
    tenant_id: String,
}

impl MsApp {
    pub fn new(client_id: impl Into<String>, tenant_id: impl Into<String>) -> Self {
        Self {
            client_id: client_id.into(),
            tenant_id: tenant_id.into(),
        }
    }

    /// The app compiled into this build, or [`Error::NotConfigured`] when it
    /// was built without the Microsoft ids (no Teams conferencing).
    pub fn built_in() -> Result<Self, Error> {
        match (CLIENT_ID, TENANT_ID) {
            (Some(id), Some(tenant)) if !id.is_empty() && !tenant.is_empty() => {
                Ok(Self::new(id, tenant))
            }
            _ => Err(Error::NotConfigured),
        }
    }

    pub fn client_id(&self) -> &str {
        &self.client_id
    }

    fn authorize_endpoint(&self) -> String {
        format!(
            "https://login.microsoftonline.com/{}/oauth2/v2.0/authorize",
            self.tenant_id
        )
    }

    fn token_endpoint(&self) -> String {
        format!(
            "https://login.microsoftonline.com/{}/oauth2/v2.0/token",
            self.tenant_id
        )
    }
}

impl fmt::Debug for MsApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The ids are not secret, but there is nothing to see here either.
        f.debug_struct("MsApp").finish_non_exhaustive()
    }
}

/// Who signed in, from the ID token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    /// The user's sign-in name (UPN), used as the keyring account and shown
    /// in settings.
    pub username: String,
}

/// The result of a sign-in: who, and the tokens.
#[derive(Debug)]
pub struct Tokens {
    pub identity: Identity,
    pub access: AccessToken,
    pub refresh: RefreshToken,
}

#[derive(Debug)]
pub enum Error {
    /// This build has no Microsoft app registration (no Teams conferencing).
    NotConfigured,
    /// The loopback listener or a browser connection failed.
    Io(io::Error),
    /// Microsoft could not be reached (network, TLS, timeout).
    Http(ureq::Error),
    /// The user declined on the consent screen (the `error` value).
    Denied(String),
    /// Nobody came back from the browser in time.
    TimedOut,
    /// The token endpoint refused the request.
    Microsoft {
        status: u16,
        error: String,
        description: String,
    },
    /// The refresh token is no longer valid (revoked, expired, password
    /// change): the account must connect again.
    Revoked,
    /// The user did not grant the meetings scope on the consent screen.
    MeetingsNotGranted,
    /// No refresh token came back (should not happen with `offline_access`).
    NoRefreshToken,
    /// Microsoft's response could not be understood. The message never
    /// contains response values (they may be tokens).
    BadResponse(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotConfigured => {
                f.write_str("this build has no Microsoft app for Teams conferencing")
            }
            Error::Io(e) => write!(f, "sign-in listener: {e}"),
            Error::Http(e) => write!(f, "Microsoft could not be reached: {e}"),
            Error::Denied(reason) => write!(f, "Microsoft did not grant access ({reason})"),
            Error::TimedOut => f.write_str("sign-in timed out waiting for the browser"),
            Error::Microsoft {
                status,
                error,
                description,
            } => {
                write!(f, "Microsoft refused the request ({status} {error})")?;
                if !description.is_empty() {
                    write!(f, ": {description}")?;
                }
                Ok(())
            }
            Error::Revoked => f.write_str("the Microsoft connection expired; connect again"),
            Error::MeetingsNotGranted => {
                f.write_str("permission to create Teams meetings was not granted")
            }
            Error::NoRefreshToken => f.write_str("Microsoft returned no refresh token"),
            Error::BadResponse(what) => write!(f, "unexpected response from Microsoft: {what}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

impl From<ureq::Error> for Error {
    fn from(e: ureq::Error) -> Self {
        Error::Http(e)
    }
}

impl From<oauth::WaitError> for Error {
    fn from(e: oauth::WaitError) -> Self {
        match e {
            oauth::WaitError::Denied(reason) => Error::Denied(reason),
            oauth::WaitError::TimedOut => Error::TimedOut,
            oauth::WaitError::Io(e) => Error::Io(e),
        }
    }
}

/// A sign-in waiting for the browser to come back.
pub struct SignIn {
    app: MsApp,
    loopback: Loopback,
    /// `http://localhost:<port>`: what the app registration matches (see
    /// [`Loopback::localhost_redirect_uri`]); the consent URL and the code
    /// exchange carry the same.
    redirect_uri: String,
    url: String,
}

impl SignIn {
    /// Binds the loopback listener and builds the consent URL. `login_hint`
    /// pre-selects an account when connecting an existing one again.
    pub fn start(app: MsApp, login_hint: Option<&str>) -> Result<Self, Error> {
        let loopback = Loopback::bind()?;
        let redirect_uri = loopback.localhost_redirect_uri();
        let url = authorization_url(
            &app,
            &redirect_uri,
            loopback.challenge(),
            loopback.state(),
            login_hint,
        );
        Ok(Self {
            app,
            loopback,
            redirect_uri,
            url,
        })
    }

    /// The URL to open in the user's browser.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Waits for the browser's redirect (at most `timeout`) and exchanges
    /// the code for tokens.
    pub async fn finish(self, timeout: std::time::Duration) -> Result<Tokens, Error> {
        let code = self.loopback.wait_for_code(timeout).await?;
        exchange_code(
            &self.app,
            &code,
            self.loopback.verifier(),
            &self.redirect_uri,
        )
        .await
    }
}

/// Gets a new access token (and the rotated refresh token, when Microsoft
/// returns one) for a connected account.
pub async fn refresh(
    app: &MsApp,
    token: &RefreshToken,
) -> Result<(AccessToken, Option<RefreshToken>), Error> {
    #[derive(Deserialize)]
    struct Refreshed {
        access_token: String,
        expires_in: u64,
        refresh_token: Option<String>,
    }

    let issued = SystemTime::now();
    let reply = http::post_form_url(
        app.token_endpoint(),
        vec![
            ("grant_type", "refresh_token".into()),
            ("refresh_token", token.expose().to_owned()),
            ("client_id", app.client_id.clone()),
            ("scope", SCOPES.join(" ")),
        ],
    )
    .await?;
    if reply.status != 200 {
        return Err(match microsoft_error(reply.status, &reply.body) {
            Error::Microsoft { error, .. } if error == "invalid_grant" => Error::Revoked,
            other => other,
        });
    }
    let refreshed: Refreshed = parse_json(&reply.body, "token response")?;
    let rotated = refreshed
        .refresh_token
        .filter(|t| !t.is_empty())
        .map(RefreshToken::new);
    Ok((
        AccessToken::new(refreshed.access_token, refreshed.expires_in, issued),
        rotated,
    ))
}

async fn exchange_code(
    app: &MsApp,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<Tokens, Error> {
    let issued = SystemTime::now();
    let reply = http::post_form_url(
        app.token_endpoint(),
        vec![
            ("grant_type", "authorization_code".into()),
            ("code", code.to_owned()),
            ("code_verifier", verifier.to_owned()),
            ("redirect_uri", redirect_uri.to_owned()),
            ("client_id", app.client_id.clone()),
            ("scope", SCOPES.join(" ")),
        ],
    )
    .await?;
    if reply.status != 200 {
        return Err(microsoft_error(reply.status, &reply.body));
    }
    tokens_from_response(&reply.body, issued)
}

/// Turns the token endpoint's answer to a code exchange into [`Tokens`],
/// checking the meetings scope was granted and who signed in.
fn tokens_from_response(body: &str, issued: SystemTime) -> Result<Tokens, Error> {
    #[derive(Deserialize)]
    struct Exchanged {
        access_token: String,
        expires_in: u64,
        refresh_token: Option<String>,
        id_token: Option<String>,
        #[serde(default)]
        scope: String,
    }

    let response: Exchanged = parse_json(body, "token response")?;
    let granted = response
        .scope
        .split_whitespace()
        .any(|s| s.rsplit('/').next() == Some(MEETINGS_SCOPE));
    if !granted {
        return Err(Error::MeetingsNotGranted);
    }
    let refresh = response
        .refresh_token
        .filter(|t| !t.is_empty())
        .ok_or(Error::NoRefreshToken)?;
    let id_token = response
        .id_token
        .ok_or_else(|| Error::BadResponse("no ID token".into()))?;
    let identity = identity_from_id_token(&id_token)?;
    Ok(Tokens {
        identity,
        access: AccessToken::new(response.access_token, response.expires_in, issued),
        refresh: RefreshToken::new(refresh),
    })
}

/// Reads the sign-in name from an ID token. The signature is not checked:
/// the token came straight from Microsoft's token endpoint over TLS, which
/// OpenID Connect Core (3.1.3.7) accepts in place of signature validation.
fn identity_from_id_token(id_token: &str) -> Result<Identity, Error> {
    #[derive(Deserialize)]
    struct Claims {
        preferred_username: Option<String>,
        upn: Option<String>,
        email: Option<String>,
    }

    let payload = id_token
        .split('.')
        .nth(1)
        .ok_or_else(|| Error::BadResponse("ID token is not a JWT".into()))?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload.trim_end_matches('='))
        .map_err(|_| Error::BadResponse("ID token payload is not base64url".into()))?;
    let claims: Claims = serde_json::from_slice(&bytes)
        .map_err(|e| Error::BadResponse(format!("ID token claims: {}", json_position(&e))))?;
    let username = claims
        .preferred_username
        .or(claims.upn)
        .or(claims.email)
        .filter(|u| !u.is_empty())
        .ok_or_else(|| Error::BadResponse("ID token has no username".into()))?;
    Ok(Identity { username })
}

/// An error response of the Microsoft identity platform.
fn microsoft_error(status: u16, body: &str) -> Error {
    #[derive(Deserialize)]
    struct ErrorBody {
        error: String,
        #[serde(default)]
        error_description: String,
    }

    match serde_json::from_str::<ErrorBody>(body) {
        Ok(e) => Error::Microsoft {
            status,
            error: e.error,
            // The description carries error codes and a correlation id but
            // no secrets; its newlines would clutter a one-line message.
            description: e.error_description.lines().next().unwrap_or("").to_string(),
        },
        Err(_) => Error::Microsoft {
            status,
            error: "unreadable error response".into(),
            description: String::new(),
        },
    }
}

/// Parses JSON without letting serde quote response values (tokens) in the
/// error.
fn parse_json<T: serde::de::DeserializeOwned>(body: &str, what: &str) -> Result<T, Error> {
    serde_json::from_str(body)
        .map_err(|e| Error::BadResponse(format!("{what}: {}", json_position(&e))))
}

fn json_position(e: &serde_json::Error) -> String {
    format!(
        "{:?} error at line {} column {}",
        e.classify(),
        e.line(),
        e.column()
    )
}

fn authorization_url(
    app: &MsApp,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
    login_hint: Option<&str>,
) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("client_id", &app.client_id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("response_mode", "query")
        .append_pair("scope", &SCOPES.join(" "))
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state);
    match login_hint {
        Some(hint) => {
            query.append_pair("login_hint", hint);
        }
        None => {
            query.append_pair("prompt", "select_account");
        }
    }
    format!("{}?{}", app.authorize_endpoint(), query.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn test_app() -> MsApp {
        MsApp::new("the-client-id", "the-tenant-id")
    }

    fn jwt(claims: &str) -> String {
        format!(
            "{}.{}.signature",
            URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256"}"#),
            URL_SAFE_NO_PAD.encode(claims.as_bytes())
        )
    }

    fn token_body(scope: &str, refresh: Option<&str>, claims: &str) -> String {
        serde_json::json!({
            "access_token": "ms.access",
            "expires_in": 3599,
            "refresh_token": refresh,
            "id_token": jwt(claims),
            "scope": scope,
            "token_type": "Bearer",
        })
        .to_string()
    }

    const CLAIMS: &str = r#"{"preferred_username":"alex@work.example"}"#;

    #[test]
    fn the_consent_url_is_the_tenant_endpoint_with_the_scopes() {
        let url = authorization_url(&test_app(), "http://127.0.0.1:4242", "CH", "ST", None);
        let (base, query) = url.split_once('?').unwrap();
        assert_eq!(
            base,
            "https://login.microsoftonline.com/the-tenant-id/oauth2/v2.0/authorize"
        );
        let params: HashMap<String, String> = form_urlencoded::parse(query.as_bytes())
            .into_owned()
            .collect();
        assert_eq!(params["client_id"], "the-client-id");
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:4242");
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["code_challenge"], "CH");
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["state"], "ST");
        assert_eq!(params["prompt"], "select_account");
        assert!(params["scope"].contains("OnlineMeetings.ReadWrite"));
        assert!(params["scope"].contains("offline_access"));
    }

    #[test]
    fn a_sign_in_redirects_to_localhost_as_the_registration_matches() {
        let sign_in = SignIn::start(test_app(), None).unwrap();
        let params: HashMap<String, String> =
            form_urlencoded::parse(sign_in.url().split_once('?').unwrap().1.as_bytes())
                .into_owned()
                .collect();
        let redirect = &params["redirect_uri"];
        assert!(
            redirect.starts_with("http://localhost:"),
            "not 127.0.0.1, which the registration refuses: {redirect}"
        );
        assert_eq!(
            redirect, &sign_in.redirect_uri,
            "the exchange carries the same"
        );
    }

    #[test]
    fn a_login_hint_skips_the_account_chooser() {
        let url = authorization_url(
            &test_app(),
            "http://127.0.0.1:1",
            "c",
            "s",
            Some("alex@work.example"),
        );
        let params: HashMap<String, String> =
            form_urlencoded::parse(url.split_once('?').unwrap().1.as_bytes())
                .into_owned()
                .collect();
        assert_eq!(params["login_hint"], "alex@work.example");
        assert!(!params.contains_key("prompt"));
    }

    #[test]
    fn a_token_response_becomes_tokens_for_the_signed_in_account() {
        let scope = "openid profile OnlineMeetings.ReadWrite User.Read";
        let issued = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        let tokens =
            tokens_from_response(&token_body(scope, Some("ms.refresh"), CLAIMS), issued).unwrap();
        assert_eq!(tokens.identity.username, "alex@work.example");
        assert_eq!(tokens.refresh.expose(), "ms.refresh");
        assert_eq!(tokens.access.expose(), "ms.access");
        assert_eq!(
            tokens.access.expires_at(),
            issued + std::time::Duration::from_secs(3599)
        );
    }

    #[test]
    fn a_sign_in_without_the_meetings_scope_or_a_refresh_token_is_refused() {
        let now = SystemTime::now();
        assert!(matches!(
            tokens_from_response(
                &token_body("openid profile User.Read", Some("r"), CLAIMS),
                now
            ),
            Err(Error::MeetingsNotGranted)
        ));
        assert!(matches!(
            tokens_from_response(&token_body("OnlineMeetings.ReadWrite", None, CLAIMS), now),
            Err(Error::NoRefreshToken)
        ));
    }

    #[test]
    fn the_username_falls_back_through_the_claims() {
        let upn_only = r#"{"upn":"alex@work.example"}"#;
        assert_eq!(
            identity_from_id_token(&jwt(upn_only)).unwrap().username,
            "alex@work.example"
        );
        let none = r#"{"sub":"abc"}"#;
        assert!(matches!(
            identity_from_id_token(&jwt(none)),
            Err(Error::BadResponse(_))
        ));
    }

    #[test]
    fn errors_map_to_reasons_and_never_quote_tokens() {
        let e = microsoft_error(
            400,
            r#"{"error":"invalid_grant","error_description":"AADSTS70008: expired\r\nTrace id: x"}"#,
        );
        assert!(
            matches!(e, Error::Microsoft { status: 400, ref error, ref description, .. }
                if error == "invalid_grant" && description == "AADSTS70008: expired")
        );
        let message = tokens_from_response(
            r#"{"access_token": 1, "expires_in": "ms.secret-looking"}"#,
            SystemTime::now(),
        )
        .unwrap_err()
        .to_string();
        assert!(!message.contains("ms.secret-looking"), "{message}");
    }

    #[test]
    fn built_in_is_the_app_or_a_not_configured_error() {
        // Whether the ids are compiled in depends on the build's env; either
        // way `built_in` only ever gives the app or `NotConfigured`.
        assert!(matches!(
            MsApp::built_in(),
            Ok(_) | Err(Error::NotConfigured)
        ));
    }
}
