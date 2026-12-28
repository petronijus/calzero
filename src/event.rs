//! Google Calendar events as the store keeps them.
//!
//! [`Change::from_google`] turns one item of an `events.list` response into
//! either an event to keep or a cancellation. Only what the views, the
//! recurrence expansion and the sync need is parsed into typed fields; the
//! full JSON object travels along (`raw`) so nothing Google sends is lost
//! and a later version can derive more from rows already stored.
//!
//! Times follow the hard rules in AGENTS.md:
//!
//! - a timed event is two UTC instants plus the IANA zone of each end
//!   (`None` = the event has no `timeZone`, the calendar's zone applies);
//! - an all-day event is two civil dates, the end exclusive, never
//!   converted to instants (a holiday on 24 December is that date wherever
//!   the viewer is).

use std::collections::BTreeMap;
use std::fmt;

use jiff::Timestamp;
use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use serde::Deserialize;
use serde_json::Value;

/// When an event happens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventTime {
    Timed {
        start: Timestamp,
        end: Timestamp,
        /// The event's own zone for its start (`start.timeZone`); `None`
        /// means the calendar's zone.
        start_zone: Option<String>,
        /// The zone of its end; differs from the start's for flights.
        end_zone: Option<String>,
    },
    AllDay {
        start: Date,
        /// Exclusive: a one-day event on 24 December ends on 25 December.
        end: Date,
    },
}

/// The start of the instance an exception replaces (`originalStartTime`),
/// which together with the series' `iCalUID` identifies the instance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OriginalStart {
    Timed(Timestamp),
    AllDay(Date),
}

/// `status` of an event that is not cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Confirmed,
    Tentative,
}

impl Status {
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Confirmed => "confirmed",
            Status::Tentative => "tentative",
        }
    }
}

/// How the account answered an invitation (`attendees[].responseStatus`
/// of the attendee with `self: true`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Response {
    NeedsAction,
    Declined,
    Tentative,
    Accepted,
}

impl Response {
    pub fn as_str(self) -> &'static str {
        match self {
            Response::NeedsAction => "needsAction",
            Response::Declined => "declined",
            Response::Tentative => "tentative",
            Response::Accepted => "accepted",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "needsAction" => Response::NeedsAction,
            "declined" => Response::Declined,
            "tentative" => Response::Tentative,
            "accepted" => Response::Accepted,
            _ => return None,
        })
    }
}

/// An event that is not cancelled: a single event, a recurring series'
/// master (`recurrence` is not empty) or an exception to a series
/// (`recurring_event_id` is set).
#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub id: String,
    pub status: Status,
    pub etag: Option<String>,
    /// `updated`, as Google sent it (RFC 3339).
    pub updated: Option<String>,
    pub ical_uid: Option<String>,
    pub summary: Option<String>,
    pub time: EventTime,
    /// `RRULE`, `RDATE` and `EXDATE` lines of a series' master.
    pub recurrence: Vec<String>,
    /// The master's id, for an exception.
    pub recurring_event_id: Option<String>,
    pub original_start: Option<OriginalStart>,
    /// The account's own answer, when it is among the attendees. An
    /// answer this version does not know reads as none.
    pub self_response: Option<Response>,
    /// Who may change it and who hears of a change.
    pub edit: EditFacts,
    /// Its own colour (`colorId`, 1 to 11), over its calendar's.
    pub color_id: Option<String>,
    /// Google's `eventType` (`outOfOffice`, `focusTime`, …).
    pub event_type: Option<String>,
    /// The other people invited (see [`guests`]).
    pub guests: Vec<Guest>,
    /// The whole JSON object from the API.
    pub raw: Value,
}

/// Someone invited to an event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guest {
    /// Lower case.
    pub email: String,
    pub name: Option<String>,
}

