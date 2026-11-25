//! The instances of a recurring series that a view shows.
//!
//! [`instances_between`] expands a master's recurrence for a range and
//! drops every instance an exception speaks for: a changed instance (the
//! store's range query returns the exception itself, at its new time), a
//! cancelled one, and one replaced by an exception this version cannot
//! read. So a view shows `Store::events_between` plus these instances for
//! every master, and each occurrence appears exactly once.
//!
//! A generated instance lasts as long as the master (the same exact
//! duration for timed series, as RFC 5545 prescribes for `DTEND`; the same
//! number of days for all-day series) and carries Google's instance id,
//! which edits of a single instance address.

use std::collections::HashSet;
use std::fmt;

use jiff::civil::{Date, DateTime};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};

use crate::event::{EventTime, OriginalStart, day_bounds};
use crate::recurrence::{self, Recurrence};
use crate::store::{CalendarKey, SeriesExceptions, StoredEvent};

/// One generated, unchanged instance of a series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Instance {
    pub cal: CalendarKey,
    /// Google's id of the instance: `<base>_<YYYYMMDDTHHMMSSZ>` (timed)
    /// or `<base>_<YYYYMMDD>` (all-day); see [`instance_base`].
    pub id: String,
    pub master_id: String,
    pub original_start: OriginalStart,
    pub time: EventTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The event has no recurrence lines.
    NotASeries(String),
    Recurrence(recurrence::Error),
    /// The series' zone is not in the time zone database.
    UnknownZone(String),
    /// The rule is too expensive to expand; the caller shows the master's
    /// own occurrence alone.
    TooComplex,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotASeries(id) => write!(f, "event {id} is not a recurring series"),
            Error::Recurrence(e) => e.fmt(f),
            Error::UnknownZone(z) => write!(f, "unknown time zone `{z}`"),
            Error::TooComplex => recurrence::TooComplex.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<recurrence::TooComplex> for Error {
    fn from(_: recurrence::TooComplex) -> Self {
        Error::TooComplex
    }
}

impl From<recurrence::Error> for Error {
    fn from(e: recurrence::Error) -> Self {
        Error::Recurrence(e)
    }
}

/// The unchanged instances of `master` that overlap `[from, to)`, by start.
/// All-day instances are matched by their civil dates in `view_zone`, like
/// `Store::events_between` does.
pub fn instances_between(
    master: &StoredEvent,
    exceptions: &SeriesExceptions,
    from: Timestamp,
    to: Timestamp,
    view_zone: &TimeZone,
) -> Result<Vec<Instance>, Error> {
    if master.recurrence.is_empty() {
        return Err(Error::NotASeries(master.id.clone()));
    }
    let recurrence = Recurrence::parse(&master.recurrence)?;
    let hidden = hidden_instances(master, exceptions);
    let instance = |original_start: OriginalStart, suffix: String, time: EventTime| Instance {
        cal: master.cal,
        id: format!("{}_{suffix}", instance_base(&master.id)),
        master_id: master.id.clone(),
        original_start,
        time,
    };

    let mut out = Vec::new();
    match &master.time {
        EventTime::Timed {
            start,
            end,
            start_zone,
            end_zone,
        } => {
            let zone = zone(start_zone.as_deref().or(master.calendar_zone.as_deref()))?;
            let duration = end.duration_since(*start);
            // Instances that started before `from` but still run into it.
            let lower = from.checked_sub(duration).unwrap_or(Timestamp::MIN);
            for s in recurrence.timed_starts(*start, &zone, lower, to)? {
                let original = OriginalStart::Timed(s);
                if hidden.contains(&original) {
                    continue;
                }
                let e = s.checked_add(duration).unwrap_or(Timestamp::MAX);
                if !(s < to && (e > from || s >= from)) {
                    continue;
                }
                out.push(instance(
                    original,
                    s.strftime("%Y%m%dT%H%M%SZ").to_string(),
                    EventTime::Timed {
                        start: s,
                        end: e,
                        start_zone: start_zone.clone(),
                        end_zone: end_zone.clone(),
                    },
                ));
            }
        }
        EventTime::AllDay { start, end } => {
            // Date-time values in RDATE/EXDATE resolve in the calendar's zone.
            let zone = zone(master.calendar_zone.as_deref())?;
            let days = start.until(*end).map(|s| s.get_days()).unwrap_or(0);
            let (first, end_day) = day_bounds(from, to, view_zone);
            let lower = first.checked_sub(days.days()).unwrap_or(Date::MIN);
            for d in recurrence.all_day_starts(*start, &zone, lower, end_day)? {
                let original = OriginalStart::AllDay(d);
                if hidden.contains(&original) {
                    continue;
                }
                let e = d.checked_add(days.days()).unwrap_or(Date::MAX);
                if !(d < end_day && (e > first || d >= first)) {
                    continue;
                }
                out.push(instance(
                    original,
                    d.strftime("%Y%m%d").to_string(),
                    EventTime::AllDay { start: d, end: e },
                ));
            }
        }
    }
    Ok(out)
}

