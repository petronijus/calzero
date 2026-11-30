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
//! one for any Google account and, optionally, one for a Google Workspace
//! that only admits its own Internal app. The clients' ids and secrets and
//! the Workspace's domains are compiled in from the build environment (see
//! [`OAuthClient::built_in`] and [`Workspace::built_in`]); a desktop
//! client's secret is not confidential to Google, but it never enters the
//! repository.

use std::borrow::Cow;
use std::fmt;
use std::io;
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::Deserialize;

use crate::http;
use crate::oauth::{self, Loopback};
use crate::secrets::RefreshToken;

const AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
const REVOKE_ENDPOINT: &str = "https://oauth2.googleapis.com/revoke";

/// Read and write events, the only scope calzero cannot work without.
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

/// An access token counts as expired this long before Google's expiry, so a
/// request started with it does not race the deadline.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);

/// A Google Workspace this build has an OAuth client of its own for: an
/// Internal app in the Workspace's organisation, which signs in that
/// organisation's accounts and nobody else's. Workspaces that admit
/// External apps need none; their accounts sign in as any Google account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Workspace {
    /// How the accounts dialog names it ("Add: Example Workspace account").
    name: String,
    /// The organisation's domains, lowercase; the first goes to Google's
    /// account chooser.
    domains: Vec<String>,
}

impl Workspace {
    /// A Workspace of `domains` (comma- or space-separated), shown as
    /// `name`, or as its first domain without one. `None` without a domain.
    pub fn parse(name: Option<&str>, domains: &str) -> Option<Self> {
        let domains: Vec<String> = domains
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(|d| d.trim().trim_start_matches('@').to_ascii_lowercase())
            .filter(|d| !d.is_empty())
            .collect();
        let first = domains.first()?.clone();
        let name = name
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map_or(first, str::to_owned);
        Some(Self { name, domains })
    }

    /// The Workspace compiled into this build, from the environment at
    /// build time: `CALZERO_GOOGLE_WORKSPACE_DOMAINS` and, optionally,
    /// `CALZERO_GOOGLE_WORKSPACE_NAME`. `None` in a build without one.
    pub fn built_in() -> Option<&'static Workspace> {
        static BUILT_IN: LazyLock<Option<Workspace>> = LazyLock::new(|| {
            Workspace::parse(
                option_env!("CALZERO_GOOGLE_WORKSPACE_NAME"),
                option_env!("CALZERO_GOOGLE_WORKSPACE_DOMAINS")?,
            )
        });
        BUILT_IN.as_ref()
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// The domain Google's account chooser is narrowed to.
    pub fn primary_domain(&self) -> &str {
        &self.domains[0]
    }

    /// Whether the Workspace's ID token claim `hd` is one of its domains.
    pub fn has_domain(&self, domain: &str) -> bool {
        self.domains.iter().any(|d| d.eq_ignore_ascii_case(domain))
    }

    /// Whether an e-mail address is in one of the Workspace's domains.
    pub fn has_account(&self, email: &str) -> bool {
        email
            .rsplit_once('@')
            .is_some_and(|(_, domain)| self.has_domain(domain))
    }
}

/// Which Google Cloud OAuth client signs an account in.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ClientKind {
    /// Any Google account: a consumer one, or one of a Workspace that
    /// admits External apps.
    Google,
    /// An account of the build's [`Workspace`], through its Internal app.
    Workspace,
}

impl ClientKind {
    /// The kinds of account this build can add: any Google account, and
    /// the Workspace's when the build has one.
    pub fn offered() -> Vec<ClientKind> {
        Self::offered_with(Workspace::built_in())
    }

    pub fn offered_with(workspace: Option<&Workspace>) -> Vec<ClientKind> {
        let mut kinds = vec![ClientKind::Google];
        kinds.extend(workspace.map(|_| ClientKind::Workspace));
        kinds
    }

    /// The name it is kept under in the store.
    pub fn as_str(self) -> &'static str {
        match self {
            ClientKind::Google => "google",
            ClientKind::Workspace => "workspace",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "google" => Some(ClientKind::Google),
            "workspace" => Some(ClientKind::Workspace),
            _ => None,
        }
    }

    /// The client an existing account signs in with again: the one it
    /// last signed in with (`known`, from the store), else the one its
    /// e-mail domain says ([`ClientKind::for_account`]; accounts from
    /// before the store kept it).
    pub fn for_known_account(email: &str, known: Option<ClientKind>) -> Self {
        known.unwrap_or_else(|| Self::for_account(email))
    }

    /// The client an account's e-mail domain says: the build's Workspace's
    /// for its domains, else any account's.
    pub fn for_account(email: &str) -> Self {
        Self::for_account_with(email, Workspace::built_in())
    }

    pub fn for_account_with(email: &str, workspace: Option<&Workspace>) -> Self {
        match workspace {
            Some(w) if w.has_account(email) => ClientKind::Workspace,
            _ => ClientKind::Google,
        }
    }

    pub fn label(self) -> Cow<'static, str> {
        match (self, Workspace::built_in()) {
            (ClientKind::Google, _) => "Google account".into(),
            (ClientKind::Workspace, Some(w)) => format!("{} Workspace account", w.name).into(),
            (ClientKind::Workspace, None) => "Workspace account".into(),
        }
    }
}

