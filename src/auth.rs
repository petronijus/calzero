//! Google sign-in for a desktop app: the OAuth 2.0 authorization code flow
//! with PKCE and a loopback redirect (RFC 8252, RFC 7636), plus token
//! refresh and revocation.
//!
//! One sign-in: [`SignIn::start`] binds an ephemeral port on 127.0.0.1 and
//! builds the consent URL; the caller opens it in the browser; Google sends
//! the browser back to the port with a code; [`SignIn::finish`] exchanges
//! the code for tokens. The refresh token then goes into the keyring
//! ([`crate::secrets::TokenStore`]); access tokens live only in memory.
//!
//! Each account kind has its own OAuth client (docs/PLAN.md, Decisions):
//! the Acme Workspace only admits its own internal app. The clients'
//! ids and secrets are compiled in from the build environment (see
//! [`OAuthClient::built_in`]); a desktop client's secret is not
//! confidential to Google, but it never enters the repository.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, SystemTime};

use async_io::{Async, Timer};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_lite::FutureExt;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::http;
use crate::secrets::RefreshToken;

const AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const REVOKE_ENDPOINT: &str = "https://oauth2.googleapis.com/revoke";

/// Read and write events, the only scope chronos cannot work without.
pub const SCOPE_CALENDAR: &str = "https://www.googleapis.com/auth/calendar";

/// Everything the plan needs, asked for in one consent: identity (to know
/// which account signed in), the calendar, and the three sources of guest
/// autocomplete (contacts, "other contacts", the Workspace directory).
pub const SCOPES: [&str; 6] = [
    "openid",
    "email",
    SCOPE_CALENDAR,
    "https://www.googleapis.com/auth/contacts.readonly",
    "https://www.googleapis.com/auth/contacts.other.readonly",
    "https://www.googleapis.com/auth/directory.readonly",
];

/// The Acme Google Workspace domain.
const ACME_DOMAIN: &str = "example.com";

/// How long a browser connection may take to send its request line. A
/// browser's speculative preconnect sends nothing at all; it ends here.
const REQUEST_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// The most of a redirect request read; the request line is what matters.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// An access token counts as expired this long before Google's expiry, so a
/// request started with it does not race the deadline.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

/// Which Google Cloud OAuth client signs an account in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClientKind {
    /// Any consumer Google account (`my-apps` project, External).
    Personal,
    /// Accounts of the Acme Workspace (Internal app in its organisation).
    Acme,
}

impl ClientKind {
    pub const ALL: [ClientKind; 2] = [ClientKind::Personal, ClientKind::Acme];

    /// The client an existing account signs in with again.
    pub fn for_account(email: &str) -> Self {
        match email.rsplit_once('@') {
            Some((_, domain)) if domain.eq_ignore_ascii_case(ACME_DOMAIN) => ClientKind::Acme,
            _ => ClientKind::Personal,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ClientKind::Personal => "Personal Google account",
            ClientKind::Acme => "Acme Workspace account",
        }
    }

    /// The Workspace domain an account of this kind must belong to.
    pub fn hosted_domain(self) -> Option<&'static str> {
        match self {
            ClientKind::Personal => None,
            ClientKind::Acme => Some(ACME_DOMAIN),
        }
    }
}

impl fmt::Display for ClientKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// A Google Cloud "Desktop app" OAuth client. `Debug` never prints the
/// secret.
#[derive(Clone)]
pub struct OAuthClient {
    kind: ClientKind,
    id: String,
    secret: String,
}