/// The people invited to an event besides the calendar itself and rooms,
/// each once, by e-mail; one Google names no e-mail of is left out. Read
/// leniently from the event's JSON, as [`EditFacts::of`] counts them.
pub fn guests(raw: &Value) -> Vec<Guest> {
    let list = raw.get("attendees").and_then(Value::as_array);
    let mut out: BTreeMap<String, Option<String>> = BTreeMap::new();
    for a in list.into_iter().flatten().filter(|a| is_guest(a)) {
        let text = |key| a.get(key).and_then(Value::as_str);
        if let Some(email) = text("email") {
            let name = out.entry(email.to_ascii_lowercase()).or_default();
            if name.is_none() {
                *name = text("displayName").map(str::to_owned);
            }
        }
    }
    out.into_iter()
        .map(|(email, name)| Guest { email, name })
        .collect()
}

/// Whether an attendee is another person: not the calendar itself, not a
/// room.
fn is_guest(attendee: &Value) -> bool {
    !flag(attendee.get("self")) && !flag(attendee.get("resource"))
}

fn flag(v: Option<&Value>) -> bool {
    v.and_then(Value::as_bool) == Some(true)
}

/// Google's `eventType` of an event, from its JSON.
pub fn event_type(raw: &Value) -> Option<&str> {
    raw.get("eventType").and_then(Value::as_str)
}

/// What an edit of an event needs to know about it: whether this copy is
/// the organiser's (`organizer.self`) or lets guests change it
/// (`guestsCanModify`), and how many other people are invited (which
/// decides whether "send an update?" is asked).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct EditFacts {
    pub organizer_self: bool,
    pub guests_can_modify: bool,
    /// Attendees other than the calendar itself and resources (rooms).
    pub guests: u32,
}

impl EditFacts {
    /// Read leniently from an event's JSON: an odd value reads as absent.
    pub fn of(raw: &Value) -> Self {
        let guests = raw
            .get("attendees")
            .and_then(Value::as_array)
            .map_or(0, |list| list.iter().filter(|a| is_guest(a)).count());
        Self {
            organizer_self: flag(raw.get("organizer").and_then(|o| o.get("self"))),
            guests_can_modify: flag(raw.get("guestsCanModify")),
            guests: u32::try_from(guests).unwrap_or(u32::MAX),
        }
    }

    /// Whether a change of its time or details made through this copy
    /// reaches the event (and not just this copy): only the organiser's.
    /// A guest's copy, even with `guestsCanModify`, keeps a change to
    /// itself through the API: the organiser's event and the other guests
    /// never see it (checked live, 2026-11-16).
    pub fn changes_reach_everyone(&self) -> bool {
        self.organizer_self
    }
}

impl Event {
    pub fn is_series_master(&self) -> bool {
        !self.recurrence.is_empty()
    }
}

/// A cancelled event. For a single event or a series' master this removes
/// it; for an exception it is a *tombstone*: the instance at
/// `original_start` was deleted from the series and must stay hidden when
/// the series is expanded, so it is kept, not dropped.
#[derive(Debug, Clone, PartialEq)]
pub struct Cancellation {
    pub id: String,
    pub recurring_event_id: Option<String>,
    pub original_start: Option<OriginalStart>,
    pub raw: Value,
}

/// One item of an `events.list` page.
#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    Upsert(Box<Event>),
    Cancel(Cancellation),
}

