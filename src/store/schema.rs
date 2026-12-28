//! The store's schema and its migrations.
//!
//! The schema version is SQLite's `PRAGMA user_version`. `MIGRATIONS[i]`
//! takes a database from version `i` to `i + 1`; a new database runs all of
//! them. Each migration runs in its own transaction together with the
//! version bump, so a crash leaves the database at the old or the new
//! version, never between.
//!
//! Rules for changing it:
//!
//! - Never edit a migration that has shipped; append a new one.
//! - A migration may only derive data from what is stored (the `raw` JSON
//!   keeps everything Google sent, so new typed columns can be filled from
//!   it); it never needs the network. One that reads the JSON as the sync
//!   does ([`Migration::Code`]) uses the sync's own reading, and SQL of its
//!   own for the tables as they are at its version.
//! - A database written by a newer calzero (higher version) is refused,
//!   never downgraded.

use jiff::Timestamp;
use rusqlite::{Row, Transaction, params};
use serde_json::Value;

use crate::event::{EventTime, event_type, guests};
use crate::series::ended_by;

/// Version 1: accounts, their calendar lists with the per-calendar sync
/// state, and events.
///
/// `events.kind` says which time columns are set:
/// - `timed`: `start_utc`/`end_utc` (Unix seconds), `start_zone`/`end_zone`
///   (IANA, NULL = the calendar's zone);
/// - `all_day`: `start_date`/`end_date` (`YYYY-MM-DD`, end exclusive);
/// - `none`: a cancelled exception (tombstone) Google sent without times;
/// - `invalid`: an event this version could not parse, kept for a later
///   version (`raw` only; `parse_error` says why).
///
/// `sync_generation` implements mark-and-sweep for full syncs: a full pass
/// bumps the calendar's generation, stamps every row it receives, and at
/// its end deletes the rows still carrying an older generation.
///
/// `cal` is `AUTOINCREMENT` so the key of a forgotten calendar is never
/// handed to another one: a key held elsewhere (a running sync pass, the
/// UI, a pending delete) can never come to mean a different calendar.
///
/// `pass_id` and `pass_lease_utc` make sync passes exclusive per calendar:
/// every pass bumps `pass_id` (older passes become stale and can no longer
/// write), and the lease (Unix seconds, NULL = no pass running) keeps a
/// second pass from starting while one is alive.
const V1: &str = r#"
CREATE TABLE accounts (
    email     TEXT PRIMARY KEY NOT NULL,
    added_utc INTEGER NOT NULL
) STRICT;

CREATE TABLE calendars (
    cal              INTEGER PRIMARY KEY AUTOINCREMENT,
    account          TEXT NOT NULL REFERENCES accounts(email) ON DELETE CASCADE,
    id               TEXT NOT NULL,
    summary          TEXT NOT NULL,
    summary_override TEXT,
    time_zone        TEXT,
    access_role      TEXT NOT NULL,
    background_color TEXT,
    foreground_color TEXT,
    is_primary       INTEGER NOT NULL CHECK (is_primary IN (0, 1)),
    hidden           INTEGER NOT NULL CHECK (hidden IN (0, 1)),
    selected         INTEGER NOT NULL CHECK (selected IN (0, 1)),
    etag             TEXT,
    raw              TEXT NOT NULL,
    list_order       INTEGER NOT NULL,
    sync_token       TEXT,
    sync_generation  INTEGER NOT NULL DEFAULT 0,
    pass_id          INTEGER NOT NULL DEFAULT 0,
    pass_lease_utc   INTEGER,
    UNIQUE (account, id)
) STRICT;

