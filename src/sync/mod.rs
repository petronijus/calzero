//! Brings one account's data in the store up to date with Google. It only
//! reads from Google; what it finds missing or changed changes the local
//! store and nothing else.
//!
//! Two steps, which a poller can run at different rates:
//!
//! - [`sync_calendar_list`] replaces the account's calendar list with
//!   Google's (`calendarList.list`, hidden calendars included).
//! - [`sync_calendar`] runs one pass over a calendar's events following the
//!   store's protocol (see [`crate::store`]): incremental with the stored
//!   `syncToken`, full without one; a 410 Gone switches to a full pass
//!   that sweeps what Google no longer has only once it has finished.
//!
//! [`sync_account`] does both for every calendar of the account, one
//! calendar after another (one store connection writes at a time anyway).
//! While the app runs, the [`poller`] decides when to run which step, by
//! the rules of [`schedule`].
//!
//! A failure that concerns the whole account (offline, revoked access)
//! ends the run with an error; a failure of one calendar (404, no access)
//! is reported for that calendar and the others go on. Either way the
//! store keeps what it had, so the views keep working offline.
//!
//! The store blocks on disk I/O, so these futures run on a background
//! executor, never the UI thread.

use std::collections::{HashMap, HashSet};
use std::fmt;

use serde_json::{Value, json};

use crate::calendar::{self, CalendarEntry};
use crate::event::ParseError;
use crate::google::{ApiError, CalendarApi, Credentials, Transport};
use crate::store::{self, CalendarKey, Store, SyncPass};

pub mod poller;
pub mod schedule;
pub mod wake;

#[derive(Debug)]
pub enum Error {
    Api(ApiError),
    Store(store::Error),
    /// The calendar list lacks the account's own primary calendar: Google
    /// Calendar is off for the user, or the refresh token belongs to
    /// another account. Nothing of the account can be trusted until it
    /// signs in again.
    ForeignList {
        account: String,
    },
    /// A write for an account that is not signed in here (or not yet).
    NotPolled {
        account: String,
    },
    /// Someone's calendar cannot be added to the list: only their free/busy
    /// times are shared (or nothing is), so there is no calendar to show.
    NotShared {
        calendar_id: String,
    },
    /// A write of two steps went half way and could not be taken back.
    HalfDone {
        what: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Api(e) => write!(f, "sync: {e}"),
            Error::Store(e) => write!(f, "sync: {e}"),
            Error::ForeignList { account } => write!(
                f,
                "sync: the calendar list lacks the primary calendar of {account}"
            ),
            Error::NotPolled { account } => write!(f, "{account} is not signed in here"),
            Error::NotShared { calendar_id } => write!(
                f,
                "{calendar_id} shares no calendar with this account (at most free/busy times)"
            ),
            Error::HalfDone { what } => write!(f, "{what}; the next sync shows how it is"),
        }
    }
}

impl Error {
    /// A write that failed this way may have been carried out at Google
    /// all the same (no answer came back): the user is told it may exist,
    /// and the next poll settles it.
    pub fn outcome_unknown(&self) -> bool {
        match self {
            Error::Api(ApiError::Network(_)) => true,
            Error::Api(ApiError::Google { status, .. }) => *status >= 500,
            _ => false,
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Api(e) => Some(e),
            Error::Store(e) => Some(e),
            Error::ForeignList { .. }
            | Error::NotPolled { .. }
            | Error::NotShared { .. }
            | Error::HalfDone { .. } => None,
        }
    }
}

impl From<ApiError> for Error {
    fn from(e: ApiError) -> Self {
        Error::Api(e)
    }
}

impl From<store::Error> for Error {
    fn from(e: store::Error) -> Self {
        Error::Store(e)
    }
}

/// A calendar list entry this version could not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedCalendar {
    /// Its id, when it had one. A calendar already in the store keeps its
    /// stored entry (and its events) instead of being forgotten.
    pub id: Option<String>,
    pub error: calendar::ParseError,
}