impl Change {
    /// Parses one event resource. `calendar_zone` resolves a `dateTime`
    /// without an offset when the event has no `timeZone` either.
    pub fn from_google(raw: Value, calendar_zone: Option<&str>) -> Result<Self, ParseError> {
        let wire = Wire::deserialize(&raw).map_err(|e| ParseError {
            id: raw.get("id").and_then(Value::as_str).map(str::to_owned),
            recurring_event_id: None,
            original_start: None,
            reason: Reason::Shape(shape_error(&e)),
        })?;
        let original_start = wire
            .original_start_time
            .as_ref()
            .map(|t| t.original_start(calendar_zone));
        let readable_original_start = original_start.clone().and_then(Result::ok);
        // Whatever links the event to its series is kept even when the
        // event is rejected, so an unreadable exception still hides the
        // instance it replaces.
        let fail = |reason| ParseError {
            id: Some(wire.id.clone()),
            recurring_event_id: wire.recurring_event_id.clone(),
            original_start: readable_original_start,
            reason,
        };

        if wire.status.as_deref() == Some("cancelled") {
            // A cancellation needs no times; an unreadable original start
            // leaves the store to use what it already knows.
            return Ok(Change::Cancel(Cancellation {
                original_start: readable_original_start,
                id: wire.id,
                recurring_event_id: wire.recurring_event_id,
                raw,
            }));
        }
        let original_start = original_start.transpose().map_err(fail)?;
        let status = match wire.status.as_deref() {
            None | Some("confirmed") => Status::Confirmed,
            Some("tentative") => Status::Tentative,
            Some(other) => return Err(fail(Reason::Status(other.to_owned()))),
        };
        let start = wire
            .start
            .as_ref()
            .ok_or_else(|| fail(Reason::Missing("start")))?;
        let end = wire
            .end
            .as_ref()
            .ok_or_else(|| fail(Reason::Missing("end")))?;
        let time = event_time(start, end, calendar_zone).map_err(fail)?;

        Ok(Change::Upsert(Box::new(Event {
            id: wire.id,
            status,
            etag: wire.etag,
            updated: wire.updated,
            ical_uid: wire.ical_uid,
            summary: wire.summary,
            time,
            recurrence: wire.recurrence.unwrap_or_default(),
            recurring_event_id: wire.recurring_event_id,
            original_start,
            self_response: self_response(&raw),
            edit: EditFacts::of(&raw),
            color_id: raw
                .get("colorId")
                .and_then(Value::as_str)
                .filter(|c| !c.is_empty())
                .map(str::to_owned),
            event_type: event_type(&raw).map(str::to_owned),
            guests: guests(&raw),
            raw,
        })))
    }

    pub fn id(&self) -> &str {
        match self {
            Change::Upsert(e) => &e.id,
            Change::Cancel(c) => &c.id,
        }
    }
}

/// Why an event could not be parsed. The store keeps such an event's JSON
/// anyway (see `store::ApplyReport::rejected`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// The event's id, when the object had one.
    pub id: Option<String>,
    /// The series the event belongs to, when that much could be read.
    pub recurring_event_id: Option<String>,
    /// The instance it replaces, when that much could be read.
    pub original_start: Option<OriginalStart>,
    pub reason: Reason,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reason {
    /// Not an event object (no `id`, wrong JSON types).
    Shape(String),
    Missing(&'static str),
    /// A `status` this version does not know.
    Status(String),
    /// `start` and `end` disagree on being all-day, or neither form is set.
    Kind,
    BadDate(String),
    BadDateTime(String),
    /// A `dateTime` without an offset and no zone to resolve it in.
    NoZone(String),
    UnknownZone(String),
    /// The end lies before the start.
    EndBeforeStart,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.id {
            Some(id) => write!(f, "event {id}: ")?,
            None => f.write_str("event without id: ")?,
        }
        match &self.reason {
            Reason::Shape(e) => write!(f, "unexpected shape: {e}"),
            Reason::Missing(field) => write!(f, "missing `{field}`"),
            Reason::Status(s) => write!(f, "unknown status `{s}`"),
            Reason::Kind => f.write_str("start and end mix all-day and timed forms"),
            Reason::BadDate(s) => write!(f, "invalid date `{s}`"),
            Reason::BadDateTime(s) => write!(f, "invalid dateTime `{s}`"),
            Reason::NoZone(s) => write!(f, "dateTime `{s}` has no offset and no time zone"),
            Reason::UnknownZone(z) => write!(f, "unknown time zone `{z}`"),
            Reason::EndBeforeStart => f.write_str("end before start"),
        }
    }
}

impl std::error::Error for ParseError {}