impl OAuthClient {
    pub fn new(kind: ClientKind, id: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            kind,
            id: id.into(),
            secret: secret.into(),
        }
    }

    /// The client compiled into this build, from the environment at build
    /// time (`tools/dev/with-oauth.sh` reads them from 1Password):
    /// `CHRONOS_GOOGLE_PERSONAL_CLIENT_ID` / `_SECRET` and
    /// `CHRONOS_GOOGLE_ACME_CLIENT_ID` / `_SECRET`. A build without them
    /// still runs; it just cannot sign that kind of account in.
    pub fn built_in(kind: ClientKind) -> Result<Self, Error> {
        let (id, secret) = match kind {
            ClientKind::Personal => (
                option_env!("CHRONOS_GOOGLE_PERSONAL_CLIENT_ID"),
                option_env!("CHRONOS_GOOGLE_PERSONAL_CLIENT_SECRET"),
            ),
            ClientKind::Acme => (
                option_env!("CHRONOS_GOOGLE_ACME_CLIENT_ID"),
                option_env!("CHRONOS_GOOGLE_ACME_CLIENT_SECRET"),
            ),
        };
        match (id, secret) {
            (Some(id), Some(secret)) if !id.is_empty() && !secret.is_empty() => {
                Ok(Self::new(kind, id, secret))
            }
            _ => Err(Error::NotConfigured(kind)),
        }
    }

    pub fn kind(&self) -> ClientKind {
        self.kind
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

impl fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthClient")
            .field("kind", &self.kind)
            .field("id", &self.id)
            .field("secret", &"<redacted>")
            .finish()
    }
}

/// A short-lived access token. `Debug` never prints the token.
#[derive(Clone)]
pub struct AccessToken {
    token: String,
    expires_at: SystemTime,
}

impl AccessToken {
    /// A token Google issued at `issued` (the moment the request was sent,
    /// so clock time spent in transit only shortens it) for `lifetime_secs`.
    pub(crate) fn new(token: String, lifetime_secs: u64, issued: SystemTime) -> Self {
        Self {
            token,
            expires_at: issued + Duration::from_secs(lifetime_secs),
        }
    }

    /// The token itself, for an `Authorization: Bearer` header only.
    pub fn expose(&self) -> &str {
        &self.token
    }

    pub fn expires_at(&self) -> SystemTime {
        self.expires_at
    }

    /// Whether the token is still good at `now`, with a safety margin.
    pub fn is_fresh_at(&self, now: SystemTime) -> bool {
        now + EXPIRY_MARGIN < self.expires_at
    }

    pub fn is_fresh(&self) -> bool {
        self.is_fresh_at(SystemTime::now())
    }
}

impl fmt::Debug for AccessToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessToken")
            .field("token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// Who signed in, from the ID token.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// The verified e-mail address: the account's key everywhere in chronos.
    pub email: String,
    /// The Workspace domain (`hd` claim); `None` for a consumer account.
    pub hosted_domain: Option<String>,
}

/// The result of a sign-in.
#[derive(Debug)]
pub struct Tokens {
    pub identity: Identity,
    pub access: AccessToken,
    /// Goes into the keyring and nowhere else.
    pub refresh: RefreshToken,
    /// The scopes the user actually granted. Google's consent screen lets
    /// the user untick scopes one by one; only the calendar is required.
    pub granted_scopes: Vec<String>,
}

impl Tokens {
    /// Requested scopes the user did not grant (guest autocomplete sources
    /// that will be missing).
    pub fn missing_scopes(&self) -> Vec<&'static str> {
        SCOPES
            .iter()
            .copied()
            .filter(|s| !matches!(*s, "openid" | "email"))
            .filter(|s| !self.granted_scopes.iter().any(|g| g == s))
            .collect()
    }
}

