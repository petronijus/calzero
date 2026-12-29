//! Google Calendar API v3: the read side sync needs (`calendarList.list`,
//! `events.list`, `events.get`) here, the writes in [`write`].
//!
//! Every request carries a fresh access token from a [`Credentials`]; a 401
//! renews the token once and repeats the request. Google asking to slow
//! down (429, `rateLimitExceeded`, 5xx) is retried with exponential backoff
//! and jitter, honouring `Retry-After` ([`RetryPolicy`]); these are GETs,
//! so repeating them is safe. A network failure is *not* retried here: it
//! usually means the machine is offline, and the caller's next poll is the
//! retry.
//!
//! The transport and the credentials are traits so that sync can be
//! tested against a scripted Google without a network.

pub mod people;
#[cfg(test)]
pub(crate) mod scripted;
pub mod write;

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::time::Duration;

use async_io::Timer;
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::auth::{self, AccessToken, OAuthClient};
use crate::http;
use crate::secrets::RefreshToken;

const API_BASE: &str = "https://www.googleapis.com/calendar/v3";

/// `calendarList.list` returns at most 250 entries per page.
const CALENDAR_LIST_PAGE: u32 = 250;

/// Events per `events.list` page (Google allows up to 2500). Fewer, larger
/// pages make a full pass faster; each page is one store transaction.
const EVENTS_PAGE: u32 = 1000;

/// One HTTP response as the API layer sees it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Response {
    pub status: u16,
    pub body: String,
    pub retry_after: Option<Duration>,
}

/// A request that changes something at Google.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Post,
    Patch,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Post => "POST",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

/// One write as the transport sends it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub method: Method,
    pub url: String,
    /// A JSON body.
    pub body: Option<String>,
    /// `If-Match`: the etag the change was made against.
    pub if_match: Option<String>,
}

/// Sends authorized requests. Implemented by [`HttpTransport`] and by the
/// tests' fake Google.
pub trait Transport: Send + Sync {
    fn get(
        &self,
        url: String,
        bearer: String,
    ) -> impl Future<Output = Result<Response, ureq::Error>> + Send;

    fn send(
        &self,
        request: Outgoing,
        bearer: String,
    ) -> impl Future<Output = Result<Response, ureq::Error>> + Send;
}

/// The real network, through the shared client in [`crate::http`].
#[derive(Debug, Clone, Copy, Default)]
pub struct HttpTransport;

impl Transport for HttpTransport {
    async fn get(&self, url: String, bearer: String) -> Result<Response, ureq::Error> {
        let reply = http::get_authorized(url, bearer).await?;
        Ok(Response {
            status: reply.status,
            body: reply.body,
            retry_after: reply.retry_after,
        })
    }

    async fn send(&self, request: Outgoing, bearer: String) -> Result<Response, ureq::Error> {
        let reply = http::send_authorized(
            request.method,
            request.url,
            bearer,
            request.body,
            request.if_match,
        )
        .await?;
        Ok(Response {
            status: reply.status,
            body: reply.body,
            retry_after: reply.retry_after,
        })
    }
}

/// Hands out access tokens for one account.
pub trait Credentials: Send {
    /// A token that is still good. `renew` forces a new one: Google
    /// rejected the last token although it had not expired yet.
    fn access_token(
        &mut self,
        renew: bool,
    ) -> impl Future<Output = Result<AccessToken, auth::Error>> + Send;

    /// The refresh token, saying that the client it is used with got it,
    /// when nobody has noted that yet ([`RefreshToken::client_id`]).
    fn unnoted(&self) -> Option<RefreshToken> {
        None
    }
}

/// Access tokens refreshed from the account's refresh token, kept in
/// memory until they expire.
#[derive(Debug)]
pub struct OAuthCredentials {
    client: OAuthClient,
    refresh: RefreshToken,
    access: Option<AccessToken>,
}

impl OAuthCredentials {
    pub fn new(client: OAuthClient, refresh: RefreshToken) -> Self {
        Self {
            client,
            refresh,
            access: None,
        }
    }
}