/// What an account last signed in with, kept with it in the store: the
/// client its refresh token belongs to (a token refreshes only with the
/// client that got it), and its Workspace domain (the ID token's `hd`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountClient {
    pub kind: ClientKind,
    /// `None` for a consumer account.
    pub hosted_domain: Option<String>,
}

impl AccountClient {
    /// Whether an account is a work (Workspace) one: it has a Workspace
    /// domain, or signed in with a Workspace's client. Without `known`, as
    /// its e-mail domain says.
    pub fn is_work(email: &str, known: Option<&AccountClient>) -> bool {
        match known {
            Some(c) => c.hosted_domain.is_some() || c.kind == ClientKind::Workspace,
            None => ClientKind::for_account(email) == ClientKind::Workspace,
        }
    }
}

impl fmt::Display for ClientKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.label())
    }
}

/// A Google Cloud "Desktop app" OAuth client. `Debug` never prints the
/// secret.
#[derive(Clone)]
pub struct OAuthClient {
    /// `Some` for a Workspace's Internal app: only its accounts sign in.
    workspace: Option<Workspace>,
    id: String,
    secret: String,
}

impl OAuthClient {
    /// A client for any Google account.
    pub fn new(id: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            workspace: None,
            id: id.into(),
            secret: secret.into(),
        }
    }

    /// A Workspace's Internal app, which signs in only its accounts.
    pub fn for_workspace(
        workspace: Workspace,
        id: impl Into<String>,
        secret: impl Into<String>,
    ) -> Self {
        Self {
            workspace: Some(workspace),
            id: id.into(),
            secret: secret.into(),
        }
    }

    /// The client compiled into this build, from the environment at build
    /// time (`tools/dev/with-oauth.sh`). For any account:
    /// `CALZERO_GOOGLE_CLIENT_ID` / `_SECRET`; calzero's official builds
    /// carry its own Desktop client (Google Cloud project `calzero-app`),
    /// a build from source names one of its own. For a Workspace's
    /// accounts: `CALZERO_GOOGLE_WORKSPACE_CLIENT_ID` / `_SECRET` with the
    /// [`Workspace`]'s domains. A build without a kind's client cannot
    /// sign that kind of account in ([`Error::NotConfigured`]).
    ///
    /// No client is in the source: an installed app's secret is not
    /// confidential once it ships (RFC 8252, section 8.5; PKCE protects
    /// each sign-in), but a public repository is not where it belongs.
    pub fn built_in(kind: ClientKind) -> Result<Self, Error> {
        let configured = |id: Option<&'static str>, secret: Option<&'static str>| match (id, secret)
        {
            (Some(id), Some(secret)) if !id.is_empty() && !secret.is_empty() => Some((id, secret)),
            _ => None,
        };
        match kind {
            ClientKind::Google => configured(
                option_env!("CALZERO_GOOGLE_CLIENT_ID"),
                option_env!("CALZERO_GOOGLE_CLIENT_SECRET"),
            )
            .map(|(id, secret)| Self::new(id, secret)),
            ClientKind::Workspace => Workspace::built_in()
                .zip(configured(
                    option_env!("CALZERO_GOOGLE_WORKSPACE_CLIENT_ID"),
                    option_env!("CALZERO_GOOGLE_WORKSPACE_CLIENT_SECRET"),
                ))
                .map(|(w, (id, secret))| Self::for_workspace(w.clone(), id, secret)),
        }
        .ok_or(Error::NotConfigured(kind))
    }

    /// The build's client for an account signed in before: the kind it
    /// signed in with when the store knows it (`known`, from
    /// `Store::account_clients`), else as its e-mail domain says.
    pub fn for_account(email: &str, known: Option<ClientKind>) -> Result<Self, Error> {
        Self::built_in(ClientKind::for_known_account(email, known))
    }

    pub fn kind(&self) -> ClientKind {
        match self.workspace {
            Some(_) => ClientKind::Workspace,
            None => ClientKind::Google,
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }
}