/// The result of [`sync_calendar_list`].
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarList {
    /// The account's calendars, in its list order.
    pub calendars: Vec<(CalendarKey, CalendarEntry)>,
    pub rejected: Vec<RejectedCalendar>,
    /// Whether the store holds another list than before; the views need
    /// not read again otherwise.
    pub changed: bool,
}

/// What one pass over a calendar did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PassStats {
    /// Whether the pass that finished was a full one.
    pub full: bool,
    /// Whether Google invalidated the `syncToken` and the pass started
    /// over as a full one.
    pub resynced: bool,
    pub pages: usize,
    pub upserted: usize,
    pub deleted: usize,
    pub tombstoned: usize,
    /// Events a full pass removed because Google no longer has them.
    pub swept: usize,
    /// Exceptions of a cancelled series that an incremental pass did not
    /// mention, fetched one by one to learn their status.
    pub rechecked: usize,
    /// Events this version could not read (stored hidden; the caller logs
    /// them).
    pub rejected: Vec<ParseError>,
}

impl PassStats {
    /// Whether the pass wrote to the store, so the views should read it
    /// again. An event listed unchanged (same `etag`) or older than the
    /// stored row is not written, so a full pass over an unchanged
    /// calendar does not count; an event this version cannot read
    /// replaces the stored one with a hidden row, which counts.
    pub fn changed(&self) -> bool {
        self.upserted + self.deleted + self.tombstoned + self.swept > 0 || !self.rejected.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PassOutcome {
    Synced(PassStats),
    /// Another pass over the calendar is running; nothing was done.
    Busy,
    /// A newer pass took the calendar over; this one's results were
    /// discarded.
    Overtaken,
}

impl PassOutcome {
    /// Whether the views should read the store again. A pass taken over
    /// may have stored pages the newer one then finds unchanged. (The
    /// poller runs one pass at a time, so the other is another program's, a
    /// spike's; what that one stores on its own shows with a refresh.)
    pub fn changed(&self) -> bool {
        match self {
            PassOutcome::Synced(stats) => stats.changed(),
            PassOutcome::Busy => false,
            PassOutcome::Overtaken => true,
        }
    }
}

/// A pass that failed.
#[derive(Debug)]
pub struct FailedPass {
    pub error: Error,
    /// Whether it had written to the store by then. The next try lists the
    /// same events and finds them stored, unchanged, so only this one can
    /// tell the views to read them.
    pub changed: bool,
}

impl From<store::Error> for FailedPass {
    /// One that failed before it wrote anything.
    fn from(e: store::Error) -> Self {
        Self {
            error: e.into(),
            changed: false,
        }
    }
}

/// One calendar's part of [`sync_account`].
#[derive(Debug)]
pub struct CalendarSync {
    pub key: CalendarKey,
    pub calendar_id: String,
    /// A failure here concerns this calendar only.
    pub result: Result<PassOutcome, ApiError>,
}

/// The result of [`sync_account`].
#[derive(Debug)]
pub struct AccountSync {
    pub rejected_calendars: Vec<RejectedCalendar>,
    pub calendars: Vec<CalendarSync>,
}

/// Replaces `account`'s calendar list in the store with Google's.
///
/// A list without the account's own primary calendar is refused: an empty
/// or truncated answer (Calendar switched off for a Workspace user, a
/// refresh token of another account) would otherwise forget every
/// calendar with its events.
pub async fn sync_calendar_list<T: Transport, C: Credentials>(
    store: &mut Store,
    account: &str,
    api: &mut CalendarApi<T, C>,
) -> Result<CalendarList, Error> {
    let items = api.calendar_list().await?;
    let has_own_primary = items.iter().any(|item| {
        item.get("primary").and_then(Value::as_bool) == Some(true)
            && item
                .get("id")
                .and_then(Value::as_str)
                .is_some_and(|id| id.eq_ignore_ascii_case(account))
    });
    if !has_own_primary {
        return Err(Error::ForeignList {
            account: account.to_owned(),
        });
    }
    let mut stored: HashMap<String, CalendarEntry> = store
        .calendars()?
        .into_iter()
        .filter(|c| c.account == account)
        .map(|c| (c.entry.id.clone(), c.entry))
        .collect();
    let (entries, rejected) = read_calendar_list(items, &mut stored);
    let stored = store.replace_calendar_list(account, &entries)?;
    Ok(CalendarList {
        calendars: stored.keys.into_iter().zip(entries).collect(),
        rejected,
        changed: stored.changed,
    })
}

/// Parses the list's entries; an unreadable one that is already stored
/// keeps its stored entry, so it is not forgotten with its events.
fn read_calendar_list(
    items: Vec<Value>,
    stored: &mut HashMap<String, CalendarEntry>,
) -> (Vec<CalendarEntry>, Vec<RejectedCalendar>) {
    let mut entries = Vec::with_capacity(items.len());
    let mut rejected = Vec::new();
    for item in items {
        let id = item.get("id").and_then(Value::as_str).map(str::to_owned);
        match CalendarEntry::from_google(item) {
            Ok(entry) => entries.push(entry),
            Err(error) => {
                if let Some(previous) = id.as_deref().and_then(|id| stored.remove(id)) {
                    entries.push(previous);
                }
                rejected.push(RejectedCalendar { id, error });
            }
        }
    }
    (entries, rejected)
}

/// Runs one pass over the events of the calendar `key` (Google's id
/// `calendar_id`). A pass that fails is abandoned, so the next attempt
/// need not wait for its lease.
pub async fn sync_calendar<T: Transport, C: Credentials>(
    store: &mut Store,
    api: &mut CalendarApi<T, C>,
    key: CalendarKey,
    calendar_id: &str,
) -> Result<PassOutcome, FailedPass> {
    let mut pass = match store.begin_sync(key) {
        Err(store::Error::SyncBusy(_)) => return Ok(PassOutcome::Busy),
        other => other?,
    };
    let mut stats = PassStats::default();
    let failed = |error, stats: &PassStats| FailedPass {
        error,
        changed: stats.changed(),
    };
    match read_pages(store, api, calendar_id, &mut pass, &mut stats).await {
        Ok(End::Overtaken) => Ok(PassOutcome::Overtaken),
        Ok(End::SyncToken(token)) => {
            stats.full = pass.is_full();
            match store.finish_sync(pass, &token) {
                Ok(swept) => {
                    stats.swept = swept;
                    Ok(PassOutcome::Synced(stats))
                }
                Err(store::Error::StalePass(_)) => Ok(PassOutcome::Overtaken),
                Err(e) => Err(failed(e.into(), &stats)),
            }
        }
        Err(e) => {
            // The error is what the caller needs to see; should releasing
            // the lease fail as well, it simply runs out
            // (`store::PASS_LEASE`). A stale pass releases nothing.
            let _ = store.abandon_sync(pass);
            Err(failed(e, &stats))
        }
    }
}

/// How the pages of a pass ended.
enum End {
    /// Every page is stored; the last one's `nextSyncToken`.
    SyncToken(String),
    Overtaken,
}

/// Fetches and stores every page of the pass. A 410 replaces `pass` with
/// a full one.
async fn read_pages<T: Transport, C: Credentials>(
    store: &mut Store,
    api: &mut CalendarApi<T, C>,
    calendar_id: &str,
    pass: &mut SyncPass,
    stats: &mut PassStats,
) -> Result<End, Error> {
    let mut page_token: Option<String> = None;
    let mut seen_page_tokens = HashSet::new();
    // What an incremental pass heard about, to find a cancelled series'
    // exceptions it heard nothing about.
    let mut received = HashSet::new();
    let mut cancelled_roots = Vec::new();
    loop {
        let page = match api
            .events_page(calendar_id, pass.sync_token(), page_token.as_deref())
            .await
        {
            Ok(page) => page,
            // The token expired: a full pass takes over (the old one becomes
            // stale and need not be abandoned). Once only, so a Google that
            // keeps answering 410 cannot loop.
            Err(ApiError::Gone) if !stats.resynced => {
                *pass = store.begin_full_sync(pass.calendar())?;
                stats.resynced = true;
                page_token = None;
                seen_page_tokens.clear();
                received.clear();
                cancelled_roots.clear();
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        stats.pages += 1;
        if !pass.is_full() {
            received.extend(
                page.items
                    .iter()
                    .filter_map(|item| item.get("id")?.as_str().map(str::to_owned)),
            );
        }
        let Some(roots) = store_items(store, pass, page.items, stats)? else {
            return Ok(End::Overtaken);
        };
        cancelled_roots.extend(roots);

        match page.next_page_token {
            Some(next) if !seen_page_tokens.insert(next.clone()) => {
                return Err(
                    ApiError::BadResponse("events listing repeated a page token".into()).into(),
                );
            }
            Some(next) => {
                page_token = Some(next);
                continue;
            }
            None => {}
        }
        let Some(sync_token) = page.next_sync_token else {
            return Err(
                ApiError::BadResponse("last events page without nextSyncToken".into()).into(),
            );
        };
        // A full listing states every exception's current status, and the
        // sweep removes what it left out. An incremental one that cancels
        // a series' master without a word about some of its exceptions
        // leaves them as they were; ask Google about each, so a deleted
        // meeting cannot linger until the next full pass.
        if !pass.is_full() {
            let unheard: Vec<String> = store
                .live_exceptions(pass.calendar(), &cancelled_roots)?
                .into_iter()
                .filter(|id| !received.contains(id))
                .collect();
            for id in unheard {
                let current = api
                    .event(calendar_id, &id)
                    .await?
                    // Google no longer knows it: the store turns a bare
                    // cancellation into a tombstone from what it knew.
                    .unwrap_or_else(|| json!({"id": id, "status": "cancelled"}));
                stats.rechecked += 1;
                if store_items(store, pass, vec![current], stats)?.is_none() {
                    return Ok(End::Overtaken);
                }
            }
        }
        return Ok(End::SyncToken(sync_token));
    }
}

/// Stores items into the pass and counts them; returns the ids of the
/// cancelled roots, or `None` when a newer pass took over.
fn store_items(
    store: &mut Store,
    pass: &SyncPass,
    items: Vec<Value>,
    stats: &mut PassStats,
) -> Result<Option<Vec<String>>, Error> {
    let report = match store.apply(pass, items) {
        Err(store::Error::StalePass(_)) => return Ok(None),
        other => other?,
    };
    stats.upserted += report.upserted;
    stats.deleted += report.deleted;
    stats.tombstoned += report.tombstoned;
    stats.rejected.extend(report.rejected);
    Ok(Some(report.cancelled_roots))
}

/// Refreshes the account's calendar list, then runs a pass over each of
/// its calendars.
pub async fn sync_account<T: Transport, C: Credentials>(
    store: &mut Store,
    account: &str,
    api: &mut CalendarApi<T, C>,
) -> Result<AccountSync, Error> {
    let list = sync_calendar_list(store, account, api).await?;
    let mut calendars = Vec::with_capacity(list.calendars.len());
    for (key, entry) in list.calendars {
        let result = sync_calendar(store, api, key, &entry.id).await;
        let result = match result.map_err(|failed| failed.error) {
            Ok(outcome) => Ok(outcome),
            Err(Error::Api(e)) if !e.is_account_wide() => Err(e),
            Err(e) => return Err(e),
        };
        calendars.push(CalendarSync {
            key,
            calendar_id: entry.id,
            result,
        });
    }
    Ok(AccountSync {
        rejected_calendars: list.rejected,
        calendars,
    })
}

#[cfg(test)]
mod fake;
#[cfg(test)]
mod tests;
