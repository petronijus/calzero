//! The local store: a SQLite database holding every account's calendar
//! list, events and sync state. Views render from it; sync writes into it.
//! It is a cache of Google's data, so it decides nothing remote: nothing
//! read from or missing in here ever causes a write to Google.
//!
//! **Threading.** A [`Store`] owns one connection and blocks on disk I/O,
//! so it lives on a background executor, never the UI thread. The database
//! runs in WAL mode: one writer (the sync) and any number of readers (each
//! with its own `Store`) work at the same time.
//!
//! **Sync protocol**, per calendar (see `docs/PLAN.md`, phase 1):
//!
//! 1. [`Store::begin_sync`] starts a pass: incremental with the stored
//!    `syncToken`, or full when there is none. While another pass over the
//!    calendar is alive it answers [`Error::SyncBusy`] instead, so a poll
//!    or a push notification arriving mid-pass is simply skipped. After
//!    Google answers 410 Gone, [`Store::begin_full_sync`] forgets the
//!    token and starts a full pass that takes over.
//! 2. [`Store::apply`] stores each page of `events.list` items in one
//!    transaction and renews the pass's lease. Pages are idempotent: a
//!    pass that dies half-way is simply started again.
//! 3. [`Store::finish_sync`] stores `nextSyncToken` from the last page.
//!    After a full pass it also deletes every event the pass did not
//!    receive (mark-and-sweep), so a full resync never shows an empty
//!    calendar while it runs. A pass that fails (network error) ends with
//!    [`Store::abandon_sync`], so the next attempt need not wait for the
//!    lease to expire.
//!
//! At most one pass per calendar can write: starting a pass makes every
//! older one stale ([`Error::StalePass`]), so a slow response from an
//! overtaken pass can never put old data over newer data. A pass whose
//! process died holds its lease for at most [`PASS_LEASE`].
//!
//! Recurring series are stored as Google sends them with
//! `singleEvents=false`: the master (with its `RRULE`s), its exceptions,
//! and its cancelled instances as tombstones. Expanding a series into
//! instances is the reader's job.

mod schema;

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use std::collections::HashMap;

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use rusqlite::types::Type;
use rusqlite::{Connection, OptionalExtension, Row, Transaction, TransactionBehavior, params};
use serde_json::Value;

use crate::auth::{AccountClient, ClientKind};
use crate::calendar::{AccessRole, CalendarEntry};
use crate::event::{
    Change, EditFacts, EventTime, Guest, OriginalStart, ParseError, Response, Status, day_bounds,
};
use crate::series::ended_by;

pub use schema::LATEST as SCHEMA_VERSION;

/// The free pages (of 4 KB) worth writing the file again for: 4 MB.
const COMPACT_PAGES: i64 = 1024;

/// How long a connection waits for another one's write lock.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);

/// How long a sync pass stays alive without storing a page. Each page
/// renews it; a request is cut off after 90 s (`http::REQUEST_TIMEOUT`)
/// and throttling waits at most 32 s between attempts
/// (`google::RetryPolicy`), so a live pass rarely comes near it. One that
/// does is overtaken by the next pass, which is safe.
pub const PASS_LEASE: Duration = Duration::from_secs(120);

/// A calendar in the store: one entry of one account's calendar list. The
/// same Google calendar seen by both accounts is two keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CalendarKey(i64);

impl CalendarKey {
    /// The key as a number, for a reference outside the app (the bar
    /// asking the running app to answer an invitation).
    pub fn number(self) -> i64 {
        self.0
    }

    /// The key a [`CalendarKey::number`] names; whether such a calendar
    /// exists is the caller's to check.
    pub fn from_number(n: i64) -> Self {
        Self(n)
    }

    /// A key for tests that need no store.
    #[cfg(test)]
    pub(crate) fn for_test(n: i64) -> Self {
        Self(n)
    }
}

impl fmt::Display for CalendarKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "calendar #{}", self.0)
    }
}

/// A calendar list entry with the account it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredCalendar {
    pub key: CalendarKey,
    pub account: String,
    pub entry: CalendarEntry,
    pub prefs: CalendarPrefs,
}

/// What [`Store::replace_calendar_list`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredList {
    /// The calendars' keys, in the order of the entries.
    pub keys: Vec<CalendarKey>,
    /// Whether the list differs from the one stored before.
    pub changed: bool,
}

/// The app's own view of a calendar; never sent to Google.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CalendarPrefs {
    /// Shown or hidden in calzero; `None` follows Google's grid
    /// (`selected`, not `hidden`).
    pub shown: Option<bool>,
    /// A colour override (`#rrggbb`).
    pub color: Option<String>,
    /// The place in the calendar list; `None` keeps Google's order after
    /// the placed ones.
    pub position: Option<i64>,
    /// New events go to this calendar.
    pub is_default: bool,
}

/// A displayable event: not cancelled, parsed. `raw` JSON is fetched
/// separately ([`Store::raw_event`]) so views never parse it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredEvent {
    pub cal: CalendarKey,
    pub id: String,
    pub status: Status,
    pub etag: Option<String>,
    pub ical_uid: Option<String>,
    pub summary: Option<String>,
    pub time: EventTime,
    /// The calendar's zone, which applies where `time` has no zone.
    pub calendar_zone: Option<String>,
    /// `RRULE`/`RDATE`/`EXDATE` lines; not empty only for a series' master.
    pub recurrence: Vec<String>,
    pub recurring_event_id: Option<String>,
    pub original_start: Option<OriginalStart>,
    /// The account's own answer, when it is invited.
    pub self_response: Option<Response>,
    /// Who may change it and who hears of a change.
    pub edit: EditFacts,
    /// Its own colour, over its calendar's.
    pub color_id: Option<String>,
}

/// A cancelled instance of a recurring series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tombstone {
    pub cal: CalendarKey,
    pub id: String,
    pub recurring_event_id: String,
    /// `None` when Google never told which instance it was.
    pub original_start: Option<OriginalStart>,
}

/// The stored exceptions of one series.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeriesExceptions {
    /// Instances that were changed (moved, retitled, …).
    pub changed: Vec<StoredEvent>,
    /// Instances that were deleted.
    pub cancelled: Vec<Tombstone>,
    /// Instances replaced by an exception this version cannot read. The
    /// expansion hides them like cancelled ones: showing the instance at
    /// its original time would show a meeting where it no longer is.
    pub unreadable: Vec<Tombstone>,
}

/// One running sync pass over a calendar; see the module docs.
#[derive(Debug)]
pub struct SyncPass {
    cal: CalendarKey,
    id: i64,
    generation: i64,
    token: Option<String>,
}

impl SyncPass {
    pub fn calendar(&self) -> CalendarKey {
        self.cal
    }

    /// The `syncToken` to send; `None` for a full pass.
    pub fn sync_token(&self) -> Option<&str> {
        self.token.as_deref()
    }

    pub fn is_full(&self) -> bool {
        self.token.is_none()
    }
}