impl fmt::Debug for OAuthClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OAuthClient")
            .field("workspace", &self.workspace)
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
    /// The verified e-mail address: the account's key everywhere in calzero.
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
    /// through a Workspace's client).
    WrongAccount { kind: ClientKind, email: String },
    /// Google's response could not be understood. The message never
    /// contains response values (they may be tokens).
    BadResponse(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotConfigured(kind) => {
                let vars = match kind {
                    ClientKind::Google => "CALZERO_GOOGLE_CLIENT_ID and _SECRET",
                    ClientKind::Workspace => {
                        "CALZERO_GOOGLE_WORKSPACE_DOMAINS, _CLIENT_ID and _CLIENT_SECRET"
                    }
                };
                write!(
                    f,
                    "this build has no OAuth client for a {kind}; build it with {vars} \
                     (docs/development.md, \"Building your own calzero\")"
                )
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
    client: OAuthClient,
    loopback: Loopback,
    url: String,
}

impl SignIn {
    /// Binds the loopback listener and builds the consent URL. `login_hint`
    /// pre-selects an account when signing an existing account in again.
    pub fn start(client: OAuthClient, login_hint: Option<&str>) -> Result<Self, Error> {
        let loopback = Loopback::bind()?;
        let url = authorization_url(
            &client,
            loopback.redirect_uri(),
            loopback.challenge(),
            loopback.state(),
            login_hint,
        );
        Ok(Self {
            client,
            loopback,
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
        let code = self.loopback.wait_for_code(timeout).await?;
        exchange_code(
            &self.client,
            &code,
            self.loopback.verifier(),
            self.loopback.redirect_uri(),
        )
        .await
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
    tokens_from_response(client, &reply.body, issued)
}

/// Turns the token endpoint's answer to a code exchange into [`Tokens`],
/// checking what was granted and who signed in.
fn tokens_from_response(
    client: &OAuthClient,
    body: &str,
    issued: SystemTime,
) -> Result<Tokens, Error> {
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
    if let Some(workspace) = &client.workspace
        && !identity
            .hosted_domain
            .as_deref()
            .is_some_and(|hd| workspace.has_domain(hd))
    {
        return Err(Error::WrongAccount {
            kind: client.kind(),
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
    if let Some(workspace) = &client.workspace {
        // Narrows Google's account chooser; the ID token is checked anyway.
        query.append_pair("hd", workspace.primary_domain());
    }
    format!("{AUTH_ENDPOINT}?{}", query.finish())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "test-client.apps.googleusercontent.com";

    fn example() -> Workspace {
        Workspace::parse(Some("Example"), "example.com, example.org").unwrap()
    }

    fn test_client(kind: ClientKind) -> OAuthClient {
        match kind {
            ClientKind::Google => OAuthClient::new(ID, "test-secret"),
            ClientKind::Workspace => OAuthClient::for_workspace(example(), ID, "test-secret"),
        }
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

    const WORKSPACE_CLAIMS: &str =
        r#"{"email":"someone@example.com","email_verified":true,"hd":"example.com"}"#;

    #[test]
    fn the_consent_url_asks_for_everything_and_never_carries_the_secret() {
        let url = authorization_url(
            &test_client(ClientKind::Workspace),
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
    fn a_login_hint_skips_the_account_chooser_and_any_account_has_no_domain() {
        let url = authorization_url(
            &test_client(ClientKind::Google),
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
    fn a_token_response_becomes_tokens_for_the_signed_in_account() {
        let scope =
            format!("openid {SCOPE_CALENDAR} https://www.googleapis.com/auth/userinfo.email");
        let issued = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        let tokens = tokens_from_response(
            &test_client(ClientKind::Workspace),
            &token_body(&scope, Some("1//refresh"), WORKSPACE_CLAIMS),
            issued,
        )
        .unwrap();
        assert_eq!(tokens.identity.email, "someone@example.com");
        assert_eq!(
            tokens.identity.hosted_domain.as_deref(),
            Some("example.com")
        );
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
                &test_client(ClientKind::Workspace),
                &token_body("openid email", Some("r"), WORKSPACE_CLAIMS),
                now
            ),
            Err(Error::CalendarNotGranted)
        ));
        assert!(matches!(
            tokens_from_response(
                &test_client(ClientKind::Workspace),
                &token_body(SCOPE_CALENDAR, None, WORKSPACE_CLAIMS),
                now
            ),
            Err(Error::NoRefreshToken)
        ));
    }

    #[test]
    fn a_workspace_client_only_accepts_its_own_accounts() {
        let consumer = r#"{"email":"someone@gmail.com","email_verified":true}"#;
        let other = r#"{"email":"a@elsewhere.com","email_verified":true,"hd":"elsewhere.com"}"#;
        let second = r#"{"email":"a@example.org","email_verified":true,"hd":"example.org"}"#;
        let exchange = |kind, claims| {
            tokens_from_response(
                &test_client(kind),
                &token_body(SCOPE_CALENDAR, Some("r"), claims),
                SystemTime::now(),
            )
        };
        for claims in [consumer, other] {
            assert!(matches!(
                exchange(ClientKind::Workspace, claims),
                Err(Error::WrongAccount {
                    kind: ClientKind::Workspace,
                    ..
                })
            ));
        }
        assert!(
            exchange(ClientKind::Workspace, second).is_ok(),
            "any of its domains"
        );
        // The client for any account takes any account.
        for claims in [consumer, other, WORKSPACE_CLAIMS] {
            assert!(exchange(ClientKind::Google, claims).is_ok());
        }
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
        let message =
            tokens_from_response(&test_client(ClientKind::Google), body, SystemTime::now())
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
        let client = test_client(ClientKind::Google);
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
        let w = example();
        let kind = |email| ClientKind::for_account_with(email, Some(&w));
        assert_eq!(kind("a@example.com"), ClientKind::Workspace);
        assert_eq!(kind("a@EXAMPLE.ORG"), ClientKind::Workspace);
        assert_eq!(kind("a@gmail.com"), ClientKind::Google);
        assert_eq!(kind("a@not-example.com"), ClientKind::Google);
        assert_eq!(
            ClientKind::for_account_with("a@example.com", None),
            ClientKind::Google,
            "a build without a Workspace"
        );
    }

    #[test]
    fn a_known_client_wins_over_the_domain_and_names_round_trip() {
        for kind in [ClientKind::Google, ClientKind::Workspace] {
            assert_eq!(ClientKind::parse(kind.as_str()), Some(kind));
            assert_eq!(
                ClientKind::for_known_account("a@gmail.com", Some(kind)),
                kind
            );
        }
        assert_eq!(ClientKind::parse("acme"), None);
        let work = AccountClient {
            kind: ClientKind::Google,
            hosted_domain: Some("example.com".into()),
        };
        assert!(AccountClient::is_work("a@example.com", Some(&work)));
        let consumer = AccountClient {
            kind: ClientKind::Google,
            hosted_domain: None,
        };
        assert!(!AccountClient::is_work("a@gmail.com", Some(&consumer)));
    }

    #[test]
    fn a_workspace_is_its_domains_and_a_name() {
        let w = Workspace::parse(None, " @Example.com,example.org  example.net ").unwrap();
        assert_eq!(w.name(), "example.com", "named after its first domain");
        assert_eq!(w.primary_domain(), "example.com");
        assert!(w.has_domain("example.net"));
        assert_eq!(
            Workspace::parse(Some("  "), "example.com").unwrap().name(),
            "example.com"
        );
        assert_eq!(Workspace::parse(Some("Example"), " , ").map(|_| ()), None);
    }

    #[test]
    fn a_build_offers_the_workspace_only_with_one() {
        assert_eq!(ClientKind::offered_with(None), [ClientKind::Google]);
        assert_eq!(
            ClientKind::offered_with(Some(&example())),
            [ClientKind::Google, ClientKind::Workspace]
        );
    }

    #[test]
    fn a_sign_in_binds_a_loopback_redirect_and_builds_a_consent_url() {
        let sign_in = SignIn::start(test_client(ClientKind::Workspace), None).unwrap();
        assert!(
            sign_in
                .url()
                .contains("redirect_uri=http%3A%2F%2F127.0.0.1%3A"),
            "{}",
            sign_in.url()
        );
        assert!(sign_in.url().starts_with(AUTH_ENDPOINT));
    }

    #[test]
    fn a_build_without_a_google_client_says_how_to_get_one() {
        // No client is in the source: a build signs Google accounts in only
        // with one from its environment, and says which variables it lacks.
        if option_env!("CALZERO_GOOGLE_CLIENT_ID").is_some() {
            return;
        }
        let Err(e) = OAuthClient::built_in(ClientKind::Google) else {
            panic!("a client without CALZERO_GOOGLE_CLIENT_ID");
        };
        assert!(matches!(e, Error::NotConfigured(ClientKind::Google)));
        let message = e.to_string();
        assert!(message.contains("CALZERO_GOOGLE_CLIENT_ID"), "{message}");
        assert!(message.contains("docs/development.md"), "{message}");
    }
}