#[derive(Debug)]
pub enum Error {
    /// This build has no OAuth client for that kind of account.
    NotConfigured(ClientKind),
    /// The loopback listener or a browser connection failed.
    Io(io::Error),
    /// Google could not be reached (network, TLS, timeout).
    Http(ureq::Error),
    /// The user declined on the consent screen (Google's `error` value).
    Denied(String),
    /// Nobody came back from the browser in time.
    TimedOut,
    /// Google's token endpoint refused the request.
    Google {
        status: u16,
        error: String,
        description: String,
    },
    /// The refresh token is no longer valid (revoked, expired, password
    /// change): the account must sign in again.
    Revoked,
    /// The user did not grant calendar access on the consent screen.
    CalendarNotGranted,
    /// Google returned no refresh token (should not happen with
    /// `access_type=offline` and `prompt=consent`).
    NoRefreshToken,
    /// The account is not one this client is for (e.g. a consumer account
    /// through the Acme client).
    WrongAccount { kind: ClientKind, email: String },
    /// Google's response could not be understood. The message never
    /// contains response values (they may be tokens).
    BadResponse(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotConfigured(kind) => {
                write!(f, "this build has no OAuth client for a {kind}")
            }
            Error::Io(e) => write!(f, "sign-in listener: {e}"),
            Error::Http(e) => write!(f, "Google could not be reached: {e}"),
            Error::Denied(reason) => write!(f, "Google did not grant access ({reason})"),
            Error::TimedOut => f.write_str("sign-in timed out waiting for the browser"),
            Error::Google {
                status,
                error,
                description,
            } => {
                write!(f, "Google refused the request ({status} {error})")?;
                if !description.is_empty() {
                    write!(f, ": {description}")?;
                }
                Ok(())
            }
            Error::Revoked => f.write_str("access was revoked; sign in again"),
            Error::CalendarNotGranted => {
                f.write_str("calendar access was not granted on the consent screen")
            }
            Error::NoRefreshToken => f.write_str("Google returned no refresh token"),
            Error::WrongAccount { kind, email } => {
                write!(f, "{email} cannot sign in with the client for: {kind}")
            }
            Error::BadResponse(what) => write!(f, "unexpected response from Google: {what}"),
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

/// A sign-in waiting for the browser to come back.
pub struct SignIn {
    client: OAuthClient,
    listener: Async<TcpListener>,
    redirect_uri: String,
    verifier: String,
    state: String,
    url: String,
}

impl SignIn {
    /// Binds the loopback listener and builds the consent URL. `login_hint`
    /// pre-selects an account when signing an existing account in again.
    pub fn start(client: OAuthClient, login_hint: Option<&str>) -> Result<Self, Error> {
        let listener = Async::<TcpListener>::bind((Ipv4Addr::LOCALHOST, 0))?;
        let port = listener.get_ref().local_addr()?.port();
        let redirect_uri = format!("http://127.0.0.1:{port}");
        let verifier = random_url_token()?;
        let state = random_url_token()?;
        let url = authorization_url(
            &client,
            &redirect_uri,
            &pkce_challenge(&verifier),
            &state,
            login_hint,
        );
        Ok(Self {
            client,
            listener,
            redirect_uri,
            verifier,
            state,
            url,
        })
    }

    /// The URL to open in the user's browser.
    pub fn url(&self) -> &str {
        &self.url
    }

    /// The client this sign-in is for.
    pub fn client(&self) -> &OAuthClient {
        &self.client
    }

    /// Waits for the browser's redirect (at most `timeout`) and exchanges
    /// the code for tokens.
    pub async fn finish(self, timeout: Duration) -> Result<Tokens, Error> {
        let code = self
            .wait_for_code()
            .or(async {
                Timer::after(timeout).await;
                Err(Error::TimedOut)
            })
            .await?;
        exchange_code(&self.client, &code, &self.verifier, &self.redirect_uri).await
    }

    /// Accepts browser connections until one carries this sign-in's state
    /// and either a code or an error. Each connection is served on its own
    /// short-lived thread, so a connection that never sends anything (a
    /// speculative preconnect) cannot hold up the real redirect.
    async fn wait_for_code(&self) -> Result<String, Error> {
        enum Event {
            Accepted(io::Result<(Async<TcpStream>, SocketAddr)>),
            Served(Result<Redirect, async_channel::RecvError>),
        }

        let (served_tx, served_rx) = async_channel::unbounded::<Redirect>();
        loop {
            let event = async { Event::Accepted(self.listener.accept().await) }
                .or(async { Event::Served(served_rx.recv().await) })
                .await;
            match event {
                Event::Accepted(Ok((stream, _))) => {
                    let stream = stream.into_inner()?;
                    let served_tx = served_tx.clone();
                    let state = self.state.clone();
                    std::thread::Builder::new()
                        .name("oauth-redirect".into())
                        .spawn(move || {
                            let _ = served_tx.send_blocking(serve_redirect(stream, &state));
                        })?;
                }
                Event::Accepted(Err(e)) => return Err(e.into()),
                Event::Served(Ok(Redirect::Code(code))) => return Ok(code),
                Event::Served(Ok(Redirect::Denied(reason))) => return Err(Error::Denied(reason)),
                Event::Served(_) => {}
            }
        }
    }
}

/// Gets a new access token for a signed-in account.
pub async fn refresh(client: &OAuthClient, token: &RefreshToken) -> Result<AccessToken, Error> {
    #[derive(Deserialize)]
    struct Refreshed {
        access_token: String,
        expires_in: u64,
    }

    let issued = SystemTime::now();
    let reply = http::post_form(
        TOKEN_ENDPOINT,
        vec![
            ("grant_type", "refresh_token".into()),
            ("refresh_token", token.expose().to_owned()),
            ("client_id", client.id.clone()),
            ("client_secret", client.secret.clone()),
        ],
    )
    .await?;
    if reply.status != 200 {
        return Err(match google_error(reply.status, &reply.body) {
            Error::Google { error, .. } if error == "invalid_grant" => Error::Revoked,
            other => other,
        });
    }
    let refreshed: Refreshed = parse_json(&reply.body, "token response")?;
    Ok(AccessToken::new(
        refreshed.access_token,
        refreshed.expires_in,
        issued,
    ))
}

/// Revokes the grant behind a refresh token (sign-out). A token Google no
/// longer knows counts as revoked.
pub async fn revoke(token: &RefreshToken) -> Result<(), Error> {
    let reply =
        http::post_form(REVOKE_ENDPOINT, vec![("token", token.expose().to_owned())]).await?;
    if reply.status == 200 {
        return Ok(());
    }
    match google_error(reply.status, &reply.body) {
        Error::Google { error, .. } if error == "invalid_token" => Ok(()),
        other => Err(other),
    }
}

async fn exchange_code(
    client: &OAuthClient,
    code: &str,
    verifier: &str,
    redirect_uri: &str,
) -> Result<Tokens, Error> {
    let issued = SystemTime::now();
    let reply = http::post_form(
        TOKEN_ENDPOINT,
        vec![
            ("grant_type", "authorization_code".into()),
            ("code", code.to_owned()),
            ("code_verifier", verifier.to_owned()),
            ("redirect_uri", redirect_uri.to_owned()),
            ("client_id", client.id.clone()),
            ("client_secret", client.secret.clone()),
        ],
    )
    .await?;
    if reply.status != 200 {
        return Err(google_error(reply.status, &reply.body));
    }
    tokens_from_response(client.kind, &reply.body, issued)
}

/// Turns the token endpoint's answer to a code exchange into [`Tokens`],
/// checking what was granted and who signed in.
fn tokens_from_response(kind: ClientKind, body: &str, issued: SystemTime) -> Result<Tokens, Error> {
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
    let granted_scopes: Vec<String> = response
        .scope
        .split_whitespace()
        .map(str::to_owned)
        .collect();
    if !granted_scopes.iter().any(|s| s == SCOPE_CALENDAR) {
        return Err(Error::CalendarNotGranted);
    }
    let refresh = response
        .refresh_token
        .filter(|t| !t.is_empty())
        .ok_or(Error::NoRefreshToken)?;
    let id_token = response
        .id_token
        .ok_or_else(|| Error::BadResponse("no ID token".into()))?;
    let identity = identity_from_id_token(&id_token)?;
    if let Some(domain) = kind.hosted_domain()
        && identity.hosted_domain.as_deref() != Some(domain)
    {
        return Err(Error::WrongAccount {
            kind,
            email: identity.email,
        });
    }
    Ok(Tokens {
        identity,
        access: AccessToken::new(response.access_token, response.expires_in, issued),
        refresh: RefreshToken::new(refresh),
        granted_scopes,
    })
}

/// Reads the identity claims of an ID token. The signature is not checked:
/// the token came straight from Google's token endpoint over TLS, which
/// OpenID Connect Core (3.1.3.7) accepts in place of signature validation.
fn identity_from_id_token(id_token: &str) -> Result<Identity, Error> {
    #[derive(Deserialize)]
    struct Claims {
        email: Option<String>,
        #[serde(default)]
        email_verified: bool,
        hd: Option<String>,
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
    let email = claims
        .email
        .filter(|_| claims.email_verified)
        .ok_or_else(|| Error::BadResponse("ID token has no verified e-mail".into()))?;
    Ok(Identity {
        email,
        hosted_domain: claims.hd,
    })
}

/// An error response of Google's OAuth endpoints.
fn google_error(status: u16, body: &str) -> Error {
    #[derive(Deserialize)]
    struct ErrorBody {
        error: String,
        #[serde(default)]
        error_description: String,
    }

    match serde_json::from_str::<ErrorBody>(body) {
        Ok(e) => Error::Google {
            status,
            error: e.error,
            description: e.error_description,
        },
        Err(_) => Error::Google {
            status,
            error: "unreadable error response".into(),
            description: String::new(),
        },
    }
}

/// Parses JSON without letting serde quote response values (tokens) in
/// the error.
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

/// 32 random bytes as base64url: a PKCE verifier (43 characters, inside
/// RFC 7636's 43..=128) or an unguessable `state`.
fn random_url_token() -> Result<String, Error> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|e| Error::Io(io::Error::other(e.to_string())))?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

/// The S256 PKCE challenge for a verifier.
fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn authorization_url(
    client: &OAuthClient,
    redirect_uri: &str,
    challenge: &str,
    state: &str,
    login_hint: Option<&str>,
) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    query
        .append_pair("client_id", &client.id)
        .append_pair("redirect_uri", redirect_uri)
        .append_pair("response_type", "code")
        .append_pair("scope", &SCOPES.join(" "))
        .append_pair("code_challenge", challenge)
        .append_pair("code_challenge_method", "S256")
        .append_pair("state", state)
        // A refresh token, and a new one on every sign-in.
        .append_pair("access_type", "offline");
    match login_hint {
        Some(hint) => query
            .append_pair("prompt", "consent")
            .append_pair("login_hint", hint),
        None => query.append_pair("prompt", "select_account consent"),
    };
    if let Some(domain) = client.kind.hosted_domain() {
        // Narrows Google's account chooser; the ID token is checked anyway.
        query.append_pair("hd", domain);
    }
    format!("{AUTH_ENDPOINT}?{}", query.finish())
}

/// What one browser request to the loopback port meant.
#[derive(Debug, PartialEq, Eq)]
enum Redirect {
    Code(String),
    Denied(String),
    /// Not the redirect of this sign-in: another path (`/favicon.ico`), a
    /// stale tab of an earlier attempt (wrong `state`), an empty connection.
    Ignored,
}

/// Interprets the request target of a request to the loopback port.
fn parse_redirect(target: &str, state: &str) -> Redirect {
    let Some((path, query)) = target.split_once('?') else {
        return Redirect::Ignored;
    };
    if path != "/" {
        return Redirect::Ignored;
    }
    let (mut code, mut error, mut got_state) = (None, None, None);
    for (key, value) in form_urlencoded::parse(query.as_bytes()) {
        match &*key {
            "code" => code = Some(value.into_owned()),
            "error" => error = Some(value.into_owned()),
            "state" => got_state = Some(value.into_owned()),
            _ => {}
        }
    }
    if got_state.as_deref() != Some(state) {
        return Redirect::Ignored;
    }
    match (code, error) {
        (_, Some(error)) => Redirect::Denied(error),
        (Some(code), None) if !code.is_empty() => Redirect::Code(code),
        _ => Redirect::Ignored,
    }
}

/// The target of a `GET <target> HTTP/1.x` request line.
fn request_target(head: &[u8]) -> Option<&str> {
    let line_end = head.windows(2).position(|w| w == b"\r\n")?;
    let line = std::str::from_utf8(&head[..line_end]).ok()?;
    let mut parts = line.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    (method == "GET" && version.starts_with("HTTP/1.") && parts.next().is_none()).then_some(target)
}

/// Reads one request from a browser connection, answers it with a small
/// page and says what it was. Blocking; runs on its own thread.
fn serve_redirect(mut stream: TcpStream, state: &str) -> Redirect {
    // async-io left the socket non-blocking.
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(REQUEST_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(REQUEST_READ_TIMEOUT));

    let mut head = Vec::with_capacity(1024);
    let mut buf = [0u8; 1024];
    while !head.windows(4).any(|w| w == b"\r\n\r\n") && head.len() < MAX_REQUEST_BYTES {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => head.extend_from_slice(&buf[..n]),
        }
    }
    let outcome = request_target(&head)
        .map(|target| parse_redirect(target, state))
        .unwrap_or(Redirect::Ignored);