fn zone(name: Option<&str>) -> Result<TimeZone, Error> {
    match name {
        Some(n) => TimeZone::get(n).map_err(|_| Error::UnknownZone(n.to_owned())),
        // Google always gives recurring events a zone; without one the
        // series recurs in UTC rather than in whatever zone the viewer has.
        None => Ok(TimeZone::UTC),
    }
}

/// The original starts every exception of the series speaks for. An
/// exception the store knows no original start for is recognised by its
/// id, which Google forms from the master's id and the original start.
fn hidden_instances(master: &StoredEvent, ex: &SeriesExceptions) -> HashSet<OriginalStart> {
    let changed = ex.changed.iter().map(|e| (e.original_start, e.id.as_str()));
    let gone = ex
        .cancelled
        .iter()
        .chain(&ex.unreadable)
        .map(|t| (t.original_start, t.id.as_str()));
    changed
        .chain(gone)
        .filter_map(|(original, id)| original.or_else(|| original_from_id(&master.id, id)))
        .collect()
}

/// The id a series' instances are named after: the series' own without the
/// `_R20261130T140500` (or `_R20261130`) Google puts on the rest of a series
/// cut in two.
pub fn instance_base(series_id: &str) -> &str {
    match series_id.rsplit_once("_R") {
        Some((base, cut))
            if !base.is_empty()
                && matches!(cut.len(), 8 | 15)
                && cut
                    .char_indices()
                    .all(|(i, c)| if i == 8 { c == 'T' } else { c.is_ascii_digit() }) =>
        {
            base
        }
        _ => series_id,
    }
}