/// What one [`Store::apply`] call did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ApplyReport {
    pub upserted: usize,
    /// Rows removed: cancelled single events and series masters that the
    /// store had.
    pub deleted: usize,
    /// Cancelled instances of a series, kept as tombstones.
    pub tombstoned: usize,
    /// Ids of cancellations that named no series: single events and
    /// series masters. A cancelled master's exceptions that the same pass
    /// does not mention are worth asking Google about
    /// ([`Store::live_exceptions`]).
    pub cancelled_roots: Vec<String>,
    /// Items this version could not parse. Those with an id are stored
    /// (hidden from views, raw JSON kept) so a later version can read
    /// them; the caller logs these.
    pub rejected: Vec<ParseError>,
}

#[derive(Debug)]
pub enum Error {
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
    /// The database was written by a newer calzero; it is never
    /// downgraded.
    NewerSchema {
        found: u32,
        supported: u32,
    },
    /// Neither `XDG_DATA_HOME` nor `HOME` is set.
    NoDataDir,
    /// A store opened only to read has another schema version than this
    /// calzero (the running one and this one are not the same version).
    OtherVersion(u32),
    UnknownAccount(String),
    UnknownCalendar(CalendarKey),
    /// The pass was overtaken by a newer one; its results are discarded.
    StalePass(CalendarKey),
    /// Another pass over the calendar is running; try again later.
    SyncBusy(CalendarKey),
    /// New events cannot go to a calendar the account may only read.
    ReadOnlyCalendar(CalendarKey),
}