CREATE TABLE events (
    cal                 INTEGER NOT NULL REFERENCES calendars(cal) ON DELETE CASCADE,
    id                  TEXT NOT NULL,
    status              TEXT NOT NULL
                        CHECK (status IN ('confirmed', 'tentative', 'cancelled', 'invalid')),
    etag                TEXT,
    updated             TEXT,
    ical_uid            TEXT,
    summary             TEXT,
    kind                TEXT NOT NULL CHECK (kind IN ('timed', 'all_day', 'none', 'invalid')),
    start_utc           INTEGER,
    end_utc             INTEGER,
    start_zone          TEXT,
    end_zone            TEXT,
    start_date          TEXT,
    end_date            TEXT,
    recurrence          TEXT,
    recurring_event_id  TEXT,
    original_start_utc  INTEGER,
    original_start_date TEXT,
    parse_error         TEXT,
    raw                 TEXT NOT NULL,
    sync_generation     INTEGER NOT NULL,
    PRIMARY KEY (cal, id),
    CHECK (kind != 'timed'
           OR (start_utc IS NOT NULL AND end_utc IS NOT NULL AND end_utc >= start_utc)),
    CHECK (kind != 'all_day'
           OR (start_date IS NOT NULL AND end_date IS NOT NULL AND end_date >= start_date)),
    CHECK ((kind = 'invalid') = (status = 'invalid')),
    CHECK (kind != 'none' OR status = 'cancelled')
) STRICT, WITHOUT ROWID;

CREATE INDEX events_timed ON events (start_utc) WHERE kind = 'timed';
CREATE INDEX events_all_day ON events (start_date) WHERE kind = 'all_day';
CREATE INDEX events_series ON events (cal, recurring_event_id)
    WHERE recurring_event_id IS NOT NULL;
CREATE INDEX events_masters ON events (cal) WHERE recurrence IS NOT NULL;
CREATE INDEX events_ical_uid ON events (ical_uid);
"#;

/// Version 2: the app's own preferences (hour height, all-day lane, …),
/// one text value per key. Values are the app's to parse; an unknown or
/// unreadable value means the default.
const V2: &str = r#"
CREATE TABLE settings (
    key   TEXT PRIMARY KEY NOT NULL,
    value TEXT NOT NULL
) STRICT, WITHOUT ROWID;
"#;

/// Version 3: the account's own answer to each event (`self_response`,
/// derived from the stored `raw` of the events already there), and the
/// app's own view of each calendar (`calendar_prefs`): shown or hidden
/// (NULL = as Google's grid), a colour override, a position in the list,
/// and the one calendar new events go to. These never reach Google.
const V3: &str = r#"
ALTER TABLE events ADD COLUMN self_response TEXT
    CHECK (self_response IN ('needsAction', 'declined', 'tentative', 'accepted'));

-- Fields are read through the whole (valid) document by path, never from
-- an element on its own: an element that is a bare string would make
-- json_extract on it fail with "malformed JSON" and stop the migration.
UPDATE events SET self_response = (
    SELECT json_extract(events.raw, a.fullkey || '.responseStatus')
    FROM json_each(events.raw, '$.attendees') AS a
    WHERE json_type(events.raw, '$.attendees') = 'array'
      AND a.type = 'object'
      AND json_extract(events.raw, a.fullkey || '.self') = 1
      AND json_extract(events.raw, a.fullkey || '.responseStatus')
          IN ('needsAction', 'declined', 'tentative', 'accepted')
    LIMIT 1
)
WHERE kind IN ('timed', 'all_day') AND json_valid(raw);

CREATE TABLE calendar_prefs (
    cal        INTEGER PRIMARY KEY REFERENCES calendars(cal) ON DELETE CASCADE,
    shown      INTEGER CHECK (shown IN (0, 1)),
    color      TEXT,
    position   INTEGER,
    is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1))
) STRICT;

CREATE UNIQUE INDEX calendar_prefs_one_default ON calendar_prefs (is_default)
    WHERE is_default = 1;
"#;

/// Version 4: what an edit needs to know of each event (see
/// `crate::event::EditFacts`): whether the copy is the organiser's,
/// whether guests may change it, and how many other people are invited;
/// and the event's own colour (`colorId`). Derived from the stored `raw`
/// of the events already there, as V3 did.
const V4: &str = r#"
ALTER TABLE events ADD COLUMN organizer_self INTEGER NOT NULL DEFAULT 0
    CHECK (organizer_self IN (0, 1));
ALTER TABLE events ADD COLUMN guests_can_modify INTEGER NOT NULL DEFAULT 0
    CHECK (guests_can_modify IN (0, 1));