/// `<base>_20261116T090000Z` or `<base>_20261116`.
fn original_from_id(master_id: &str, id: &str) -> Option<OriginalStart> {
    let suffix = id
        .strip_prefix(instance_base(master_id))?
        .strip_prefix('_')?;
    if let Some(utc) = suffix.strip_suffix('Z') {
        let civil = DateTime::strptime("%Y%m%dT%H%M%S", utc).ok()?;
        return TimeZone::UTC
            .to_ambiguous_timestamp(civil)
            .compatible()
            .ok()
            .map(OriginalStart::Timed);
    }
    if suffix.len() == 8 {
        return Date::strptime("%Y%m%d", suffix)
            .ok()
            .map(OriginalStart::AllDay);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::CalendarEntry;
    use crate::store::Store;
    use jiff::civil::date;
    use serde_json::{Value, json};

    const ACCOUNT: &str = "petronijus@example.org";

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn prague() -> TimeZone {
        TimeZone::get("Europe/Prague").unwrap()
    }

    /// Stores `page` in a fresh calendar (zone Europe/Prague) and returns
    /// the store with that calendar's only series master.
    fn stored(page: Vec<Value>) -> (Store, StoredEvent) {
        let mut s = Store::open_in_memory().unwrap();
        s.add_account(ACCOUNT).unwrap();
        let entry = CalendarEntry::from_google(json!({
            "id": ACCOUNT, "summary": "P", "accessRole": "owner", "timeZone": "Europe/Prague",
        }))
        .unwrap();
        let cal = s.replace_calendar_list(ACCOUNT, &[entry]).unwrap()[0];
        let pass = s.begin_sync(cal).unwrap();
        s.apply(&pass, page).unwrap();
        s.finish_sync(pass, "t").unwrap();
        let master = s.series_masters().unwrap().remove(0);
        (s, master)
    }

    fn expand(s: &Store, master: &StoredEvent, from: &str, to: &str) -> Vec<Instance> {
        let ex = s.series_exceptions(master.cal, &master.id).unwrap();
        instances_between(master, &ex, ts(from), ts(to), &prague()).unwrap()
    }

    fn ids(v: &[Instance]) -> Vec<&str> {
        v.iter().map(|i| i.id.as_str()).collect()
    }

    fn weekly_standup() -> Value {
        // Mondays 10:00–10:30 Prague; no zone of its own, so the calendar's.
        json!({"id": "w", "summary": "Standup",
            "start": {"dateTime": "2026-10-19T10:00:00+02:00"},
            "end": {"dateTime": "2026-10-19T10:30:00+02:00"},
            "recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=MO"]})
    }

    #[test]
    fn instances_follow_the_calendar_zone_and_carry_google_ids() {
        let (s, master) = stored(vec![weekly_standup()]);
        let v = expand(&s, &master, "2026-10-19T00:00:00Z", "2026-11-03T00:00:00Z");
        assert_eq!(
            ids(&v),
            [
                "w_20261019T080000Z",
                "w_20261026T090000Z",
                "w_20261102T090000Z"
            ]
        );
        assert_eq!(
            v[1].time,
            EventTime::Timed {
                start: ts("2026-10-26T09:00:00Z"),
                end: ts("2026-10-26T09:30:00Z"),
                start_zone: None,
                end_zone: None,
            }
        );
        assert_eq!(
            v[1].original_start,
            OriginalStart::Timed(ts("2026-10-26T09:00:00Z"))
        );
    }

    #[test]
    fn an_instance_running_at_the_start_of_the_range_is_included() {
        let (s, master) = stored(vec![weekly_standup()]);
        let v = expand(&s, &master, "2026-10-26T09:15:00Z", "2026-10-26T12:00:00Z");
        assert_eq!(ids(&v), ["w_20261026T090000Z"]);
        let v = expand(&s, &master, "2026-10-26T09:30:00Z", "2026-10-26T12:00:00Z");
        assert!(v.is_empty(), "it ended exactly at the start");
    }

    #[test]
    fn exceptions_hide_the_instances_they_replace() {
        let (s, master) = stored(vec![
            weekly_standup(),
            // Moved to the afternoon: the exception shows instead.
            json!({"id": "w_20261026T090000Z", "recurringEventId": "w",
                "originalStartTime": {"dateTime": "2026-10-26T10:00:00+01:00"},
                "start": {"dateTime": "2026-10-26T15:00:00+01:00"},
                "end": {"dateTime": "2026-10-26T15:30:00+01:00"}}),
            // Deleted.
            json!({"id": "w_20261102T090000Z", "status": "cancelled",
                "recurringEventId": "w",
                "originalStartTime": {"dateTime": "2026-11-02T10:00:00+01:00"}}),
            // Deleted, and Google sent nothing but the id.
            json!({"id": "w_20261109T090000Z", "status": "cancelled",
                "recurringEventId": "w"}),
            // Changed in a way this version cannot read.
            json!({"id": "w_20261116T090000Z", "status": "weird", "recurringEventId": "w",
                "originalStartTime": {"dateTime": "2026-11-16T10:00:00+01:00"}}),
        ]);
        let v = expand(&s, &master, "2026-10-19T00:00:00Z", "2026-11-24T00:00:00Z");
        assert_eq!(ids(&v), ["w_20261019T080000Z", "w_20261123T090000Z"]);
    }

    #[test]
    fn all_day_series_span_their_days() {
        let (s, master) = stored(vec![json!({"id": "trip", "summary": "Cottage",
            "start": {"date": "2026-11-06"}, "end": {"date": "2026-11-09"},
            "recurrence": ["RRULE:FREQ=WEEKLY;COUNT=3"]})]);
        // Monday 16 November to Monday 23 November, Prague.
        let v = expand(&s, &master, "2026-11-15T23:00:00Z", "2026-11-22T23:00:00Z");
        // The 13–16 November instance ends (exclusively) on the 16th, so
        // only the 20–23 one is inside.
        assert_eq!(ids(&v), ["trip_20261120"]);
        assert_eq!(
            v[0].time,
            EventTime::AllDay {
                start: date(2026, 11, 20),
                end: date(2026, 11, 23),
            }
        );
        // A range starting on Sunday the 15th catches the weekend running then.
        let v = expand(&s, &master, "2026-11-14T23:00:00Z", "2026-11-15T23:00:00Z");
        assert_eq!(ids(&v), ["trip_20261113"]);
    }

    #[test]
    fn a_single_event_is_not_a_series() {
        let mut master = stored(vec![weekly_standup()]).1;
        master.recurrence.clear();
        let err = instances_between(
            &master,
            &SeriesExceptions::default(),
            Timestamp::MIN,
            Timestamp::MAX,
            &prague(),
        )
        .unwrap_err();
        assert_eq!(err, Error::NotASeries("w".into()));
    }

    #[test]
    fn original_start_from_instance_ids() {
        assert_eq!(
            original_from_id("w", "w_20261109T090000Z"),
            Some(OriginalStart::Timed(ts("2026-11-09T09:00:00Z")))
        );
        assert_eq!(
            original_from_id("w", "w_20261109"),
            Some(OriginalStart::AllDay(date(2026, 11, 9)))
        );
        assert_eq!(
            original_from_id("w_R20261102T090000", "w_20261109T090000Z"),
            Some(OriginalStart::Timed(ts("2026-11-09T09:00:00Z")))
        );
        assert_eq!(instance_base("w_R20261102"), "w");
        assert_eq!(instance_base("w_Room"), "w_Room");
        assert_eq!(original_from_id("w", "x_20261109"), None);
        assert_eq!(original_from_id("w", "w_garbage"), None);
    }
}