/// serde's message for a resource of the wrong shape, with every quoted
/// value cut out: `invalid type: string "Dentist", expected a map` keeps
/// its meaning without the event's text, which must not reach logs. Field
/// names stay (serde puts them in backticks).
pub(crate) fn shape_error(e: &serde_json::Error) -> String {
    let message = e.to_string();
    let mut out = String::with_capacity(message.len());
    let mut chars = message.chars();
    while let Some(c) = chars.next() {
        out.push(c);
        if c == '"' {
            // Skip to the closing quote; serde escapes quotes inside.
            while let Some(c) = chars.next() {
                match c {
                    '\\' => {
                        chars.next();
                    }
                    '"' => break,
                    _ => {}
                }
            }
            out.push_str("…\"");
        }
    }
    out
}

/// The first civil day (inclusive) and the last (exclusive) that overlap
/// `[from, to)` in `zone`: the bounds all-day events are matched against
/// (an all-day event is its civil dates wherever the viewer is).
pub fn day_bounds(from: Timestamp, to: Timestamp, zone: &TimeZone) -> (Date, Date) {
    let first = from.to_zoned(zone.clone()).date();
    let to_zoned = to.to_zoned(zone.clone());
    let end = match to_zoned.start_of_day() {
        // `to` is exactly the start of its day: that day is not covered.
        Ok(start) if start.timestamp() == to => to_zoned.date(),
        _ => to_zoned.date().tomorrow().unwrap_or(to_zoned.date()),
    };
    (first, end.max(first))
}

/// The fields this module reads; everything else stays in `raw`.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    id: String,
    status: Option<String>,
    etag: Option<String>,
    updated: Option<String>,
    #[serde(rename = "iCalUID")]
    ical_uid: Option<String>,
    summary: Option<String>,
    start: Option<WireTime>,
    end: Option<WireTime>,
    recurrence: Option<Vec<String>>,
    recurring_event_id: Option<String>,
    original_start_time: Option<WireTime>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireTime {
    date: Option<String>,
    date_time: Option<String>,
    time_zone: Option<String>,
}

enum Point {
    Instant(Timestamp, Option<String>),
    Day(Date),
}

impl WireTime {
    fn point(&self, calendar_zone: Option<&str>) -> Result<Point, Reason> {
        match (&self.date_time, &self.date) {
            (Some(dt), _) => {
                let zone = self.time_zone.as_deref().filter(|z| !z.is_empty());
                Ok(Point::Instant(
                    instant(dt, zone.or(calendar_zone))?,
                    zone.map(str::to_owned),
                ))
            }
            (None, Some(d)) => Ok(Point::Day(
                d.parse::<Date>().map_err(|_| Reason::BadDate(d.clone()))?,
            )),
            (None, None) => Err(Reason::Kind),
        }
    }

    fn original_start(&self, calendar_zone: Option<&str>) -> Result<OriginalStart, Reason> {
        Ok(match self.point(calendar_zone)? {
            Point::Instant(t, _) => OriginalStart::Timed(t),
            Point::Day(d) => OriginalStart::AllDay(d),
        })
    }
}

/// The account's own answer: `responseStatus` of the attendee with
/// `self: true`. Read leniently, since it only decides how an event looks:
/// an odd `attendees` value never rejects the event.
fn self_response(raw: &Value) -> Option<Response> {
    raw.get("attendees")?
        .as_array()?
        .iter()
        .find(|a| a.get("self").and_then(Value::as_bool) == Some(true))?
        .get("responseStatus")?
        .as_str()
        .and_then(Response::parse)
}

/// An RFC 3339 `dateTime`. Google always sends an offset; one without it is
/// wall-clock time in `zone` (the event's, else the calendar's).
fn instant(s: &str, zone: Option<&str>) -> Result<Timestamp, Reason> {
    if let Ok(t) = s.parse::<Timestamp>() {
        return Ok(t);
    }
    let civil: DateTime = s.parse().map_err(|_| Reason::BadDateTime(s.to_owned()))?;
    let zone = zone.ok_or_else(|| Reason::NoZone(s.to_owned()))?;
    let tz = TimeZone::get(zone).map_err(|_| Reason::UnknownZone(zone.to_owned()))?;
    // A wall-clock time inside a DST gap or fold resolves the way RFC 5545
    // does: the later instant for a gap, the earlier one for a fold.
    civil
        .to_zoned(tz)
        .map(|z| z.timestamp())
        .map_err(|_| Reason::BadDateTime(s.to_owned()))
}