impl Credentials for OAuthCredentials {
    async fn access_token(&mut self, renew: bool) -> Result<AccessToken, auth::Error> {
        if !renew && let Some(access) = self.access.as_ref().filter(|a| a.is_fresh()) {
            return Ok(access.clone());
        }
        self.access = None;
        let access = auth::refresh(&self.client, &self.refresh).await?;
        self.access = Some(access.clone());
        Ok(access)
    }

    fn unnoted(&self) -> Option<RefreshToken> {
        let refresh = &self.refresh;
        let unnoted = refresh.client_id().is_none();
        unnoted.then(|| refresh.clone().issued_to(self.client.id()))
    }
}

/// How often and how patiently a request Google throttled is repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Repetitions after the first attempt.
    pub retries: u32,
    /// The delay before the first repetition; it doubles with each one.
    pub first_delay: Duration,
    /// The cap on the doubled delay, and on what `Retry-After` may ask
    /// for: a server that wants a longer pause gets an error back at once
    /// (with the pause it asked for), so the caller reschedules instead of
    /// holding the store meanwhile.
    pub max_delay: Duration,
}

impl Default for RetryPolicy {
    /// About a minute of patience in all: 1, 2, 4, 8 and 16 s, each
    /// jittered down to half.
    fn default() -> Self {
        Self {
            retries: 5,
            first_delay: Duration::from_secs(1),
            max_delay: Duration::from_secs(32),
        }
    }
}

impl RetryPolicy {
    /// No waiting between repetitions (tests).
    pub const IMMEDIATE: RetryPolicy = RetryPolicy {
        retries: 5,
        first_delay: Duration::ZERO,
        max_delay: Duration::ZERO,
    };

    /// The wait before repetition number `retry` (0-based): the doubled
    /// delay with "equal jitter" (between half and all of it), so clients
    /// throttled together do not come back together; never less than the
    /// server's `Retry-After`. `None` when `Retry-After` asks for more than
    /// `max_delay`.
    fn delay(
        &self,
        retry: u32,
        retry_after: Option<Duration>,
        unit_random: f64,
    ) -> Option<Duration> {
        let retry_after = retry_after.unwrap_or_default();
        if retry_after > self.max_delay {
            return None;
        }
        let doubled = self
            .first_delay
            .saturating_mul(1u32 << retry.min(16))
            .min(self.max_delay);
        let jittered = doubled / 2 + doubled.mul_f64(unit_random.clamp(0.0, 1.0) / 2.0);
        Some(jittered.max(retry_after))
    }
}

/// A random number in `[0, 1]` for the jitter; without an entropy source
/// the full delay is used.
fn unit_random() -> f64 {
    getrandom::u32().map_or(1.0, |r| f64::from(r) / f64::from(u32::MAX))
}

#[derive(Debug)]
pub enum ApiError {
    /// Google could not be reached (offline, DNS, TLS, timeout).
    Network(ureq::Error),
    /// No access token: the refresh failed. [`auth::Error::Revoked`] means
    /// the account must sign in again.
    Auth(auth::Error),
    /// Google rejected a freshly refreshed token too.
    Unauthorized,
    /// 410 Gone: the `syncToken` (or a page token) is no longer valid; a
    /// full pass is needed. For an event: deleted at Google.
    Gone,
    /// 412: the event changed at Google since the etag the write was made
    /// against. Shown to the user, never retried without the etag.
    Conflict,
    /// An insert's client id belongs to an event that was deleted: the id
    /// cannot be used again.
    IdTaken,
    /// 404: the calendar does not exist, or the account lost access to it.
    NotFound,
    /// 403 that is not throttling (no access, quota used up for the day).
    Forbidden { reason: String, message: String },
    /// Any other failure, including throttling that outlasted the retries.
    Google {
        status: u16,
        reason: String,
        message: String,
        /// The pause the server asked for (`Retry-After`), when it sent one.
        retry_after: Option<Duration>,
    },
    /// A response that could not be understood.
    BadResponse(String),
}