impl Error {
    /// Whether one stored value does not read (its text is broken), rather
    /// than the store: the rows around it still do.
    pub fn is_unreadable_value(&self) -> bool {
        matches!(
            self,
            Error::Sqlite(rusqlite::Error::FromSqlConversionFailure(..))
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Sqlite(e) => write!(f, "store: {e}"),
            Error::Io(e) => write!(f, "store: {e}"),
            Error::NewerSchema { found, supported } => write!(
                f,
                "the store has schema version {found}, this calzero supports up to {supported}; \
                 a newer calzero wrote it"
            ),
            Error::NoDataDir => f.write_str("neither XDG_DATA_HOME nor HOME is set"),
            Error::OtherVersion(found) => write!(
                f,
                "the store has schema version {found}, this calzero {SCHEMA_VERSION}: \
                 restart calzero after an update"
            ),
            Error::UnknownAccount(a) => write!(f, "no account {a} in the store"),
            Error::UnknownCalendar(c) => write!(f, "no {c} in the store"),
            Error::StalePass(c) => write!(f, "sync pass over {c} was overtaken by a newer one"),
            Error::SyncBusy(c) => write!(f, "another sync pass over {c} is running"),
            Error::ReadOnlyCalendar(c) => write!(f, "{c} is read-only: it cannot be the default"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Sqlite(e) => Some(e),
            Error::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sqlite(e)
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}

pub struct Store {
    conn: Connection,
}

impl Store {
    /// `$XDG_DATA_HOME/calzero/calzero.sqlite3`, falling back to
    /// `~/.local/share`. It is data, not cache: later phases keep local
    /// state in it that Google does not have (pending deletes, settings).
    pub fn default_path() -> Result<PathBuf, Error> {
        data_path(|name| std::env::var_os(name))
    }

    /// Opens (creating it when missing) and migrates the database at
    /// `path`. It holds every event's details, so its directory is made
    /// owner-only (0700, also when it already existed) and the database
    /// file 0600.
    pub fn open(path: &Path) -> Result<Self, Error> {
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            make_private_dir(dir)?;
        }
        let conn = Connection::open(path)?;
        set_mode(path, 0o600)?;
        // WAL lets the views read while the sync writes; NORMAL is durable
        // across application crashes, and a power cut loses at most the
        // last transactions, which the next sync fetches again.
        conn.pragma_update_and_check(None, "journal_mode", "WAL", |_| Ok(()))?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::init(conn)
    }

    /// Gives back the room deleted events left in the file at `path`, when
    /// it is much: at least [`COMPACT_PAGES`] and a quarter of the file.
    /// Whether it did. Takes a moment (the file is written again) and the
    /// write lock: call it off the UI thread and not in a hurry. Nothing
    /// stored changes.
    pub fn compact(path: &Path) -> Result<bool, Error> {
        let store = Self::open(path)?;
        let count = |pragma| -> rusqlite::Result<i64> {
            store.conn.pragma_query_value(None, pragma, |r| r.get(0))
        };
        let (free, pages) = (count("freelist_count")?, count("page_count")?);
        if free < COMPACT_PAGES || free * 4 < pages {
            return Ok(false);
        }
        store.conn.execute_batch("VACUUM")?;
        // The whole file went through the log: into the file, and the log
        // emptied, unless someone reads just now (then at a later commit).
        store
            .conn
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        Ok(true)
    }

    /// The store at `path` for reading only, from another process than
    /// the app's (the bar's `calzero --next`): nothing is created, changed
    /// or migrated. A store of another schema version (calzero was updated
    /// and the running one is older, or the other way round) is an error
    /// rather than read wrongly.
    pub fn open_read_only(path: &Path) -> Result<Self, Error> {
        use rusqlite::OpenFlags;
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        let version: u32 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if version != SCHEMA_VERSION {
            return Err(Error::OtherVersion(version));
        }
        Ok(Self { conn })
    }

    /// A private in-memory database (tests, and a fallback when the data
    /// directory cannot be written).
    pub fn open_in_memory() -> Result<Self, Error> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(mut conn: Connection) -> Result<Self, Error> {
        conn.busy_timeout(BUSY_TIMEOUT)?;
        conn.pragma_update(None, "foreign_keys", true)?;
        migrate(&mut conn)?;
        Ok(Self { conn })
    }

    /// Runs `f` on one read snapshot: every query in it sees the database
    /// as it was at its first read, though another connection (the
    /// poller) commits meanwhile. The views read through this, so a page
    /// landing halfway through a load cannot show an instance twice.
    pub fn read_snapshot<R>(
        &mut self,
        f: impl FnOnce(&Store) -> Result<R, Error>,
    ) -> Result<R, Error> {
        // Dropping the transaction rolls it back: on an error from `f` and
        // on a panic in it alike, so the snapshot never outlives the call.
        let tx = self.conn.unchecked_transaction()?;
        let value = f(self)?;
        tx.commit()?;
        Ok(value)
    }

    /// A preference the app stored, `None` when it never stored one.
    pub fn setting(&self, key: &str) -> Result<Option<String>, Error> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }

    /// Stores a preference, replacing the one before.
    pub fn set_setting(&mut self, key: &str, value: &str) -> Result<(), Error> {
        self.set_settings(&[(key, value)])
    }

    /// Stores several preferences at once: all of them or none.
    pub fn set_settings(&mut self, pairs: &[(&str, &str)]) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        for (key, value) in pairs {
            tx.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT (key) DO UPDATE SET value = excluded.value",
                [key, value],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn schema_version(&self) -> Result<u32, Error> {
        Ok(user_version(&self.conn)?)
    }

    // ── accounts ────────────────────────────────────────────────────────

    /// Adds a signed-in account; adding it again changes nothing.
    pub fn add_account(&mut self, email: &str) -> Result<(), Error> {
        self.conn.execute(
            "INSERT INTO accounts (email, added_utc) VALUES (?1, ?2) ON CONFLICT DO NOTHING",
            params![email, Timestamp::now().as_second()],
        )?;
        Ok(())
    }

    /// Adds an account that just signed in, or changes it, with the client
    /// it signed in with.
    pub fn set_account_client(&mut self, email: &str, client: &AccountClient) -> Result<(), Error> {
        self.conn.execute(
            "INSERT INTO accounts (email, added_utc, client, hosted_domain) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (email) DO UPDATE SET client = ?3, hosted_domain = ?4",
            params![
                email,
                Timestamp::now().as_second(),
                client.kind.as_str(),
                client.hosted_domain
            ],
        )?;
        Ok(())
    }

    /// The client each account last signed in with, for the accounts the
    /// store knows it of (see [`Store::set_account_client`]).
    pub fn account_clients(&self) -> Result<HashMap<String, AccountClient>, Error> {
        let mut stmt = self.conn.prepare(
            "SELECT email, client, hosted_domain FROM accounts WHERE client IS NOT NULL",
        )?;
        let rows = stmt.query_map([], |r| {
            let name: String = r.get(1)?;
            let kind = ClientKind::parse(&name)
                .ok_or_else(|| corrupt(1, format!("unknown account client {name:?}")))?;
            Ok((
                r.get(0)?,
                AccountClient {
                    kind,
                    hosted_domain: r.get(2)?,
                },
            ))
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The accounts, in the order they were added.
    pub fn accounts(&self) -> Result<Vec<String>, Error> {
        let mut stmt = self
            .conn
            .prepare("SELECT email FROM accounts ORDER BY added_utc, email")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Forgets an account with its calendars and events (local only).
    /// Returns whether it existed.
    pub fn remove_account(&mut self, email: &str) -> Result<bool, Error> {
        Ok(self
            .conn
            .execute("DELETE FROM accounts WHERE email = ?1", [email])?
            > 0)
    }

    // ── calendars ───────────────────────────────────────────────────────

    /// Replaces an account's calendar list with a complete fresh one
    /// (every page of `calendarList.list`). Calendars already known keep
    /// their key, sync state and events; calendars missing from `entries`
    /// are forgotten with their events. A list equal to the stored one
    /// writes nothing, so nobody has to read again.
    ///
    /// The list must be fetched with `showHidden=true`: Google leaves
    /// hidden calendars out otherwise, and they would be forgotten here.
    pub fn replace_calendar_list(
        &mut self,
        account: &str,
        entries: &[CalendarEntry],
    ) -> Result<StoredList, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let known = tx
            .query_row("SELECT 1 FROM accounts WHERE email = ?1", [account], |_| {
                Ok(())
            })
            .optional()?;
        if known.is_none() {
            return Err(Error::UnknownAccount(account.to_owned()));
        }
        let stored = calendar_list(&tx, account)?;
        if stored.iter().map(|(_, e)| e).eq(entries) {
            return Ok(StoredList {
                keys: stored.into_iter().map(|(key, _)| key).collect(),
                changed: false,
            });
        }
        let mut keys = Vec::with_capacity(entries.len());
        {
            let mut upsert = tx.prepare(
                "INSERT INTO calendars (account, id, summary, summary_override, time_zone,
                     access_role, background_color, foreground_color, is_primary, hidden,
                     selected, etag, raw, list_order)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)
                 ON CONFLICT (account, id) DO UPDATE SET
                     summary = excluded.summary,
                     summary_override = excluded.summary_override,
                     time_zone = excluded.time_zone,
                     access_role = excluded.access_role,
                     background_color = excluded.background_color,
                     foreground_color = excluded.foreground_color,
                     is_primary = excluded.is_primary,
                     hidden = excluded.hidden,
                     selected = excluded.selected,
                     etag = excluded.etag,
                     raw = excluded.raw,
                     list_order = excluded.list_order
                 RETURNING cal",
            )?;
            for (order, e) in entries.iter().enumerate() {
                let cal = upsert.query_row(
                    params![
                        account,
                        e.id,
                        e.summary,
                        e.summary_override,
                        e.time_zone,
                        e.access_role.as_str(),
                        e.background_color,
                        e.foreground_color,
                        e.primary,
                        e.hidden,
                        e.selected,
                        e.etag,
                        e.raw.to_string(),
                        order as i64,
                    ],
                    |r| r.get(0),
                )?;
                keys.push(CalendarKey(cal));
            }
        }
        let keep = Value::from(keys.iter().map(|k| k.0).collect::<Vec<_>>()).to_string();
        tx.execute(
            "DELETE FROM calendars
             WHERE account = ?1 AND cal NOT IN (SELECT value FROM json_each(?2))",
            params![account, keep],
        )?;
        tx.commit()?;
        Ok(StoredList {
            keys,
            changed: true,
        })
    }

    /// Every calendar, grouped by account (in the order the accounts were
    /// added), each account's in its calendar list order.
    pub fn calendars(&self) -> Result<Vec<StoredCalendar>, Error> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {ENTRY_COLUMNS}, c.account, p.shown, p.color, p.position,
                    COALESCE(p.is_default, 0)
             FROM calendars c JOIN accounts a ON a.email = c.account
             LEFT JOIN calendar_prefs p ON p.cal = c.cal
             ORDER BY a.added_utc, a.email, p.position IS NULL, p.position, c.list_order,
                      c.cal"
        ))?;
        let rows = stmt.query_map([], |r| {
            let (key, entry) = read_entry(r)?;
            Ok(StoredCalendar {
                key,
                account: r.get(13)?,
                entry,
                prefs: CalendarPrefs {
                    shown: r.get(14)?,
                    color: r.get(15)?,
                    position: r.get(16)?,
                    is_default: r.get(17)?,
                },
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Shows or hides a calendar in calzero (`None`: as Google's grid).
    pub fn set_calendar_shown(
        &mut self,
        cal: CalendarKey,
        shown: Option<bool>,
    ) -> Result<(), Error> {
        self.upsert_prefs(cal, "shown", shown.map(i64::from).into())
    }

    /// Overrides a calendar's colour (`None`: Google's).
    pub fn set_calendar_color(
        &mut self,
        cal: CalendarKey,
        color: Option<&str>,
    ) -> Result<(), Error> {
        self.upsert_prefs(cal, "color", color.map(str::to_owned).into())
    }

    /// Makes `cal` the calendar new events go to, the only one. A
    /// calendar the account may only read is refused.
    pub fn set_default_calendar(&mut self, cal: CalendarKey) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        known_calendar(&tx, cal)?;
        let role: String = tx.query_row(
            "SELECT access_role FROM calendars WHERE cal = ?1",
            [cal.0],
            |r| r.get(0),
        )?;
        if !AccessRole::parse(&role).is_some_and(AccessRole::can_write) {
            return Err(Error::ReadOnlyCalendar(cal));
        }
        tx.execute(
            "UPDATE calendar_prefs SET is_default = 0 WHERE is_default = 1",
            [],
        )?;
        tx.execute(
            "INSERT INTO calendar_prefs (cal, is_default) VALUES (?1, 1)
             ON CONFLICT (cal) DO UPDATE SET is_default = 1",
            [cal.0],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Puts the calendars in `order` at the top of the list, in that order;
    /// calendars left out lose their place and follow in Google's order.
    pub fn set_calendar_order(&mut self, order: &[CalendarKey]) -> Result<(), Error> {
        let tx = self.conn.transaction()?;
        tx.execute("UPDATE calendar_prefs SET position = NULL", [])?;
        for (i, cal) in order.iter().enumerate() {
            known_calendar(&tx, *cal)?;
            tx.execute(
                "INSERT INTO calendar_prefs (cal, position) VALUES (?1, ?2)
                 ON CONFLICT (cal) DO UPDATE SET position = excluded.position",
                params![cal.0, i as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    fn upsert_prefs(
        &mut self,
        cal: CalendarKey,
        column: &'static str,
        value: rusqlite::types::Value,
    ) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        known_calendar(&tx, cal)?;
        tx.execute(
            &format!(
                "INSERT INTO calendar_prefs (cal, {column}) VALUES (?1, ?2)
                 ON CONFLICT (cal) DO UPDATE SET {column} = excluded.{column}"
            ),
            params![cal.0, value],
        )?;
        tx.commit()?;
        Ok(())
    }

    // ── sync ────────────────────────────────────────────────────────────

    /// The stored `syncToken`; `None` means the next pass is full.
    pub fn sync_token(&self, cal: CalendarKey) -> Result<Option<String>, Error> {
        self.conn
            .query_row(
                "SELECT sync_token FROM calendars WHERE cal = ?1",
                [cal.0],
                |r| r.get(0),
            )
            .optional()?
            .ok_or(Error::UnknownCalendar(cal))
    }

    /// Starts a pass: incremental when a `syncToken` is stored, else full.
    /// [`Error::SyncBusy`] while another pass over the calendar is alive.
    pub fn begin_sync(&mut self, cal: CalendarKey) -> Result<SyncPass, Error> {
        self.begin_sync_at(cal, Timestamp::now())
    }

    fn begin_sync_at(&mut self, cal: CalendarKey, now: Timestamp) -> Result<SyncPass, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (lease, token): (Option<i64>, Option<String>) = tx
            .query_row(
                "SELECT pass_lease_utc, sync_token FROM calendars WHERE cal = ?1",
                [cal.0],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Error::UnknownCalendar(cal))?;
        if lease.is_some_and(|until| until > now.as_second()) {
            return Err(Error::SyncBusy(cal));
        }
        let pass = start_pass(&tx, cal, token.is_none(), now)?;
        tx.commit()?;
        Ok(pass)
    }

    /// Starts a full pass and forgets the stored `syncToken` (Google
    /// answered 410 Gone, or the user asked for a resync). It takes over
    /// from any pass still running, which becomes stale. The calendar's
    /// events stay visible until [`Store::finish_sync`] sweeps the ones
    /// the pass did not receive.
    pub fn begin_full_sync(&mut self, cal: CalendarKey) -> Result<SyncPass, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let pass = start_pass(&tx, cal, true, Timestamp::now())?;
        tx.commit()?;
        Ok(pass)
    }

    /// Ends a pass that failed, releasing its lease so the next attempt
    /// can start at once. What it applied stays (pages are idempotent);
    /// the token stays as it was. A stale pass releases nothing.
    pub fn abandon_sync(&mut self, pass: SyncPass) -> Result<(), Error> {
        self.conn.execute(
            "UPDATE calendars SET pass_lease_utc = NULL WHERE cal = ?1 AND pass_id = ?2",
            params![pass.cal.0, pass.id],
        )?;
        Ok(())
    }

    /// Stores one page of `events.list` items, all or nothing, and renews
    /// the pass's lease.
    pub fn apply(
        &mut self,
        pass: &SyncPass,
        items: impl IntoIterator<Item = Value>,
    ) -> Result<ApplyReport, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let zone = check_pass(&tx, pass)?;
        tx.execute(
            "UPDATE calendars SET pass_lease_utc = ?2 WHERE cal = ?1",
            params![pass.cal.0, lease_until(Timestamp::now())],
        )?;
        let mut report = ApplyReport::default();
        for raw in items {
            apply_one(&tx, pass, zone.as_deref(), raw, &mut report)?;
        }
        tx.commit()?;
        Ok(report)
    }

    /// Stores an event as Google answered a write the user made (insert,
    /// patch, move), so it shows before the next poll. Outside any pass:
    /// it takes the calendar's current generation, and the next pass that
    /// mentions the event replaces it with Google's version, as for any
    /// other event; a full pass that no longer finds it sweeps it.
    pub fn put_written(&mut self, cal: CalendarKey, raw: Value) -> Result<(), Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (id, generation, zone): (i64, i64, Option<String>) = tx
            .query_row(
                "SELECT pass_id, sync_generation, time_zone FROM calendars WHERE cal = ?1",
                [cal.0],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?
            .ok_or(Error::UnknownCalendar(cal))?;
        let pass = SyncPass {
            cal,
            id,
            generation,
            token: None,
        };
        apply_one(
            &tx,
            &pass,
            zone.as_deref(),
            raw,
            &mut ApplyReport::default(),
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Ends a pass with the last page's `nextSyncToken`. After a full pass
    /// it deletes the events the pass did not receive; returns how many.
    pub fn finish_sync(&mut self, pass: SyncPass, next_sync_token: &str) -> Result<usize, Error> {
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)?;
        check_pass(&tx, &pass)?;
        let swept = if pass.is_full() {
            tx.execute(
                "DELETE FROM events WHERE cal = ?1 AND sync_generation < ?2",
                params![pass.cal.0, pass.generation],
            )?
        } else {
            0
        };
        tx.execute(
            "UPDATE calendars SET sync_token = ?2, pass_lease_utc = NULL WHERE cal = ?1",
            params![pass.cal.0, next_sync_token],
        )?;
        tx.commit()?;
        Ok(swept)
    }

    // ── reading events ──────────────────────────────────────────────────

    /// Single events and series exceptions that overlap `[from, to)`,
    /// all-day events first, then by start. All-day events are matched by
    /// their civil dates in `view_zone`. Series masters are not included
    /// (see [`Store::series_masters`]); neither are cancelled or invalid
    /// rows. An event of zero length at `from` counts as overlapping.
    pub fn events_between(
        &self,
        from: Timestamp,
        to: Timestamp,
        view_zone: &TimeZone,
    ) -> Result<Vec<StoredEvent>, Error> {
        let (first_day, end_day) = day_bounds(from, to, view_zone);
        // Each kind through its index by the end: an event that overlaps
        // ends at or after the start (its end is never before its start),
        // so only those are read, not the whole history before `to`.
        let sql = format!(
            "SELECT {EVENT_COLUMNS} FROM events e INDEXED BY events_timed_end
             JOIN calendars c ON c.cal = e.cal
             WHERE e.kind = 'timed' AND e.end_utc >= ?1 AND e.start_utc < ?2
               AND (e.end_utc > ?1 OR e.start_utc >= ?1)
               AND e.recurrence IS NULL AND e.status IN ('confirmed', 'tentative')
             UNION ALL
             SELECT {EVENT_COLUMNS} FROM events e INDEXED BY events_all_day_end
             JOIN calendars c ON c.cal = e.cal
             WHERE e.kind = 'all_day' AND e.end_date >= ?3 AND e.start_date < ?4
               AND (e.end_date > ?3 OR e.start_date >= ?3)
               AND e.recurrence IS NULL AND e.status IN ('confirmed', 'tentative')
             ORDER BY 7, 12, 8, 9, 1, 2"
        );
        // (A compound query orders by result columns: kind, start_date,
        // start_utc, end_utc, cal, id of EVENT_COLUMNS.)
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(
            params![
                from.as_second(),
                to.as_second(),
                first_day.to_string(),
                end_day.to_string(),
            ],
            read_event,
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The masters of every recurring series that is not cancelled.
    pub fn series_masters(&self) -> Result<Vec<StoredEvent>, Error> {
        self.series_masters_after(Timestamp::MIN)
    }

    /// The masters of the series that can have an instance ending at `from`
    /// or later: all but the cancelled ones and those over by then
    /// ([`crate::series::ended_by`]). Most series of a store of some years
    /// are long over.
    pub fn series_masters_after(&self, from: Timestamp) -> Result<Vec<StoredEvent>, Error> {
        let sql = format!(
            "SELECT {EVENT_COLUMNS} FROM events e INDEXED BY events_series_end
             JOIN calendars c ON c.cal = e.cal
             WHERE e.recurrence IS NOT NULL AND e.series_end_utc >= ?1
               AND e.status IN ('confirmed', 'tentative')
             ORDER BY e.cal, e.id"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map([from.as_second()], read_event)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The changed, cancelled and unreadable instances of one series.
    pub fn series_exceptions(
        &self,
        cal: CalendarKey,
        master_id: &str,
    ) -> Result<SeriesExceptions, Error> {
        // Through `events_series`, named: without statistics SQLite takes
        // the primary key's `cal` instead and reads the calendar's whole
        // table for every series (most of a second for a few hundred
        // series, on every view). The partial index needs the `IS NOT
        // NULL` spelled out.
        let sql = format!(
            "SELECT {EVENT_COLUMNS} FROM events e INDEXED BY events_series
             JOIN calendars c ON c.cal = e.cal
             WHERE e.cal = ?1 AND e.recurring_event_id = ?2
               AND e.recurring_event_id IS NOT NULL
               AND e.status IN ('confirmed', 'tentative')
             ORDER BY e.original_start_date, e.original_start_utc, e.id"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let changed = stmt
            .query_map(params![cal.0, master_id], read_event)?
            .collect::<Result<_, _>>()?;

        let mut stmt = self.conn.prepare_cached(
            "SELECT status, id, original_start_utc, original_start_date
             FROM events INDEXED BY events_series
             WHERE cal = ?1 AND recurring_event_id = ?2 AND recurring_event_id IS NOT NULL
               AND status IN ('cancelled', 'invalid')
             ORDER BY original_start_date, original_start_utc, id",
        )?;
        let mut rows = stmt.query(params![cal.0, master_id])?;
        let (mut cancelled, mut unreadable) = (Vec::new(), Vec::new());
        while let Some(r) = rows.next()? {
            let status: String = r.get(0)?;
            let hidden = Tombstone {
                cal,
                id: r.get(1)?,
                recurring_event_id: master_id.to_owned(),
                original_start: original_start(r, 2, 3)?,
            };
            if status == "cancelled" {
                cancelled.push(hidden);
            } else {
                unreadable.push(hidden);
            }
        }
        Ok(SeriesExceptions {
            changed,
            cancelled,
            unreadable,
        })
    }

    /// The exceptions of every series whose original start lies in
    /// `[from, to)` (a timed one by its instant, an all-day one by its date
    /// in `[first_day, end_day)`), by calendar and series: what a view
    /// needs to hide the instances they replace, in two passes over the
    /// series index instead of two queries per series.
    pub fn exceptions_between(
        &self,
        from: Timestamp,
        to: Timestamp,
        first_day: Date,
        end_day: Date,
    ) -> Result<HashMap<(CalendarKey, String), SeriesExceptions>, Error> {
        let mut out: HashMap<(CalendarKey, String), SeriesExceptions> = HashMap::new();
        // A timed and an all-day half, each through its index by the
        // start replaced.
        let halves = |columns: &str, statuses: &str| {
            format!(
                "SELECT {columns} FROM events e INDEXED BY events_exception_utc
                 JOIN calendars c ON c.cal = e.cal
                 WHERE e.recurring_event_id IS NOT NULL AND e.original_start_utc IS NOT NULL
                   AND e.original_start_utc >= ?1 AND e.original_start_utc < ?2
                   AND e.status IN ({statuses})
                 UNION ALL
                 SELECT {columns} FROM events e INDEXED BY events_exception_date
                 JOIN calendars c ON c.cal = e.cal
                 WHERE e.recurring_event_id IS NOT NULL AND e.original_start_date IS NOT NULL
                   AND e.original_start_date >= ?3 AND e.original_start_date < ?4
                   AND e.status IN ({statuses})"
            )
        };
        let sql = halves(EVENT_COLUMNS, "'confirmed', 'tentative'");
        let bounds = params![
            from.as_second(),
            to.as_second(),
            first_day.to_string(),
            end_day.to_string()
        ];
        let mut stmt = self.conn.prepare_cached(&sql)?;
        for row in stmt.query_map(bounds, read_event)? {
            let e = row?;
            let Some(master) = e.recurring_event_id.clone() else {
                continue;
            };
            out.entry((e.cal, master)).or_default().changed.push(e);
        }
        let sql = halves(
            "e.status, e.id, e.original_start_utc, e.original_start_date, e.cal, \
             e.recurring_event_id",
            "'cancelled', 'invalid'",
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(bounds)?;
        while let Some(r) = rows.next()? {
            let status: String = r.get(0)?;
            let cal = CalendarKey(r.get(4)?);
            let master: String = r.get(5)?;
            let hidden = Tombstone {
                cal,
                id: r.get(1)?,
                recurring_event_id: master.clone(),
                original_start: original_start(r, 2, 3)?,
            };
            let entry = out.entry((cal, master)).or_default();
            if status == "cancelled" {
                entry.cancelled.push(hidden);
            } else {
                entry.unreadable.push(hidden);
            }
        }
        Ok(out)
    }

    /// The ids of the displayable exceptions (changed instances) stored
    /// for any of the series `masters` of calendar `cal`.
    pub fn live_exceptions(
        &self,
        cal: CalendarKey,
        masters: &[String],
    ) -> Result<Vec<String>, Error> {
        if masters.is_empty() {
            return Ok(Vec::new());
        }
        let masters = Value::from(masters.to_vec()).to_string();
        let mut stmt = self.conn.prepare_cached(
            "SELECT id FROM events
             WHERE cal = ?1 AND status IN ('confirmed', 'tentative')
               AND recurring_event_id IN (SELECT value FROM json_each(?2))
             ORDER BY id",
        )?;
        let rows = stmt.query_map(params![cal.0, masters], |r| r.get(0))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The single out of office events on `cal` that end after `at`,
    /// soonest first.
    pub fn away_after(&self, cal: CalendarKey, at: Timestamp) -> Result<Vec<StoredEvent>, Error> {
        let sql = format!(
            "SELECT {EVENT_COLUMNS} FROM events e INDEXED BY events_away
             JOIN calendars c ON c.cal = e.cal
             WHERE e.cal = ?1 AND e.event_type = 'outOfOffice' AND e.end_utc > ?2
               AND e.kind = 'timed'
               AND e.recurrence IS NULL AND e.recurring_event_id IS NULL
               AND e.status IN ('confirmed', 'tentative')
             ORDER BY e.start_utc, e.id"
        );
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt.query_map(params![cal.0, at.as_second()], read_event)?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The full JSON Google sent for an event (the event panel's fields).
    pub fn raw_event(&self, cal: CalendarKey, id: &str) -> Result<Option<Value>, Error> {
        Ok(self
            .conn
            .query_row(
                "SELECT raw FROM event_json WHERE cal = ?1 AND id = ?2",
                params![cal.0, id],
                |r| json(r, 0),
            )
            .optional()?)
    }

    /// The people the stored events had as guests, met most often first:
    /// the guest field's suggestions as the user types. Not the accounts
    /// themselves, not rooms, not cancelled events.
    pub fn people_met(&self, limit: usize) -> Result<Vec<crate::people::Found>, Error> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT g.email, max(g.name), count(*), max(e.start_utc)
               FROM event_guests g JOIN events e ON e.cal = g.cal AND e.id = g.id
              WHERE g.email NOT IN (SELECT lower(email) FROM accounts)
              GROUP BY g.email
              ORDER BY count(*) DESC, max(e.start_utc) DESC
              LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], |r| {
            let email: String = r.get(0)?;
            let name: Option<String> = r.get(1)?;
            let met: i64 = r.get(2)?;
            let last: Option<i64> = r.get(3)?;
            Ok((email, name, met, last))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (email, name, met, last) = row?;
            if !crate::people::is_email(&email) {
                continue;
            }
            out.push(crate::people::Found {
                met: u32::try_from(met).unwrap_or(u32::MAX),
                last_met: last.and_then(|s| Timestamp::from_second(s).ok()),
                ..crate::people::Found::new(&email, name.as_deref(), crate::people::Source::Recent)
            });
        }
        Ok(out)
    }
}

// ── internals ───────────────────────────────────────────────────────────

fn data_path(env: impl Fn(&str) -> Option<OsString>) -> Result<PathBuf, Error> {
    let base = data_home(env).ok_or(Error::NoDataDir)?;
    Ok(base.join(APP_DIR).join(DB_FILE))
}

/// The directory under the data home that holds the store.
pub(crate) const APP_DIR: &str = "calzero";
/// The store's file name in [`APP_DIR`].
pub(crate) const DB_FILE: &str = "calzero.sqlite3";

/// `$XDG_DATA_HOME`, falling back to `~/.local/share`; only absolute paths
/// count. `None` without either.
pub(crate) fn data_home(env: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    let absolute = |name: &str| env(name).map(PathBuf::from).filter(|p| p.is_absolute());
    absolute("XDG_DATA_HOME").or_else(|| absolute("HOME").map(|h| h.join(".local").join("share")))
}

/// Creates `dir` (and missing parents) and makes `dir` itself owner-only,
/// also when it already existed with looser permissions. Owner-only on the
/// directory also covers the `-wal` and `-shm` files SQLite creates later.
pub(crate) fn make_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    set_mode(dir, 0o700)
}

fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

fn lease_until(now: Timestamp) -> i64 {
    now.as_second() + PASS_LEASE.as_secs() as i64
}

fn user_version(conn: &Connection) -> rusqlite::Result<u32> {
    conn.pragma_query_value(None, "user_version", |r| r.get(0))
}

/// Runs the migrations the database lacks. Each step re-reads the version
/// inside its write transaction, so two processes opening the same new
/// database never run a migration twice.
fn migrate(conn: &mut Connection) -> Result<(), Error> {
    let found = user_version(conn)?;
    if found > SCHEMA_VERSION {
        return Err(Error::NewerSchema {
            found,
            supported: SCHEMA_VERSION,
        });
    }
    for (from, step) in schema::MIGRATIONS.iter().enumerate().skip(found as usize) {
        let to = from as u32 + 1;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if user_version(&tx)? < to {
            step.run(&tx)?;
            tx.pragma_update(None, "user_version", to)?;
        }
        tx.commit()?;
    }
    Ok(())
}

/// Starts a new pass, making every older one stale and taking the lease. A
/// full pass also bumps the sweep generation and forgets the token, so a
/// crash before it finishes leads to another full pass.
fn start_pass(
    tx: &Transaction<'_>,
    cal: CalendarKey,
    full: bool,
    now: Timestamp,
) -> Result<SyncPass, Error> {
    let (id, generation, token) = tx
        .query_row(
            "UPDATE calendars SET
                 pass_id = pass_id + 1,
                 pass_lease_utc = ?2,
                 sync_generation = sync_generation + ?3,
                 sync_token = CASE WHEN ?3 THEN NULL ELSE sync_token END
             WHERE cal = ?1
             RETURNING pass_id, sync_generation, sync_token",
            params![cal.0, lease_until(now), full],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or(Error::UnknownCalendar(cal))?;
    Ok(SyncPass {
        cal,
        id,
        generation,
        token,
    })
}

/// Fails unless `pass` is still the calendar's current one; returns the
/// calendar's zone.
fn check_pass(tx: &Transaction<'_>, pass: &SyncPass) -> Result<Option<String>, Error> {
    let (id, zone): (i64, Option<String>) = tx
        .query_row(
            "SELECT pass_id, time_zone FROM calendars WHERE cal = ?1",
            [pass.cal.0],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?
        .ok_or(Error::UnknownCalendar(pass.cal))?;
    if id != pass.id {
        return Err(Error::StalePass(pass.cal));
    }
    Ok(zone)
}

/// An event as the store keeps it: its `events` row, its JSON and its
/// guests.
#[derive(Default)]
struct EventRow<'a> {
    id: &'a str,
    status: &'a str,
    etag: Option<&'a str>,
    updated: Option<&'a str>,
    ical_uid: Option<&'a str>,
    summary: Option<&'a str>,
    kind: &'a str,
    start_utc: Option<i64>,
    end_utc: Option<i64>,
    start_zone: Option<&'a str>,
    end_zone: Option<&'a str>,
    start_date: Option<String>,
    end_date: Option<String>,
    recurrence: Option<String>,
    /// Set with `recurrence`, and only then.
    series_end_utc: Option<i64>,
    recurring_event_id: Option<&'a str>,
    original_start_utc: Option<i64>,
    original_start_date: Option<String>,
    parse_error: Option<String>,
    self_response: Option<&'a str>,
    edit: EditFacts,
    color_id: Option<&'a str>,
    event_type: Option<&'a str>,
    guests: &'a [Guest],
    raw: &'a str,
}

impl EventRow<'_> {
    fn replace(&self, tx: &Transaction<'_>, pass: &SyncPass) -> rusqlite::Result<()> {
        let mut stmt = tx.prepare_cached(
            "INSERT OR REPLACE INTO events (cal, id, status, etag, updated, ical_uid, summary,
                 kind, start_utc, end_utc, start_zone, end_zone, start_date, end_date,
                 recurrence, series_end_utc, recurring_event_id, original_start_utc,
                 original_start_date, parse_error, sync_generation, self_response,
                 organizer_self, guests_can_modify, guests, color_id, event_type, derived)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16,
                 ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28)",
        )?;
        stmt.execute(params![
            pass.cal.0,
            self.id,
            self.status,
            self.etag,
            self.updated,
            self.ical_uid,
            self.summary,
            self.kind,
            self.start_utc,
            self.end_utc,
            self.start_zone,
            self.end_zone,
            self.start_date,
            self.end_date,
            self.recurrence,
            self.series_end_utc,
            self.recurring_event_id,
            self.original_start_utc,
            self.original_start_date,
            self.parse_error,
            pass.generation,
            self.self_response,
            self.edit.organizer_self,
            self.edit.guests_can_modify,
            self.edit.guests,
            self.color_id,
            self.event_type,
            DERIVED,
        ])?;
        // The replaced row took its JSON and its guests with it.
        tx.prepare_cached("INSERT INTO event_json (cal, id, raw) VALUES (?1, ?2, ?3)")?
            .execute(params![pass.cal.0, self.id, self.raw])?;
        let mut guest = tx.prepare_cached(
            "INSERT INTO event_guests (cal, id, email, name) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for g in self.guests {
            guest.execute(params![pass.cal.0, self.id, g.email, g.name])?;
        }
        Ok(())
    }
}

fn original_start_columns(o: Option<OriginalStart>) -> (Option<i64>, Option<String>) {
    match o {
        Some(OriginalStart::Timed(t)) => (Some(t.as_second()), None),
        Some(OriginalStart::AllDay(d)) => (None, Some(d.to_string())),
        None => (None, None),
    }
}

/// The version of how calzero reads an event into its columns; a row
/// stored by another is read again from its JSON by the next pass that
/// lists it. Raise it when the reading changes.
const DERIVED: i64 = 1;

/// Whether the stored row of an event stays as it is against an incoming
/// version: the same version (same `etag`, and the row was read without
/// error), or an older one (`updated` before the stored row's). An older
/// version arrives when a page listed before the user's write is stored
/// after it; keeping the newer row keeps the write on screen, and the
/// next pass brings whatever Google has since. A full pass re-listing an
/// unchanged calendar so writes nothing, and the views need not re-read.
fn keeps_stored(
    tx: &Transaction<'_>,
    cal: CalendarKey,
    id: &str,
    etag: Option<&str>,
    updated: Option<&str>,
) -> rusqlite::Result<bool> {
    let stored: Option<(Option<String>, Option<String>, bool)> = tx
        .prepare_cached(
            "SELECT etag, updated,
                 parse_error IS NOT NULL OR derived != ?3
                     OR (kind = 'timed' AND start_zone IS NULL)
             FROM events WHERE cal = ?1 AND id = ?2",
        )?
        .query_row(params![cal.0, id, DERIVED], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    let Some((stored_etag, stored_updated, read_again)) = stored else {
        return Ok(false);
    };
    // A row this version reads otherwise, or one whose times hang on its
    // calendar's zone (which may have changed), is read again.
    if read_again {
        return Ok(false);
    }
    if etag.is_some() && etag == stored_etag.as_deref() {
        return Ok(true);
    }
    let instant = |s: Option<&str>| s.and_then(|s| s.parse::<Timestamp>().ok());
    Ok(matches!(
        (instant(stored_updated.as_deref()), instant(updated)),
        (Some(stored), Some(incoming)) if stored > incoming
    ))
}

fn apply_one(
    tx: &Transaction<'_>,
    pass: &SyncPass,
    zone: Option<&str>,
    raw: Value,
    report: &mut ApplyReport,
) -> Result<(), Error> {
    let raw_text = raw.to_string();
    let id_hint = raw.get("id").and_then(Value::as_str).map(str::to_owned);
    match Change::from_google(raw, zone) {
        Ok(Change::Upsert(e)) => {
            let mut row = EventRow {
                id: &e.id,
                status: e.status.as_str(),
                etag: e.etag.as_deref(),
                updated: e.updated.as_deref(),
                ical_uid: e.ical_uid.as_deref(),
                summary: e.summary.as_deref(),
                recurring_event_id: e.recurring_event_id.as_deref(),
                self_response: e.self_response.map(Response::as_str),
                edit: e.edit,
                color_id: e.color_id.as_deref(),
                event_type: e.event_type.as_deref(),
                guests: &e.guests,
                raw: &raw_text,
                ..EventRow::default()
            };
            match &e.time {
                EventTime::Timed {
                    start,
                    end,
                    start_zone,
                    end_zone,
                } => {
                    row.kind = "timed";
                    row.start_utc = Some(start.as_second());
                    row.end_utc = Some(end.as_second());
                    row.start_zone = start_zone.as_deref();
                    row.end_zone = end_zone.as_deref();
                }
                EventTime::AllDay { start, end } => {
                    row.kind = "all_day";
                    row.start_date = Some(start.to_string());
                    row.end_date = Some(end.to_string());
                }
            }
            if e.is_series_master() {
                row.recurrence = Some(Value::from(e.recurrence.clone()).to_string());
                let end = ended_by(&e.recurrence, &e.time);
                row.series_end_utc = Some(end.map_or(schema::ENDLESS, |t| t.as_second()));
            }
            (row.original_start_utc, row.original_start_date) =
                original_start_columns(e.original_start);
            if keeps_stored(tx, pass.cal, &e.id, row.etag, row.updated)? {
                // Still listed: a full pass must not sweep it.
                tx.prepare_cached(
                    "UPDATE events SET sync_generation = ?3 WHERE cal = ?1 AND id = ?2",
                )?
                .execute(params![pass.cal.0, e.id, pass.generation])?;
            } else {
                row.replace(tx, pass)?;
                report.upserted += 1;
            }
        }
        Ok(Change::Cancel(c)) => {
            // What the store already knows about the event: an incremental
            // sync may announce a cancellation with little more than the id.
            let known: Option<(Option<String>, Option<i64>, Option<String>)> = tx
                .query_row(
                    "SELECT recurring_event_id, original_start_utc, original_start_date
                     FROM events WHERE cal = ?1 AND id = ?2",
                    params![pass.cal.0, c.id],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()?;
            let (known_series, known_utc, known_date) = known.unwrap_or_default();
            match c.recurring_event_id.or(known_series) {
                // A deleted instance of a series: keep it as a tombstone so
                // the expansion leaves the instance out.
                Some(series) => {
                    let (mut utc, mut date) = original_start_columns(c.original_start);
                    if c.original_start.is_none() {
                        (utc, date) = (known_utc, known_date);
                    }
                    EventRow {
                        id: &c.id,
                        status: "cancelled",
                        kind: "none",
                        recurring_event_id: Some(&series),
                        original_start_utc: utc,
                        original_start_date: date,
                        raw: &raw_text,
                        ..EventRow::default()
                    }
                    .replace(tx, pass)?;
                    report.tombstoned += 1;
                }
                // A single event or a series' master: gone. A cancelled
                // master's exceptions are left as they are: each carries
                // its own status, and Google cancels the instances of a
                // deleted series one by one. Some stay confirmed (an
                // invitation to one instance of a series the organiser
                // since deleted), and Google keeps showing those. Deleting
                // them here would also depend on whether they came before
                // or after the master in the listing.
                None => {
                    report.deleted += tx.execute(
                        "DELETE FROM events WHERE cal = ?1 AND id = ?2",
                        params![pass.cal.0, c.id],
                    )?;
                    report.cancelled_roots.push(c.id);
                }
            }
        }
        Err(error) => {
            if let Some(id) = error.id.as_deref().or(id_hint.as_deref()) {
                // The link to its series stays, so an unreadable exception
                // still hides the instance it replaces.
                let (utc, date) = original_start_columns(error.original_start);
                EventRow {
                    id,
                    status: "invalid",
                    kind: "invalid",
                    recurring_event_id: error.recurring_event_id.as_deref(),
                    original_start_utc: utc,
                    original_start_date: date,
                    parse_error: Some(error.to_string()),
                    raw: &raw_text,
                    ..EventRow::default()
                }
                .replace(tx, pass)?;
            }
            report.rejected.push(error);
        }
    }
    Ok(())
}

const EVENT_COLUMNS: &str = "e.cal, e.id, e.status, e.etag, e.ical_uid, e.summary, e.kind, \
     e.start_utc, e.end_utc, e.start_zone, e.end_zone, e.start_date, e.end_date, \
     e.recurrence, e.recurring_event_id, e.original_start_utc, e.original_start_date, \
     c.time_zone, e.self_response, e.organizer_self, e.guests_can_modify, e.guests, \
     e.color_id";

fn read_event(r: &Row<'_>) -> rusqlite::Result<StoredEvent> {
    let status: String = r.get(2)?;
    let status = match status.as_str() {
        "confirmed" => Status::Confirmed,
        "tentative" => Status::Tentative,
        other => return Err(corrupt(2, format!("status `{other}` in a displayable row"))),
    };
    let kind: String = r.get(6)?;
    let time = match kind.as_str() {
        "timed" => EventTime::Timed {
            start: timestamp(r, 7)?,
            end: timestamp(r, 8)?,
            start_zone: r.get(9)?,
            end_zone: r.get(10)?,
        },
        "all_day" => EventTime::AllDay {
            start: date(r, 11)?,
            end: date(r, 12)?,
        },
        other => return Err(corrupt(6, format!("kind `{other}` in a displayable row"))),
    };
    let recurrence = match r.get::<_, Option<String>>(13)? {
        Some(text) => serde_json::from_str(&text).map_err(|e| corrupt(13, e.to_string()))?,
        None => Vec::new(),
    };
    Ok(StoredEvent {
        cal: CalendarKey(r.get(0)?),
        id: r.get(1)?,
        status,
        etag: r.get(3)?,
        ical_uid: r.get(4)?,
        summary: r.get(5)?,
        time,
        recurrence,
        recurring_event_id: r.get(14)?,
        original_start: original_start(r, 15, 16)?,
        calendar_zone: r.get(17)?,
        // An answer this version does not know reads as none.
        self_response: r
            .get::<_, Option<String>>(18)?
            .as_deref()
            .and_then(Response::parse),
        edit: EditFacts {
            organizer_self: r.get(19)?,
            guests_can_modify: r.get(20)?,
            guests: r.get(21)?,
        },
        color_id: r.get(22)?,
    })
}

const ENTRY_COLUMNS: &str = "c.cal, c.id, c.summary, c.summary_override, c.time_zone, \
     c.access_role, c.background_color, c.foreground_color, c.is_primary, c.hidden, \
     c.selected, c.etag, c.raw";

/// A calendar list entry from [`ENTRY_COLUMNS`].
fn read_entry(r: &Row<'_>) -> rusqlite::Result<(CalendarKey, CalendarEntry)> {
    let role: String = r.get(5)?;
    let entry = CalendarEntry {
        id: r.get(1)?,
        summary: r.get(2)?,
        summary_override: r.get(3)?,
        time_zone: r.get(4)?,
        access_role: AccessRole::parse(&role)
            .ok_or_else(|| corrupt(5, format!("access role `{role}`")))?,
        background_color: r.get(6)?,
        foreground_color: r.get(7)?,
        primary: r.get(8)?,
        hidden: r.get(9)?,
        selected: r.get(10)?,
        etag: r.get(11)?,
        raw: json(r, 12)?,
    };
    Ok((CalendarKey(r.get(0)?), entry))
}

/// An account's calendar list as Google last sent it, in Google's order.
fn calendar_list(
    conn: &Connection,
    account: &str,
) -> rusqlite::Result<Vec<(CalendarKey, CalendarEntry)>> {
    conn.prepare_cached(&format!(
        "SELECT {ENTRY_COLUMNS} FROM calendars c WHERE c.account = ?1 ORDER BY c.list_order, c.cal"
    ))?
    .query_map([account], read_entry)?
    .collect()
}

/// Fails with `UnknownCalendar` unless `cal` is in the store.
fn known_calendar(conn: &Connection, cal: CalendarKey) -> Result<(), Error> {
    conn.query_row(
        "SELECT 1 FROM calendars WHERE cal = ?1",
        [cal.0],
        |_| Ok(()),
    )
    .optional()?
    .ok_or(Error::UnknownCalendar(cal))
}

fn corrupt(col: usize, msg: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(col, Type::Text, msg.into())
}

fn timestamp(r: &Row<'_>, col: usize) -> rusqlite::Result<Timestamp> {
    let secs: i64 = r.get(col)?;
    Timestamp::from_second(secs).map_err(|e| corrupt(col, e.to_string()))
}

fn date(r: &Row<'_>, col: usize) -> rusqlite::Result<Date> {
    let text: String = r.get(col)?;
    text.parse()
        .map_err(|_| corrupt(col, format!("date `{text}`")))
}

fn json(r: &Row<'_>, col: usize) -> rusqlite::Result<Value> {
    let text: String = r.get(col)?;
    serde_json::from_str(&text).map_err(|e| corrupt(col, e.to_string()))
}

fn original_start(r: &Row<'_>, utc: usize, day: usize) -> rusqlite::Result<Option<OriginalStart>> {
    if r.get::<_, Option<i64>>(utc)?.is_some() {
        return Ok(Some(OriginalStart::Timed(timestamp(r, utc)?)));
    }
    if r.get::<_, Option<String>>(day)?.is_some() {
        return Ok(Some(OriginalStart::AllDay(date(r, day)?)));
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