ALTER TABLE events ADD COLUMN guests INTEGER NOT NULL DEFAULT 0 CHECK (guests >= 0);
ALTER TABLE events ADD COLUMN color_id TEXT;
-- Which version of calzero's reading made the derived columns (0: one
-- before this column); a row from an older one is read again.
ALTER TABLE events ADD COLUMN derived INTEGER NOT NULL DEFAULT 0;

UPDATE events SET
    organizer_self = coalesce(json_extract(raw, '$.organizer.self') IS 1, 0),
    guests_can_modify = coalesce(json_extract(raw, '$.guestsCanModify') IS 1, 0),
    color_id = CASE WHEN json_type(raw, '$.colorId') = 'text'
        AND json_extract(raw, '$.colorId') != '' THEN json_extract(raw, '$.colorId') END,
    guests = (
        SELECT count(*)
        FROM json_each(events.raw, '$.attendees') AS a
        WHERE json_type(events.raw, '$.attendees') = 'array'
          AND NOT (a.type = 'object'
                   AND (json_extract(events.raw, a.fullkey || '.self') IS 1
                        OR json_extract(events.raw, a.fullkey || '.resource') IS 1))
    )
WHERE kind IN ('timed', 'all_day') AND json_valid(raw);
"#;

/// Version 5: events by their end, so a view's range reads only the
/// events that end after it starts (`Store::events_between`), not every
/// event that ever started before it ends (the whole history, measured
/// 2026-11-18: 30 ms of a 60 ms load on a store of 9,400 events); and
/// series exceptions by the start they replace.
const V5: &str = r#"
CREATE INDEX events_timed_end ON events (end_utc) WHERE kind = 'timed';
CREATE INDEX events_all_day_end ON events (end_date) WHERE kind = 'all_day';
-- Exceptions by the instant or date of the instance they replace, so a
-- view reads only the ones near its range (`Store::exceptions_between`).
CREATE INDEX events_exception_utc ON events (original_start_utc)
    WHERE recurring_event_id IS NOT NULL AND original_start_utc IS NOT NULL;
CREATE INDEX events_exception_date ON events (original_start_date)
    WHERE recurring_event_id IS NOT NULL AND original_start_date IS NOT NULL;
"#;

/// Version 6: the client each account last signed in with (`google` or
/// `workspace`, `auth::ClientKind::as_str`) and its Workspace domain: a
/// refresh token refreshes only with the client that got it, whatever the
/// build's Workspace says about the e-mail's domain. `NULL` for accounts
/// signed in before; their e-mail domain decides until they sign in again.
const V6: &str = r#"
ALTER TABLE accounts ADD COLUMN client TEXT CHECK (client IN ('google', 'workspace'));
ALTER TABLE accounts ADD COLUMN hosted_domain TEXT;
"#;

/// Version 7: a view reads a tenth of what it did (measured 2026-12-28 on
/// a store of 10,800 events: the masters of all series took 5.7 MB of
/// reads, a check of the reminders 11.5 MB).
///
/// - The JSON is in a table of its own (`event_json`). In the middle of an
///   event's row it made the rows so long that SQLite kept most of each
///   outside the table's own pages, and reading any column behind it walked
///   through all of it. An ordinary table, not `WITHOUT ROWID`: that one
///   keeps long rows badly (39 MB against 27 MB).
/// - `series_end_utc`: an instant a series has ended by
///   ([`crate::series::ended_by`]), [`ENDLESS`] when none is known; set for
///   masters alone. A view reads only the series that reach it.
/// - `event_type`: Google's `eventType`, with an index of the out of
///   offices.
/// - `event_guests`: the other people invited ([`crate::event::guests`]),
///   for the guest field's suggestions.
/// - The indexes no query used are gone (`events_timed`, `events_all_day`,
///   `events_masters`, `events_ical_uid`).
///
/// An event's JSON and guests go with its row (`ON DELETE CASCADE`, also
/// when `INSERT OR REPLACE` replaces it).
const V7_TABLES: &str = r#"
DROP INDEX events_timed;
DROP INDEX events_all_day;
DROP INDEX events_series;
DROP INDEX events_masters;
DROP INDEX events_ical_uid;
DROP INDEX events_timed_end;
DROP INDEX events_all_day_end;
DROP INDEX events_exception_utc;
DROP INDEX events_exception_date;
ALTER TABLE events RENAME TO events_v6;