impl ApiError {
    /// Whether the failure concerns the whole account rather than one
    /// calendar: going on with the account's other calendars is pointless.
    pub fn is_account_wide(&self) -> bool {
        matches!(
            self,
            ApiError::Network(_) | ApiError::Auth(_) | ApiError::Unauthorized
        )
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ApiError::Network(e) => write!(f, "Google could not be reached: {e}"),
            ApiError::Auth(e) => write!(f, "no access token: {e}"),
            ApiError::Unauthorized => f.write_str("Google rejected a fresh access token"),
            ApiError::Gone => f.write_str("the sync token expired; a full sync is needed"),
            ApiError::Conflict => f.write_str("the event changed at Google in the meantime"),
            ApiError::IdTaken => f.write_str("the new event's id belongs to a deleted event"),
            ApiError::NotFound => f.write_str("not found at Google or no longer accessible"),
            ApiError::Forbidden { reason, message } => {
                write!(f, "Google refused access ({reason}): {message}")
            }
            ApiError::Google {
                status,
                reason,
                message,
                retry_after,
            } => {
                write!(f, "Google answered {status} ({reason}): {message}")?;
                if let Some(after) = retry_after {
                    write!(f, "; retry after {} s", after.as_secs())?;
                }
                Ok(())
            }
            ApiError::BadResponse(what) => write!(f, "unexpected response from Google: {what}"),
        }
    }
}

impl std::error::Error for ApiError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ApiError::Network(e) => Some(e),
            ApiError::Auth(e) => Some(e),
            _ => None,
        }
    }
}

/// One page of `events.list`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EventsPage {
    #[serde(default)]
    pub items: Vec<Value>,
    pub next_page_token: Option<String>,
    /// Only on the last page.
    pub next_sync_token: Option<String>,
}

/// One account's view of the Calendar API.
pub struct CalendarApi<T, C> {
    transport: T,
    credentials: C,
    retry: RetryPolicy,
}

/// The API over the real network with refreshed OAuth tokens.
pub type GoogleCalendar = CalendarApi<HttpTransport, OAuthCredentials>;

impl GoogleCalendar {
    pub fn connect(client: OAuthClient, refresh: RefreshToken) -> Self {
        CalendarApi::new(HttpTransport, OAuthCredentials::new(client, refresh))
    }
}

impl<T: Transport, C: Credentials> CalendarApi<T, C> {
    pub fn new(transport: T, credentials: C) -> Self {
        Self {
            transport,
            credentials,
            retry: RetryPolicy::default(),
        }
    }

    /// See [`Credentials::unnoted`].
    pub fn unnoted(&self) -> Option<RefreshToken> {
        self.credentials.unnoted()
    }

    pub fn with_retry(mut self, retry: RetryPolicy) -> Self {
        self.retry = retry;
        self
    }

    /// Every entry of the account's calendar list, hidden ones included
    /// (the store forgets calendars missing from the list).
    pub async fn calendar_list(&mut self) -> Result<Vec<Value>, ApiError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Page {
            #[serde(default)]
            items: Vec<Value>,
            next_page_token: Option<String>,
        }

