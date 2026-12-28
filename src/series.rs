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

use jiff::civil::{Date, DateTime, Time};
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan};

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

/// An instant every instance of a series has ended by, `None` when the
/// series has no end or cannot be read (then a view must try to expand it,
/// to say so). The store keeps it, so a view reads only the series that can
/// still have an instance in its range.
///
/// It is an upper bound, not the exact end: two days of room cover every
/// zone an all-day series is seen in and every offset of a timed one's own.
/// A timed series without a zone of its own recurs in its calendar's, which
/// may change after this was stored: it counts as endless (Google gives
/// every series a zone).
pub fn ended_by(recurrence: &[String], time: &EventTime) -> Option<Timestamp> {
    let rules = Recurrence::parse(recurrence).ok()?;
    let (last, lasts) = match time {
        EventTime::Timed {
            start,
            end,
            start_zone,
            ..
        } => {
            let zone = TimeZone::get(start_zone.as_deref()?).ok()?;
            (
                rules.last_start(zone.to_datetime(*start))?,
                end.duration_since(*start),
            )
        }
        EventTime::AllDay { start, end } => (
            rules.last_start(start.to_datetime(Time::midnight()))?,
            end.to_datetime(Time::midnight())
                .duration_since(start.to_datetime(Time::midnight())),
        ),
    };
    let last = TimeZone::UTC.to_timestamp(last).ok()?;
    let room = SignedDuration::from_hours(48);
    last.checked_add(lasts).ok()?.checked_add(room).ok()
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

    const ACCOUNT: &str = "alex@example.com";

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
        let cal = s.replace_calendar_list(ACCOUNT, &[entry]).unwrap().keys[0];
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

    /// Every instance of each series, expanded over 40 years in the zones
    /// at both ends of the world, has ended by its [`ended_by`], and that
    /// is no more than a few days later.
    #[test]
    fn no_instance_ends_after_the_series_end() {
        let zones = ["Europe/Prague", "Pacific/Kiritimati", "Pacific/Pago_Pago"];
        let timed = |start: &str, hours: i64, zone: &str| {
            let zone = TimeZone::get(zone).unwrap();
            let start = zone.to_timestamp(start.parse().unwrap()).unwrap();
            EventTime::Timed {
                start,
                end: start + hours.hours(),
                start_zone: zone.iana_name().map(str::to_owned),
                end_zone: None,
            }
        };
        let mut times: Vec<EventTime> = vec![EventTime::AllDay {
            start: date(2026, 1, 31),
            end: date(2026, 2, 2),
        }];
        for zone in zones {
            // Late and early on the 31st: another day, and another month,
            // in UTC.
            times.push(timed("2026-01-31T00:30", 1, zone));
            times.push(timed("2026-01-31T23:30", 30, zone));
        }
        let ending: &[&[&str]] = &[
            &["RRULE:FREQ=WEEKLY;UNTIL=20260601T120000Z"],
            &["RRULE:FREQ=DAILY;INTERVAL=3;UNTIL=20260601"],
            &["RRULE:FREQ=MONTHLY;UNTIL=20270131T235959"],
            &["RRULE:FREQ=MONTHLY;COUNT=5"],
            &["RRULE:FREQ=MONTHLY;BYDAY=-1FR;COUNT=7"],
            &["RRULE:FREQ=WEEKLY;BYDAY=MO,SU;COUNT=9"],
            &["RRULE:FREQ=YEARLY;COUNT=6"],
            &["RRULE:FREQ=DAILY;COUNT=1"],
            &["RRULE:FREQ=WEEKLY;COUNT=2", "RDATE;VALUE=DATE:20280229"],
            &["RRULE:FREQ=WEEKLY;COUNT=2", "RDATE:20280229T233000Z"],
            &["RDATE;TZID=America/New_York:20280229T233000"],
            &["RRULE:FREQ=WEEKLY;COUNT=3", "EXDATE:20260207T233000Z"],
        ];
        let (from, to) = (ts("2020-01-01T00:00:00Z"), ts("2060-01-01T00:00:00Z"));
        for time in &times {
            for lines in ending {
                let lines: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
                let by = ended_by(&lines, time).unwrap_or_else(|| panic!("{lines:?} ends"));
                let mut master = stored(vec![weekly_standup()]).1;
                (master.time, master.recurrence) = (time.clone(), lines.clone());
                let none = SeriesExceptions::default();
                let last = zones
                    .iter()
                    .flat_map(|z| {
                        let zone = TimeZone::get(z).unwrap();
                        let all = instances_between(&master, &none, from, to, &zone).unwrap();
                        let ends = all.into_iter().map(move |i| match i.time {
                            EventTime::Timed { end, .. } => end,
                            EventTime::AllDay { end, .. } => {
                                end.to_zoned(zone.clone()).unwrap().timestamp()
                            }
                        });
                        ends.collect::<Vec<_>>()
                    })
                    .max()
                    .unwrap();
                assert!(last <= by, "{lines:?} {time:?}: {last} after {by}");
                // (A rule's `UNTIL` may be a whole period after its last.)
                let late = by.duration_since(last).as_hours() / 24;
                assert!(late <= 34, "{lines:?} {time:?}: {late} days late");
            }
        }
    }

    #[test]
    fn a_series_without_a_known_end_is_endless() {
        let time = |zone: Option<&str>| EventTime::Timed {
            start: ts("2026-01-05T08:00:00Z"),
            end: ts("2026-01-05T09:00:00Z"),
            start_zone: zone.map(str::to_owned),
            end_zone: None,
        };
        let prague = time(Some("Europe/Prague"));
        let end = |lines: &[&str], time: &EventTime| {
            let lines: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
            ended_by(&lines, time)
        };
        let until = "RRULE:FREQ=WEEKLY;UNTIL=20260201T000000Z";
        assert!(end(&[until], &prague).is_some());
        // No end, or one of two rules without; lines or a zone that do not
        // read; no zone of its own; a count nobody lives to see.
        for (lines, time) in [
            (&["RRULE:FREQ=WEEKLY"][..], &prague),
            (&[until, "RRULE:FREQ=YEARLY"], &prague),
            (&["RRULE:FREQ=NEVER"], &prague),
            (&[until], &time(Some("Nowhere/Land"))),
            (&[until], &time(None)),
            (&["RRULE:FREQ=MINUTELY;COUNT=2000000000"], &prague),
        ] {
            assert_eq!(end(lines, time), None, "{lines:?}");
        }
    }
}