CREATE TABLE events (
    cal                 INTEGER NOT NULL REFERENCES calendars(cal) ON DELETE CASCADE,
    id                  TEXT NOT NULL,
    status              TEXT NOT NULL
                        CHECK (status IN ('confirmed', 'tentative', 'cancelled', 'invalid')),
    etag                TEXT,
    updated             TEXT,
    ical_uid            TEXT,
    summary             TEXT,
    kind                TEXT NOT NULL CHECK (kind IN ('timed', 'all_day', 'none', 'invalid')),
    start_utc           INTEGER,
    end_utc             INTEGER,
    start_zone          TEXT,
    end_zone            TEXT,
    start_date          TEXT,
    end_date            TEXT,
    recurrence          TEXT,
    series_end_utc      INTEGER,
    recurring_event_id  TEXT,
    original_start_utc  INTEGER,
    original_start_date TEXT,
    self_response       TEXT
                        CHECK (self_response IN ('needsAction', 'declined', 'tentative', 'accepted')),
    organizer_self      INTEGER NOT NULL DEFAULT 0 CHECK (organizer_self IN (0, 1)),
    guests_can_modify   INTEGER NOT NULL DEFAULT 0 CHECK (guests_can_modify IN (0, 1)),
    guests              INTEGER NOT NULL DEFAULT 0 CHECK (guests >= 0),
    color_id            TEXT,
    event_type          TEXT,
    parse_error         TEXT,
    derived             INTEGER NOT NULL DEFAULT 0,
    sync_generation     INTEGER NOT NULL,
    PRIMARY KEY (cal, id),
    CHECK (kind != 'timed'
           OR (start_utc IS NOT NULL AND end_utc IS NOT NULL AND end_utc >= start_utc)),
    CHECK (kind != 'all_day'
           OR (start_date IS NOT NULL AND end_date IS NOT NULL AND end_date >= start_date)),
    CHECK ((kind = 'invalid') = (status = 'invalid')),
    CHECK (kind != 'none' OR status = 'cancelled'),
    CHECK ((recurrence IS NULL) = (series_end_utc IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TABLE event_json (
    cal INTEGER NOT NULL,
    id  TEXT NOT NULL,
    raw TEXT NOT NULL,
    PRIMARY KEY (cal, id),
    FOREIGN KEY (cal, id) REFERENCES events (cal, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE event_guests (
    cal   INTEGER NOT NULL,
    id    TEXT NOT NULL,
    email TEXT NOT NULL,
    name  TEXT,
    PRIMARY KEY (cal, id, email),
    FOREIGN KEY (cal, id) REFERENCES events (cal, id) ON DELETE CASCADE
) STRICT, WITHOUT ROWID;
"#;

/// The end of a series that has none (or none calzero can tell).
pub(super) const ENDLESS: i64 = i64::MAX;

const V7_INDEXES: &str = r#"
DROP TABLE events_v6;

CREATE INDEX events_timed_end ON events (end_utc) WHERE kind = 'timed';
CREATE INDEX events_all_day_end ON events (end_date) WHERE kind = 'all_day';
CREATE INDEX events_series ON events (cal, recurring_event_id)
    WHERE recurring_event_id IS NOT NULL;
CREATE INDEX events_series_end ON events (series_end_utc) WHERE recurrence IS NOT NULL;
CREATE INDEX events_exception_utc ON events (original_start_utc)
    WHERE recurring_event_id IS NOT NULL AND original_start_utc IS NOT NULL;
CREATE INDEX events_exception_date ON events (original_start_date)
    WHERE recurring_event_id IS NOT NULL AND original_start_date IS NOT NULL;
CREATE INDEX events_away ON events (cal, end_utc) WHERE event_type = 'outOfOffice';
"#;

/// Moves every event to version 7's tables, with what they add read from
/// its JSON.
fn v7(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    tx.execute_batch(V7_TABLES)?;
    {
        let mut old = tx.prepare(
            "SELECT cal, id, kind, start_utc, end_utc, start_zone, start_date, end_date,
                 recurrence, raw FROM events_v6",
        )?;
        let mut event = tx.prepare(
            "INSERT INTO events (cal, id, status, etag, updated, ical_uid, summary, kind,
                 start_utc, end_utc, start_zone, end_zone, start_date, end_date, recurrence,
                 series_end_utc, recurring_event_id, original_start_utc, original_start_date,
                 self_response, organizer_self, guests_can_modify, guests, color_id,
                 event_type, parse_error, derived, sync_generation)
             SELECT cal, id, status, etag, updated, ical_uid, summary, kind,
                 start_utc, end_utc, start_zone, end_zone, start_date, end_date, recurrence,
                 ?3, recurring_event_id, original_start_utc, original_start_date,
                 self_response, organizer_self, guests_can_modify, guests, color_id,
                 ?4, parse_error, derived, sync_generation
             FROM events_v6 WHERE cal = ?1 AND id = ?2",
        )?;
        let mut json = tx.prepare("INSERT INTO event_json (cal, id, raw) VALUES (?1, ?2, ?3)")?;
        let mut guest =
            tx.prepare("INSERT INTO event_guests (cal, id, email, name) VALUES (?1, ?2, ?3, ?4)")?;
        let mut rows = old.query([])?;
        while let Some(r) = rows.next()? {
            let (cal, id, raw): (i64, String, String) = (r.get(0)?, r.get(1)?, r.get(9)?);
            let kind: String = r.get(2)?;
            // A deleted instance and an unreadable event have neither.
            let read: Value = match kind.as_str() {
                "timed" | "all_day" => serde_json::from_str(&raw).unwrap_or_default(),
                _ => Value::Null,
            };
            let recurrence: Option<String> = r.get(8)?;
            let end = match recurrence {
                Some(lines) => Some(v7_series_end(r, &kind, &lines)?.unwrap_or(ENDLESS)),
                None => None,
            };
            event.execute(params![cal, id, end, event_type(&read)])?;
            json.execute(params![cal, id, raw])?;
            for g in guests(&read) {
                guest.execute(params![cal, id, g.email, g.name])?;
            }
        }
    }
    tx.execute_batch(V7_INDEXES)
}

/// The end of the series in row `r` of [`v7`]'s query; `None` when it has
/// none, or does not read.
fn v7_series_end(r: &Row<'_>, kind: &str, lines: &str) -> rusqlite::Result<Option<i64>> {
    let Ok(lines) = serde_json::from_str::<Vec<String>>(lines) else {
        return Ok(None);
    };
    let time = if kind == "timed" {
        let at = |col| -> rusqlite::Result<_> { Ok(Timestamp::from_second(r.get(col)?).ok()) };
        let (Some(start), Some(end)) = (at(3)?, at(4)?) else {
            return Ok(None);
        };
        EventTime::Timed {
            start,
            end,
            start_zone: r.get(5)?,
            end_zone: None,
        }
    } else {
        let day = |col| -> rusqlite::Result<_> { Ok(r.get::<_, String>(col)?.parse().ok()) };
        let (Some(start), Some(end)) = (day(6)?, day(7)?) else {
            return Ok(None);
        };
        EventTime::AllDay { start, end }
    };
    Ok(ended_by(&lines, &time).map(|t| t.as_second()))
}

/// One step from a schema version to the next.
pub(super) enum Migration {
    Sql(&'static str),
    Code(fn(&Transaction<'_>) -> rusqlite::Result<()>),
}

impl Migration {
    /// Runs it, in the transaction that also sets the new version.
    pub fn run(&self, tx: &Transaction<'_>) -> rusqlite::Result<()> {
        match self {
            Migration::Sql(sql) => tx.execute_batch(sql),
            Migration::Code(code) => code(tx),
        }
    }
}

pub(super) const MIGRATIONS: &[Migration] = &[
    Migration::Sql(V1),
    Migration::Sql(V2),
    Migration::Sql(V3),
    Migration::Sql(V4),
    Migration::Sql(V5),
    Migration::Sql(V6),
    Migration::Code(v7),
];

/// The version a database has after every migration ran.
pub const LATEST: u32 = MIGRATIONS.len() as u32;
