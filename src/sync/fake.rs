//! A scripted Google and an in-memory store for the sync tests.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use jiff::tz::TimeZone;
use serde_json::{Value, json};

use super::*;
use crate::auth::{self, AccessToken};
use crate::google::{Outgoing, Response, RetryPolicy, test_token};
use crate::secrets::RefreshToken;

pub(super) const ACCOUNT: &str = "alex@example.com";
pub(super) const HOLIDAYS: &str = "cs.czech#holiday@group.v.calendar.google.com";

/// One request the fake Google received.
#[derive(Debug, Clone)]
pub(super) struct Request {
    pub(super) path: String,
    pub(super) query: HashMap<String, String>,
    pub(super) bearer: String,
}

impl Request {
    pub(super) fn param(&self, name: &str) -> Option<&str> {
        self.query.get(name).map(String::as_str)
    }
}

pub(super) type Handler = Box<dyn FnMut(&Request) -> Result<Response, ureq::Error> + Send>;
pub(super) type WriteHandler = Box<dyn FnMut(&Outgoing) -> Result<Response, ureq::Error> + Send>;

/// A scripted Google: a handler answers each request; every request is
/// logged.
pub(super) struct FakeGoogle {
    pub(super) handler: Mutex<Handler>,
    pub(super) log: Mutex<Vec<Request>>,
    /// Answers writes; without one, a write fails the test (sync only
    /// reads, so only the poller's write commands set it).
    pub(super) writes: Mutex<Option<WriteHandler>>,
    pub(super) sent: Mutex<Vec<Outgoing>>,
}

impl FakeGoogle {
    pub(super) fn new(
        handler: impl FnMut(&Request) -> Result<Response, ureq::Error> + Send + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            handler: Mutex::new(Box::new(handler)),
            log: Mutex::new(Vec::new()),
            writes: Mutex::new(None),
            sent: Mutex::new(Vec::new()),
        })
    }

    /// Lets the fake answer writes with `handler`.
    pub(super) fn answer_writes(
        &self,
        handler: impl FnMut(&Outgoing) -> Result<Response, ureq::Error> + Send + 'static,
    ) {
        *self.writes.lock().unwrap() = Some(Box::new(handler));
    }

    pub(super) fn requests(&self) -> Vec<Request> {
        self.log.lock().unwrap().clone()
    }

    pub(super) fn event_requests(&self) -> Vec<Request> {
        self.requests()
            .into_iter()
            .filter(|r| r.path.ends_with("/events"))
            .collect()
    }
}

impl Transport for Arc<FakeGoogle> {
    async fn get(&self, url: String, bearer: String) -> Result<Response, ureq::Error> {
        let rest = url
            .strip_prefix("https://www.googleapis.com/calendar/v3")
            .expect("request outside the Calendar API");
        let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
        let request = Request {
            path: path.to_owned(),
            query: form_urlencoded::parse(query.as_bytes())
                .into_owned()
                .collect(),
            bearer,
        };
        self.log.lock().unwrap().push(request.clone());
        (self.handler.lock().unwrap())(&request)
    }

    /// Sync only reads: a write without a write handler is a bug in sync.
    async fn send(&self, request: Outgoing, _: String) -> Result<Response, ureq::Error> {
        self.sent.lock().unwrap().push(request.clone());
        match self.writes.lock().unwrap().as_mut() {
            Some(answer) => answer(&request),
            None => panic!(
                "sync sent a write: {} {}",
                request.method.as_str(),
                request.url
            ),
        }
    }
}

/// Tokens `t1`, `t2`, … — a new one for every refresh.
#[derive(Default)]
pub(super) struct FakeCredentials {
    pub(super) refreshes: usize,
    pub(super) revoked: bool,
    pub(super) unnoted: Option<RefreshToken>,
}

impl Credentials for FakeCredentials {
    async fn access_token(&mut self, renew: bool) -> Result<AccessToken, auth::Error> {
        if self.revoked {
            return Err(auth::Error::Revoked);
        }
        if renew || self.refreshes == 0 {
            self.refreshes += 1;
        }
        Ok(test_token(&format!("t{}", self.refreshes)))
    }

    fn unnoted(&self) -> Option<RefreshToken> {
        self.unnoted.clone()
    }
}

pub(super) type Api = CalendarApi<Arc<FakeGoogle>, FakeCredentials>;

pub(super) fn api(google: &Arc<FakeGoogle>) -> Api {
    CalendarApi::new(Arc::clone(google), FakeCredentials::default())
        .with_retry(RetryPolicy::IMMEDIATE)
}

pub(super) fn ok(body: Value) -> Result<Response, ureq::Error> {
    Ok(Response {
        status: 200,
        body: body.to_string(),
        retry_after: None,
    })
}

pub(super) fn status(code: u16, reason: &str) -> Result<Response, ureq::Error> {
    Ok(Response {
        status: code,
        body: json!({"error": {"code": code, "message": "scripted",
            "errors": [{"reason": reason}]}})
        .to_string(),
        retry_after: None,
    })
}

pub(super) fn offline() -> Result<Response, ureq::Error> {
    Err(ureq::Error::Io(std::io::Error::other(
        "network unreachable",
    )))
}

/// A calendar list entry; the account's own calendar is its primary one.
pub(super) fn list_entry(id: &str) -> Value {
    json!({"id": id, "summary": id, "accessRole": "owner", "timeZone": "Europe/Prague",
        "primary": id == ACCOUNT})
}

pub(super) fn calendar_list(ids: &[&str]) -> Value {
    json!({"items": ids.iter().map(|id| list_entry(id)).collect::<Vec<_>>()})
}

pub(super) fn timed(id: &str, start: &str, end: &str) -> Value {
    json!({"id": id, "status": "confirmed", "summary": id,
        "start": {"dateTime": start}, "end": {"dateTime": end}})
}

pub(super) fn cancelled(id: &str) -> Value {
    json!({"id": id, "status": "cancelled"})
}

pub(super) fn last_page(items: Vec<Value>, sync_token: &str) -> Value {
    json!({"items": items, "nextSyncToken": sync_token})
}

pub(super) fn store() -> Store {
    let mut s = Store::open_in_memory().unwrap();
    s.add_account(ACCOUNT).unwrap();
    s
}

pub(super) fn block_on<F: std::future::Future>(f: F) -> F::Output {
    async_io::block_on(f)
}

/// Ids of the events in the week of 2026-11-16, Prague time.
pub(super) fn week_ids(s: &Store) -> Vec<String> {
    s.events_between(
        "2026-11-15T23:00:00Z".parse::<Timestamp>().unwrap(),
        "2026-11-22T23:00:00Z".parse().unwrap(),
        &TimeZone::get("Europe/Prague").unwrap(),
    )
    .unwrap()
    .into_iter()
    .map(|e| e.id)
    .collect()
}

pub(super) fn synced(outcome: &Result<PassOutcome, ApiError>) -> &PassStats {
    match outcome {
        Ok(PassOutcome::Synced(stats)) => stats,
        other => panic!("expected a finished pass, got {other:?}"),
    }
}

pub(super) fn the_key(s: &Store, id: &str) -> CalendarKey {
    s.calendars()
        .unwrap()
        .into_iter()
        .find(|c| c.entry.id == id)
        .unwrap()
        .key
}