        let mut entries = Vec::new();
        let mut page_token: Option<String> = None;
        let mut seen = HashSet::new();
        loop {
            let query = query_string(&[
                ("maxResults", Some(&CALENDAR_LIST_PAGE.to_string())),
                ("showHidden", Some("true")),
                ("pageToken", page_token.as_deref()),
            ]);
            let url = format!("{API_BASE}/users/me/calendarList?{query}");
            let page: Page = self.get_json(url, "calendar list").await?;
            entries.extend(page.items);
            match page.next_page_token {
                Some(next) if !seen.insert(next.clone()) => {
                    return Err(ApiError::BadResponse(
                        "calendar list repeated a page token".into(),
                    ));
                }
                Some(next) => page_token = Some(next),
                None => return Ok(entries),
            }
        }
    }

    /// One page of a calendar's events in the store's form: series masters,
    /// exceptions and cancelled instances (`singleEvents=false`). Without a
    /// `sync_token` this is a full listing; with one, the changes since.
    /// The query is otherwise the same for both, as Google requires. The
    /// caller follows `next_page_token` and guards against a cycle.
    pub async fn events_page(
        &mut self,
        calendar_id: &str,
        sync_token: Option<&str>,
        page_token: Option<&str>,
    ) -> Result<EventsPage, ApiError> {
        let query = query_string(&[
            ("maxResults", Some(&EVENTS_PAGE.to_string())),
            ("singleEvents", Some("false")),
            ("syncToken", sync_token),
            ("pageToken", page_token),
        ]);
        let url = format!(
            "{API_BASE}/calendars/{}/events?{query}",
            path_segment(calendar_id)
        );
        self.get_json(url, "events page").await
    }

    /// One event as Google has it now (`events.get`); a cancelled one comes
    /// back with `status: cancelled`. `None` when Google no longer knows
    /// it (404, or 410 for an event deleted long ago).
    pub async fn event(
        &mut self,
        calendar_id: &str,
        event_id: &str,
    ) -> Result<Option<Value>, ApiError> {
        let url = format!(
            "{API_BASE}/calendars/{}/events/{}",
            path_segment(calendar_id),
            path_segment(event_id)
        );
        match self.get_json(url, "event").await {
            Ok(event) => Ok(Some(event)),
            Err(ApiError::NotFound | ApiError::Gone) => Ok(None),
            Err(e) => Err(e),
        }
    }

    async fn get_json<D: DeserializeOwned>(
        &mut self,
        url: String,
        what: &str,
    ) -> Result<D, ApiError> {
        let body = self.call(Request::Get(url), Repeat::Throttled).await?;
        parse_body(&body, what)
    }

    /// Sends a request with a fresh token: a 401 renews the token once;
    /// statuses `repeat` allows are repeated with backoff. The body of a
    /// 2xx answer, or the error.
    async fn call(&mut self, request: Request, repeat: Repeat) -> Result<String, ApiError> {
        let mut renew = false;
        let mut renewed = false;
        let mut retry = 0;
        loop {
            let token = self
                .credentials
                .access_token(renew)
                .await
                .map_err(ApiError::Auth)?;
            renew = false;
            let bearer = token.expose().to_owned();
            let reply = match &request {
                Request::Get(url) => self.transport.get(url.clone(), bearer).await,
                Request::Send(out) => self.transport.send(out.clone(), bearer).await,
            }
            .map_err(ApiError::Network)?;
            match reply.status {
                200..=299 => return Ok(reply.body),
                401 if !renewed => {
                    renew = true;
                    renewed = true;
                    continue;
                }
                401 => return Err(ApiError::Unauthorized),
                _ => {}
            }
            let detail = ErrorDetail::parse(&reply.body);
            if repeat.allows(reply.status, &detail.reason)
                && retry < self.retry.retries
                && let Some(delay) = self.retry.delay(retry, reply.retry_after, unit_random())
            {
                Timer::after(delay).await;
                retry += 1;
                continue;
            }
            return Err(match reply.status {
                410 => ApiError::Gone,
                404 => ApiError::NotFound,
                412 => ApiError::Conflict,
                403 if !is_throttled(403, &detail.reason) => ApiError::Forbidden {
                    reason: detail.reason,
                    message: detail.message,
                },
                status => ApiError::Google {
                    status,
                    reason: detail.reason,
                    message: detail.message,
                    retry_after: reply.retry_after,
                },
            });
        }
    }
}

/// A request [`CalendarApi::call`] sends.
enum Request {
    Get(String),
    Send(Outgoing),
}

/// Which failures a request may be repeated after.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Repeat {
    /// Throttling and Google's own errors (5xx): a read, or a write that
    /// is safe to send twice (an insert with the client's own id).
    Throttled,
    /// Only answers that mean the request was not carried out (429, rate
    /// limits): a write that a 5xx may already have applied.
    NotCarriedOut,
}

impl Repeat {
    fn allows(self, status: u16, reason: &str) -> bool {
        match self {
            Repeat::Throttled => is_throttled(status, reason),
            Repeat::NotCarriedOut => {
                status == 429
                    || (status == 403
                        && matches!(reason, "rateLimitExceeded" | "userRateLimitExceeded"))
            }
        }
    }
}

fn parse_body<D: DeserializeOwned>(body: &str, what: &str) -> Result<D, ApiError> {
    serde_json::from_str(body)
        .map_err(|e| ApiError::BadResponse(format!("{what}: {}", json_position(&e))))
}