    let (status, title, text) = match &outcome {
        Redirect::Code(_) => (
            "200 OK",
            "Signed in",
            "chronos is signed in. You can close this tab.",
        ),
        Redirect::Denied(_) => (
            "200 OK",
            "Sign-in cancelled",
            "Google did not grant access. Go back to chronos to try again.",
        ),
        Redirect::Ignored => ("404 Not Found", "Not found", "Nothing here."),
    };
    let body = format!(
        "<!doctype html><html lang=\"en\"><meta charset=\"utf-8\">\
         <title>chronos: {title}</title>\
         <body style=\"font:16px system-ui;margin:3em;color-scheme:light dark\">\
         <h1 style=\"font-size:1.4em\">{title}</h1><p>{text}</p></body></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n\
         Content-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes());
    let _ = stream.flush();
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_lite::future::block_on;

    fn test_client(kind: ClientKind) -> OAuthClient {
        OAuthClient::new(
            kind,
            "test-client.apps.googleusercontent.com",
            "test-secret",
        )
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
            "access_token": "ya29.access",
            "expires_in": 3599,
            "refresh_token": refresh,
            "id_token": jwt(claims),
            "scope": scope,
            "token_type": "Bearer",
        })
        .to_string()
    }

    const ACME_CLAIMS: &str =
        r#"{"email":"someone@example.com","email_verified":true,"hd":"example.com"}"#;

    #[test]
    fn pkce_challenge_matches_the_rfc_7636_example() {
        assert_eq!(
            pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn random_tokens_are_valid_pkce_verifiers_and_differ() {
        let a = random_url_token().unwrap();
        let b = random_url_token().unwrap();
        assert_eq!(a.len(), 43);
        assert!(
            a.bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        );
        assert_ne!(a, b);
    }

    #[test]
    fn the_consent_url_asks_for_everything_and_never_carries_the_secret() {
        let url = authorization_url(
            &test_client(ClientKind::Acme),
            "http://127.0.0.1:4242",
            "CHALLENGE",
            "STATE",
            None,
        );
        let (base, query) = url.split_once('?').unwrap();
        assert_eq!(base, AUTH_ENDPOINT);
        let params: std::collections::HashMap<String, String> =
            form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect();
        assert_eq!(
            params["client_id"],
            "test-client.apps.googleusercontent.com"
        );
        assert_eq!(params["redirect_uri"], "http://127.0.0.1:4242");
        assert_eq!(params["response_type"], "code");
        assert_eq!(params["scope"], SCOPES.join(" "));
        assert_eq!(params["code_challenge"], "CHALLENGE");
        assert_eq!(params["code_challenge_method"], "S256");
        assert_eq!(params["state"], "STATE");
        assert_eq!(params["access_type"], "offline");
        assert_eq!(params["prompt"], "select_account consent");
        assert_eq!(params["hd"], "example.com");
        assert!(!url.contains("test-secret"));
    }

    #[test]
    fn a_login_hint_skips_the_account_chooser_and_personal_has_no_domain() {
        let url = authorization_url(
            &test_client(ClientKind::Personal),
            "http://127.0.0.1:1",
            "c",
            "s",
            Some("me@example.com"),
        );
        let params: std::collections::HashMap<String, String> =
            form_urlencoded::parse(url.split_once('?').unwrap().1.as_bytes())
                .into_owned()
                .collect();
        assert_eq!(params["prompt"], "consent");
        assert_eq!(params["login_hint"], "me@example.com");
        assert!(!params.contains_key("hd"));
    }

    #[test]
    fn redirects_are_matched_on_path_and_state() {
        assert_eq!(
            parse_redirect("/?state=S&code=4%2F0Ab_c&scope=x", "S"),
            Redirect::Code("4/0Ab_c".into())
        );
        assert_eq!(
            parse_redirect("/?error=access_denied&state=S", "S"),
            Redirect::Denied("access_denied".into())
        );
        assert_eq!(parse_redirect("/?state=OLD&code=c", "S"), Redirect::Ignored);
        assert_eq!(parse_redirect("/?code=c", "S"), Redirect::Ignored);
        assert_eq!(parse_redirect("/favicon.ico", "S"), Redirect::Ignored);
        assert_eq!(
            parse_redirect("/other?state=S&code=c", "S"),
            Redirect::Ignored
        );
        assert_eq!(parse_redirect("/?state=S&code=", "S"), Redirect::Ignored);
    }

    #[test]
    fn only_get_request_lines_yield_a_target() {
        assert_eq!(
            request_target(b"GET /?code=1 HTTP/1.1\r\nHost: x\r\n\r\n"),
            Some("/?code=1")
        );
        assert_eq!(request_target(b"POST / HTTP/1.1\r\n\r\n"), None);
        assert_eq!(request_target(b"GET / HTTP/1.1"), None);
        assert_eq!(request_target(b""), None);
    }

    #[test]
    fn a_token_response_becomes_tokens_for_the_signed_in_account() {
        let scope =
            format!("openid {SCOPE_CALENDAR} https://www.googleapis.com/auth/userinfo.email");
        let issued = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let tokens = tokens_from_response(
            ClientKind::Acme,
            &token_body(&scope, Some("1//refresh"), ACME_CLAIMS),
            issued,
        )
        .unwrap();
        assert_eq!(tokens.identity.email, "someone@example.com");
        assert_eq!(tokens.identity.hosted_domain.as_deref(), Some("example.com"));
        assert_eq!(tokens.refresh.expose(), "1//refresh");
        assert_eq!(tokens.access.expose(), "ya29.access");
        assert_eq!(
            tokens.access.expires_at(),
            issued + Duration::from_secs(3599)
        );
        assert_eq!(
            tokens.missing_scopes(),
            vec![
                "https://www.googleapis.com/auth/contacts.readonly",
                "https://www.googleapis.com/auth/contacts.other.readonly",
                "https://www.googleapis.com/auth/directory.readonly",
            ]
        );
    }

    #[test]
    fn a_sign_in_without_calendar_access_or_refresh_token_is_refused() {
        let now = SystemTime::now();
        assert!(matches!(
            tokens_from_response(
                ClientKind::Acme,
                &token_body("openid email", Some("r"), ACME_CLAIMS),
                now
            ),
            Err(Error::CalendarNotGranted)
        ));
        assert!(matches!(
            tokens_from_response(
                ClientKind::Acme,
                &token_body(SCOPE_CALENDAR, None, ACME_CLAIMS),
                now
            ),
            Err(Error::NoRefreshToken)
        ));
    }

    #[test]
    fn the_acme_client_only_accepts_acme_accounts() {
        let consumer = r#"{"email":"someone@gmail.com","email_verified":true}"#;
        let result = tokens_from_response(
            ClientKind::Acme,
            &token_body(SCOPE_CALENDAR, Some("r"), consumer),
            SystemTime::now(),
        );
        assert!(matches!(
            result,
            Err(Error::WrongAccount {
                kind: ClientKind::Acme,
                ..
            })
        ));
        // The personal client takes any account.
        assert!(
            tokens_from_response(
                ClientKind::Personal,
                &token_body(SCOPE_CALENDAR, Some("r"), consumer),
                SystemTime::now()
            )
            .is_ok()
        );
    }

    #[test]
    fn an_unverified_email_is_not_an_identity() {
        let claims = r#"{"email":"someone@example.com","email_verified":false,"hd":"example.com"}"#;
        assert!(matches!(
            identity_from_id_token(&jwt(claims)),
            Err(Error::BadResponse(_))
        ));
    }

    #[test]
    fn parse_errors_never_quote_response_values() {
        let body = r#"{"access_token": 12345678, "expires_in": "ya29.secret-looking"}"#;
        let message = tokens_from_response(ClientKind::Personal, body, SystemTime::now())
            .unwrap_err()
            .to_string();
        assert!(
            !message.contains("12345678") && !message.contains("ya29"),
            "{message}"
        );
    }

    #[test]
    fn google_errors_map_to_reasons() {
        let e = google_error(
            400,
            r#"{"error":"invalid_grant","error_description":"Bad Request"}"#,
        );
        assert!(
            matches!(e, Error::Google { status: 400, ref error, .. } if error == "invalid_grant")
        );
        let e = google_error(502, "<html>bad gateway</html>");
        assert!(matches!(e, Error::Google { status: 502, .. }));
    }

    #[test]
    fn secrets_never_show_up_in_debug_output() {
        let client = test_client(ClientKind::Personal);
        let access = AccessToken::new("ya29.access".into(), 60, SystemTime::now());
        let shown = format!("{client:?} {access:?}");
        assert!(
            !shown.contains("test-secret") && !shown.contains("ya29"),
            "{shown}"
        );
    }

    #[test]
    fn access_tokens_expire_early() {
        let issued = SystemTime::UNIX_EPOCH;
        let token = AccessToken::new("t".into(), 3600, issued);
        assert!(token.is_fresh_at(issued + Duration::from_secs(3000)));
        assert!(!token.is_fresh_at(issued + Duration::from_secs(3541)));
    }

    #[test]
    fn accounts_pick_their_client() {
        assert_eq!(ClientKind::for_account("a@example.com"), ClientKind::Acme);
        assert_eq!(ClientKind::for_account("a@EXAMPLE.COM"), ClientKind::Acme);
        assert_eq!(
            ClientKind::for_account("a@example.org"),
            ClientKind::Personal
        );
        assert_eq!(
            ClientKind::for_account("a@not-example.com"),
            ClientKind::Personal
        );
    }

    /// Plays the browser on its own thread: optionally opens an idle
    /// connection first (a speculative preconnect), then requests each
    /// target in turn, waiting for each page. Returns the pages. The
    /// listener only serves while `wait` runs, so join after it.
    fn browser(
        port: u16,
        targets: Vec<String>,
        preconnect: bool,
    ) -> std::thread::JoinHandle<Vec<String>> {
        std::thread::spawn(move || {
            let _idle = preconnect.then(|| TcpStream::connect(("127.0.0.1", port)).unwrap());
            targets
                .into_iter()
                .map(|target| {
                    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(10)))
                        .unwrap();
                    write!(
                        stream,
                        "GET {target} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"
                    )
                    .unwrap();
                    let mut page = String::new();
                    stream.read_to_string(&mut page).unwrap();
                    page
                })
                .collect()
        })
    }

    fn port_of(sign_in: &SignIn) -> u16 {
        sign_in
            .redirect_uri
            .rsplit_once(':')
            .unwrap()
            .1
            .parse()
            .unwrap()
    }

    fn wait(sign_in: &SignIn) -> Result<String, Error> {
        block_on(sign_in.wait_for_code().or(async {
            Timer::after(Duration::from_secs(10)).await;
            Err(Error::TimedOut)
        }))
    }

    #[test]
    fn the_loopback_listener_returns_the_code_despite_an_idle_preconnect() {
        let sign_in = SignIn::start(test_client(ClientKind::Acme), None).unwrap();
        assert!(sign_in.url().contains(&format!(
            "redirect_uri=http%3A%2F%2F127.0.0.1%3A{}",
            port_of(&sign_in)
        )));
        // A stale tab of an earlier attempt and a favicon request come
        // first; neither ends the sign-in.
        let pages = browser(
            port_of(&sign_in),
            vec![
                "/?state=stale&code=old".into(),
                "/favicon.ico".into(),
                format!("/?state={}&code=4%2Fthe-code", sign_in.state),
            ],
            true,
        );
        assert_eq!(wait(&sign_in).unwrap(), "4/the-code");
        let pages = pages.join().unwrap();
        assert!(pages[0].starts_with("HTTP/1.1 404"), "{}", pages[0]);
        assert!(pages[1].starts_with("HTTP/1.1 404"), "{}", pages[1]);
        assert!(
            pages[2].starts_with("HTTP/1.1 200 OK") && pages[2].contains("Signed in"),
            "{}",
            pages[2]
        );
    }

    #[test]
    fn the_loopback_listener_reports_a_denied_consent() {
        let sign_in = SignIn::start(test_client(ClientKind::Personal), None).unwrap();
        let pages = browser(
            port_of(&sign_in),
            vec![format!("/?error=access_denied&state={}", sign_in.state)],
            false,
        );
        assert!(matches!(wait(&sign_in), Err(Error::Denied(r)) if r == "access_denied"));
        assert!(pages.join().unwrap()[0].contains("Sign-in cancelled"));
    }
}