fn event_time(
    start: &WireTime,
    end: &WireTime,
    calendar_zone: Option<&str>,
) -> Result<EventTime, Reason> {
    match (start.point(calendar_zone)?, end.point(calendar_zone)?) {
        (Point::Instant(s, start_zone), Point::Instant(e, end_zone)) => {
            if e < s {
                return Err(Reason::EndBeforeStart);
            }
            Ok(EventTime::Timed {
                start: s,
                end: e,
                start_zone,
                end_zone,
            })
        }
        (Point::Day(s), Point::Day(e)) => {
            if e < s {
                return Err(Reason::EndBeforeStart);
            }
            Ok(EventTime::AllDay { start: s, end: e })
        }
        _ => Err(Reason::Kind),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_errors_never_quote_values() {
        let raw = json!({"id": "x", "summary": "Lunch",
            "start": "Dentist \\\"Dr. Who\\\" at 10", "end": {"date": "2026-11-16"}});
        let err = Change::from_google(raw, None).unwrap_err();
        let Reason::Shape(message) = &err.reason else {
            panic!("expected a shape error, got {err:?}");
        };
        assert!(
            !message.contains("Dentist") && !message.contains("Who"),
            "{message}"
        );
        assert!(message.contains("\"…\""), "{message}");
    }
    use serde_json::json;

    fn parse(v: Value) -> Result<Change, ParseError> {
        Change::from_google(v, Some("Europe/Prague"))
    }

    fn upsert(v: Value) -> Event {
        match parse(v).expect("parses") {
            Change::Upsert(e) => *e,
            other => panic!("expected an upsert, got {other:?}"),
        }
    }

    #[test]
    fn the_accounts_own_answer_is_read_leniently() {
        let base = || {
            json!({"id": "m", "summary": "Meeting",
                "start": {"dateTime": "2026-11-16T09:00:00+01:00"},
                "end": {"dateTime": "2026-11-16T10:00:00+01:00"}})
        };
        assert_eq!(upsert(base()).self_response, None);
        let mut v = base();
        v["attendees"] = json!([
            {"email": "a@x", "responseStatus": "accepted"},
            {"email": "me@x", "self": true, "responseStatus": "declined"},
        ]);
        assert_eq!(upsert(v).self_response, Some(Response::Declined));
        let mut v = base();
        v["attendees"] = json!([{"self": true, "responseStatus": "maybeLater"}]);
        assert_eq!(upsert(v).self_response, None, "an unknown answer");
        let mut v = base();
        v["attendees"] = json!("not a list");
        assert_eq!(upsert(v).self_response, None, "the event still parses");
    }

    #[test]
    fn timed_event_keeps_instants_and_zones() {
        let e = upsert(json!({
            "id": "a", "status": "confirmed", "etag": "\"1\"", "summary": "Standup",
            "iCalUID": "a@google.com",
            "start": {"dateTime": "2026-11-16T09:30:00+01:00", "timeZone": "Europe/Prague"},
            "end": {"dateTime": "2026-11-16T09:45:00+01:00", "timeZone": "Europe/Prague"},
        }));
        assert_eq!(
            e.time,
            EventTime::Timed {
                start: "2026-11-16T08:30:00Z".parse().unwrap(),
                end: "2026-11-16T08:45:00Z".parse().unwrap(),
                start_zone: Some("Europe/Prague".into()),
                end_zone: Some("Europe/Prague".into()),
            }
        );
        assert_eq!(e.status, Status::Confirmed);
        assert_eq!(e.ical_uid.as_deref(), Some("a@google.com"));
        assert!(!e.is_series_master());
    }

    #[test]
    fn event_without_time_zone_leaves_the_zone_to_the_calendar() {
        let e = upsert(json!({
            "id": "a",
            "start": {"dateTime": "2026-11-16T09:30:00+01:00"},
            "end": {"dateTime": "2026-11-16T10:00:00+01:00"},
        }));
        let EventTime::Timed { start_zone, .. } = e.time else {
            panic!("timed")
        };
        assert_eq!(start_zone, None);
    }

    #[test]
    fn date_time_without_offset_resolves_in_the_event_zone_then_the_calendar_zone() {
        let e = upsert(json!({
            "id": "a",
            "start": {"dateTime": "2026-07-01T09:00:00", "timeZone": "America/New_York"},
            "end": {"dateTime": "2026-07-01T16:00:00"},
        }));
        let EventTime::Timed { start, end, .. } = e.time else {
            panic!("timed")
        };
        assert_eq!(start, "2026-07-01T13:00:00Z".parse().unwrap());
        // The end has no zone of its own: Prague (CEST, +02:00).
        assert_eq!(end, "2026-07-01T14:00:00Z".parse().unwrap());

        let err = Change::from_google(
            json!({"id": "b",
                "start": {"dateTime": "2026-07-01T09:00:00"},
                "end": {"dateTime": "2026-07-01T10:00:00"}}),
            None,
        )
        .unwrap_err();
        assert!(matches!(err.reason, Reason::NoZone(_)), "{err}");
    }

    #[test]
    fn all_day_event_is_civil_dates_with_an_exclusive_end() {
        let e = upsert(json!({
            "id": "h", "start": {"date": "2026-12-24"}, "end": {"date": "2026-12-25"},
        }));
        assert_eq!(
            e.time,
            EventTime::AllDay {
                start: jiff::civil::date(2026, 12, 24),
                end: jiff::civil::date(2026, 12, 25),
            }
        );
    }

    #[test]
    fn series_master_and_exception() {
        let master = upsert(json!({
            "id": "s", "start": {"dateTime": "2026-11-16T10:00:00+01:00"},
            "end": {"dateTime": "2026-11-16T11:00:00+01:00"},
            "recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=MO"],
        }));
        assert!(master.is_series_master());

        let ex = upsert(json!({
            "id": "s_20261123T090000Z", "recurringEventId": "s",
            "originalStartTime": {"dateTime": "2026-11-23T10:00:00+01:00"},
            "start": {"dateTime": "2026-11-23T14:00:00+01:00"},
            "end": {"dateTime": "2026-11-23T15:00:00+01:00"},
        }));
        assert_eq!(ex.recurring_event_id.as_deref(), Some("s"));
        assert_eq!(
            ex.original_start,
            Some(OriginalStart::Timed(
                "2026-11-23T09:00:00Z".parse().unwrap()
            ))
        );
    }

    #[test]
    fn cancellation_needs_no_times() {
        let c = parse(json!({"id": "x", "status": "cancelled"})).unwrap();
        assert!(matches!(c, Change::Cancel(Cancellation { ref id, .. }) if id == "x"));

        let c = parse(json!({
            "id": "s_20261123", "status": "cancelled", "recurringEventId": "s",
            "originalStartTime": {"date": "2026-11-23"},
        }))
        .unwrap();
        let Change::Cancel(c) = c else { panic!() };
        assert_eq!(
            c.original_start,
            Some(OriginalStart::AllDay(jiff::civil::date(2026, 11, 23)))
        );
    }

    #[test]
    fn malformed_events_are_errors_naming_the_event() {
        let cases = [
            (
                json!({"id": "m", "start": {"date": "2026-01-01"}}),
                "missing `end`",
            ),
            (
                json!({"id": "m", "start": {"date": "2026-01-01"},
                    "end": {"dateTime": "2026-01-01T10:00:00Z"}}),
                "mix",
            ),
            (
                json!({"id": "m", "start": {"date": "2026-01-02"}, "end": {"date": "2026-01-01"}}),
                "end before start",
            ),
            (
                json!({"id": "m", "start": {"date": "2026-02-30"}, "end": {"date": "2026-03-01"}}),
                "invalid date",
            ),
            (
                json!({"id": "m", "status": "weird", "start": {"date": "2026-01-01"},
                    "end": {"date": "2026-01-02"}}),
                "unknown status",
            ),
        ];
        for (v, needle) in cases {
            let err = parse(v).unwrap_err().to_string();
            assert!(err.starts_with("event m: "), "{err}");
            assert!(err.contains(needle), "{err} should mention {needle}");
        }
        let err = parse(json!({"summary": "no id"})).unwrap_err();
        assert_eq!(err.id, None);
    }

    #[test]
    fn edit_facts_name_the_organiser_and_count_other_guests() {
        let facts = EditFacts::of(&json!({
            "organizer": {"email": "me@x", "self": true},
            "attendees": [
                {"email": "me@x", "self": true},
                {"email": "a@x"},
                {"email": "room@x", "resource": true},
                {"email": "b@x", "self": false},
                "odd",
            ],
        }));
        assert_eq!(
            facts,
            EditFacts {
                organizer_self: true,
                guests_can_modify: false,
                guests: 3,
            },
            "a@x, b@x and the odd entry count; the calendar itself and the room do not"
        );
        assert!(facts.changes_reach_everyone());
        let guest = EditFacts::of(&json!({"organizer": {"email": "o@x"}, "guestsCanModify": true}));
        assert!(
            guest.guests_can_modify && !guest.changes_reach_everyone(),
            "a guest's change stays in the guest's copy"
        );
        assert_eq!(
            EditFacts::of(&json!({"organizer": "odd"})),
            EditFacts::default()
        );
        assert!(!EditFacts::default().changes_reach_everyone());
    }

    #[test]
    fn raw_json_is_kept_whole() {
        let v = json!({
            "id": "a", "start": {"date": "2026-01-01"}, "end": {"date": "2026-01-02"},
            "attendees": [{"email": "x@example.com", "responseStatus": "accepted"}],
        });
        assert_eq!(upsert(v.clone()).raw, v);
    }

    #[test]
    fn wall_clock_in_a_dst_gap_or_fold_resolves_like_rfc_5545() {
        // 2026-03-29 02:30 does not exist in Prague: the later instant.
        let e = upsert(json!({"id": "gap",
            "start": {"dateTime": "2026-03-29T02:30:00"},
            "end": {"dateTime": "2026-03-29T04:00:00"}}));
        let EventTime::Timed { start, .. } = e.time else {
            panic!("timed")
        };
        assert_eq!(start, "2026-03-29T01:30:00Z".parse().unwrap());

        // 2026-10-25 02:30 happens twice: the earlier instant (CEST).
        let e = upsert(json!({"id": "fold",
            "start": {"dateTime": "2026-10-25T02:30:00"},
            "end": {"dateTime": "2026-10-25T04:00:00"}}));
        let EventTime::Timed { start, .. } = e.time else {
            panic!("timed")
        };
        assert_eq!(start, "2026-10-25T00:30:00Z".parse().unwrap());
    }

    #[test]
    fn a_rejected_exception_keeps_its_link_to_the_series() {
        let err = parse(json!({
            "id": "s_x", "status": "weird", "recurringEventId": "s",
            "originalStartTime": {"date": "2026-11-23"},
            "start": {"date": "2026-11-24"}, "end": {"date": "2026-11-25"},
        }))
        .unwrap_err();
        assert_eq!(err.recurring_event_id.as_deref(), Some("s"));
        assert_eq!(
            err.original_start,
            Some(OriginalStart::AllDay(jiff::civil::date(2026, 11, 23)))
        );
    }

    #[test]
    fn a_cancellation_with_an_unreadable_original_start_is_still_a_cancellation() {
        let c = Change::from_google(
            json!({"id": "s_x", "status": "cancelled", "recurringEventId": "s",
                "originalStartTime": {"dateTime": "2026-11-23T10:00:00"}}),
            None,
        )
        .unwrap();
        let Change::Cancel(c) = c else { panic!() };
        assert_eq!(c.recurring_event_id.as_deref(), Some("s"));
        assert_eq!(c.original_start, None);
    }
}