/// Whether Google asked to slow down or is briefly unavailable.
fn is_throttled(status: u16, reason: &str) -> bool {
    match status {
        429 | 500 | 502 | 503 | 504 => true,
        403 => matches!(reason, "rateLimitExceeded" | "userRateLimitExceeded"),
        _ => false,
    }
}

/// The reason and message of a Google API error body.
struct ErrorDetail {
    reason: String,
    message: String,
}

impl ErrorDetail {
    fn parse(body: &str) -> Self {
        #[derive(Deserialize)]
        struct Envelope {
            error: Body,
        }
        #[derive(Deserialize)]
        struct Body {
            #[serde(default)]
            message: String,
            #[serde(default)]
            status: String,
            #[serde(default)]
            errors: Vec<Item>,
        }
        #[derive(Deserialize)]
        struct Item {
            #[serde(default)]
            reason: String,
        }

        match serde_json::from_str::<Envelope>(body) {
            Ok(Envelope { error }) => Self {
                reason: error
                    .errors
                    .into_iter()
                    .map(|i| i.reason)
                    .find(|r| !r.is_empty())
                    .unwrap_or(error.status),
                message: error.message,
            },
            Err(_) => Self {
                reason: String::new(),
                message: "unreadable error response".into(),
            },
        }
    }
}

/// A JSON error's position, never the offending value (it may be data).
fn json_position(e: &serde_json::Error) -> String {
    format!(
        "{:?} error at line {} column {}",
        e.classify(),
        e.line(),
        e.column()
    )
}

/// A URL query of the pairs whose value is set. A plain function, so the
/// serializer (not `Send`) never lives across an `.await`.
fn query_string(pairs: &[(&str, Option<&str>)]) -> String {
    let mut query = form_urlencoded::Serializer::new(String::new());
    for (name, value) in pairs {
        if let Some(value) = value {
            query.append_pair(name, value);
        }
    }
    query.finish()
}

/// Percent-encodes one URL path segment (RFC 3986): calendar ids carry `#`
/// (`cs.czech#holiday@group.v.calendar.google.com`), which would otherwise
/// end the path.
fn path_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'@') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// An access token for tests: valid for an hour from now.
#[cfg(test)]
pub(crate) fn test_token(s: &str) -> AccessToken {
    AccessToken::new(s.to_owned(), 3600, std::time::SystemTime::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_calendar_ids() {
        assert_eq!(
            path_segment("cs.czech#holiday@group.v.calendar.google.com"),
            "cs.czech%23holiday@group.v.calendar.google.com"
        );
        assert_eq!(path_segment("a b/ž"), "a%20b%2F%C5%BE");
    }

    #[test]
    fn backoff_doubles_with_jitter_and_honours_retry_after() {
        let p = RetryPolicy::default();
        let secs = |s| Some(Duration::from_secs(s));
        assert_eq!(p.delay(0, None, 1.0), secs(1));
        assert_eq!(p.delay(0, None, 0.0), Some(Duration::from_millis(500)));
        assert_eq!(p.delay(3, None, 1.0), secs(8));
        assert_eq!(p.delay(30, None, 1.0), secs(32));
        assert_eq!(p.delay(0, secs(20), 1.0), secs(20));
        // A longer pause than the policy's cap is the caller's to schedule.
        assert_eq!(p.delay(0, secs(90), 1.0), None);
        assert_eq!(
            RetryPolicy::IMMEDIATE.delay(4, None, 1.0),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn reads_google_error_bodies() {
        let d = ErrorDetail::parse(
            r#"{"error":{"code":403,"message":"Rate Limit Exceeded",
                "errors":[{"domain":"usageLimits","reason":"rateLimitExceeded"}]}}"#,
        );
        assert_eq!(d.reason, "rateLimitExceeded");
        assert!(is_throttled(403, &d.reason));

        let d = ErrorDetail::parse(r#"{"error":{"message":"x","status":"PERMISSION_DENIED"}}"#);
        assert_eq!(d.reason, "PERMISSION_DENIED");
        assert!(!is_throttled(403, &d.reason));

        assert_eq!(ErrorDetail::parse("<html>").reason, "");
        assert!(is_throttled(503, ""));
        assert!(!is_throttled(404, ""));
    }
}
