//! Everything a view shows for a range: single events, changed instances
//! of series, and the unchanged instances the series expansion generates.
//!
//! [`occurrences`] reads the store and expands every series master of the
//! shown calendars, so each occurrence of an event appears exactly once
//! (see `crate::series`). It does disk work and runs off the UI thread.
//!
//! The same event often sits on several calendars: a meeting both
//! accounts are invited to, a calendar shared with the other account.
//! Each copy has its own id and etag, but the same `iCalUID`; the copies of
//! one occurrence (the same `iCalUID` and the same instance start) become
//! one [`Occurrence`] that keeps the others in [`Occurrence::copies`], so
//! an edit can later go to the right copy with its own etag.

use std::collections::HashMap;

use jiff::Timestamp;
use jiff::tz::TimeZone;

use crate::event::{EditFacts, EventTime, OriginalStart, Response, Status};
use crate::series::{self, instances_between};
use crate::store::{self, CalendarKey, SeriesExceptions, Store, StoredCalendar, StoredEvent};

/// One occurrence of an event on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Occurrence {
    pub cal: CalendarKey,
    /// The event's id: a single event's, an exception's or Google's id of
    /// a generated instance (`<master>_<start>`).
    pub id: String,
    /// The series' id, for an instance or an exception.
    pub master_id: Option<String>,
    /// The start of the instance in its series, for an instance or an
    /// exception.
    pub original_start: Option<OriginalStart>,
    pub status: Status,
    pub summary: Option<String>,
    pub time: EventTime,
    /// The event's `iCalUID`, shared by its copies on other calendars and
    /// by every instance of a series.
    pub ical_uid: Option<String>,
    /// The same occurrence on other calendars, in the order of preference
    /// the caller gave; this one is the preferred copy.
    pub copies: Vec<Copy>,
    /// A series master shown alone because its rule could not be
    /// expanded: editing "this event" would change the whole series.
    pub unexpanded_series: bool,
    /// The account declined it (on the shown copy; a merge prefers a copy
    /// that is not declined).
    pub declined: bool,
    /// The account is invited on the shown copy and has not answered.
    pub unanswered: bool,
    /// The shown copy's version, for `If-Match`; `None` for an instance
    /// the series generates (it has none of its own until it is changed).
    pub etag: Option<String>,
    /// Who may change the shown copy (a generated instance: its master's).
    pub edit: EditFacts,
    /// Its own colour (`colorId`), over its calendar's.
    pub color_id: Option<String>,
}

/// Another calendar's copy of an occurrence, with what an edit of that
/// copy needs to address it (its series, the instance, its own time).
///
/// Which copy an edit goes to is the edit's decision, not the display
/// order's: changes go to the organiser's copy, an RSVP to the answering
/// account's own (see docs/PLAN.md, phase 2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Copy {
    pub cal: CalendarKey,
    pub id: String,
    pub master_id: Option<String>,
    pub original_start: Option<OriginalStart>,
    pub time: EventTime,
    pub unexpanded_series: bool,
    pub declined: bool,
    pub etag: Option<String>,
    pub edit: EditFacts,
}

impl Occurrence {
    fn from_stored(e: StoredEvent) -> Self {
        Self {
            cal: e.cal,
            id: e.id,
            master_id: e.recurring_event_id,
            original_start: e.original_start,
            status: e.status,
            summary: e.summary,
            time: e.time,
            ical_uid: e.ical_uid,
            copies: Vec::new(),
            unexpanded_series: false,
            declined: e.self_response == Some(Response::Declined),
            unanswered: e.self_response == Some(Response::NeedsAction),
            etag: e.etag,
            edit: e.edit,
            color_id: e.color_id,
        }
    }

    /// What identifies this occurrence across calendars: the `iCalUID`
    /// and the start of the instance (its original start in a series,
    /// else its start). `None` without an `iCalUID`.
    fn identity(&self) -> Option<(&str, OriginalStart)> {
        // An unexpanded master stands for its first instance.
        let at = self.original_start.unwrap_or(match self.time {
            EventTime::Timed { start, .. } => OriginalStart::Timed(start),
            EventTime::AllDay { start, .. } => OriginalStart::AllDay(start),
        });
        Some((self.ical_uid.as_deref()?, at))
    }

    /// A confirmed event `id` of a test calendar, at a time the test sets.
    #[cfg(test)]
    pub fn for_test(id: &str) -> Self {
        Self {
            cal: CalendarKey::for_test(1),
            id: id.into(),
            master_id: None,
            original_start: None,
            status: Status::Confirmed,
            summary: Some(id.into()),
            time: EventTime::AllDay {
                start: jiff::civil::Date::MIN,
                end: jiff::civil::Date::MIN,
            },
            ical_uid: None,
            copies: Vec::new(),
            unexpanded_series: false,
            declined: false,
            unanswered: false,
            etag: None,
            edit: Default::default(),
            color_id: None,
        }
    }

    /// When it starts, for ordering: an all-day event at the start of its
    /// first day in `zone`.
    pub fn start(&self, zone: &TimeZone) -> Timestamp {
        match &self.time {
            EventTime::Timed { start, .. } => *start,
            EventTime::AllDay { start, .. } => super::period::start_of_day(*start, zone),
        }
    }
}

/// What [`occurrences`] found for a range.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Occurrences {
    /// By start; all-day events before timed ones that start the same
    /// instant.
    pub items: Vec<Occurrence>,
    /// Series whose rule could not be expanded. Each shows its master's
    /// own occurrence alone (when it falls in the range), so the view can
    /// say that the series is incomplete.
    pub unexpanded: Vec<(CalendarKey, String, series::Error)>,
}

/// The occurrences of the calendars in `shown` that overlap `[from, to)`;
/// all-day events are matched by their civil dates in `zone`. Copies of
/// one occurrence merge into the copy from the calendar earliest in
/// `shown`.
pub fn occurrences(
    store: &Store,
    shown: &[CalendarKey],
    from: Timestamp,
    to: Timestamp,
    zone: &TimeZone,
) -> Result<Occurrences, store::Error> {
    let rank: HashMap<CalendarKey, usize> =
        shown.iter().enumerate().map(|(i, &k)| (k, i)).collect();
    let shown = |cal: &CalendarKey| rank.contains_key(cal);
    let mut out = Occurrences::default();
    for e in store.events_between(from, to, zone)? {
        if shown(&e.cal) {
            out.items.push(Occurrence::from_stored(e));
        }
    }
    let masters = store.series_masters_after(from)?;
    // The exceptions that can replace an instance overlapping the range:
    // their original start lies within the range, or before it by as long
    // as the longest series' events last (and a day for all-day dates).
    // All of them in one read, not one per series.
    let longest = masters
        .iter()
        .map(|m| match &m.time {
            EventTime::Timed { start, end, .. } => (end.as_second() - start.as_second()).max(0),
            EventTime::AllDay { start, end } => {
                start.until(*end).map_or(0, |s| i64::from(s.get_days())) * 86_400
            }
        })
        .max()
        .unwrap_or(0);
    let lookback = jiff::SignedDuration::from_secs(longest + 86_400);
    let ahead = jiff::SignedDuration::from_secs(86_400);
    let (lo, hi) = (
        from.checked_sub(lookback).unwrap_or(from),
        to.checked_add(ahead).unwrap_or(to),
    );
    let (lo_day, hi_day) = (
        lo.to_zoned(zone.clone())
            .date()
            .yesterday()
            .unwrap_or(lo.to_zoned(zone.clone()).date()),
        hi.to_zoned(zone.clone())
            .date()
            .tomorrow()
            .unwrap_or(hi.to_zoned(zone.clone()).date()),
    );
    let mut all_exceptions = store.exceptions_between(lo, hi, lo_day, hi_day)?;
    for master in masters {
        if !shown(&master.cal) {
            continue;
        }
        let exceptions = all_exceptions
            .remove(&(master.cal, master.id.clone()))
            .unwrap_or_default();
        match instances_between(&master, &exceptions, from, to, zone) {
            Ok(instances) => out.items.extend(instances.into_iter().map(|i| Occurrence {
                cal: i.cal,
                id: i.id,
                master_id: Some(i.master_id),
                original_start: Some(i.original_start),
                status: master.status,
                summary: master.summary.clone(),
                time: i.time,
                ical_uid: master.ical_uid.clone(),
                copies: Vec::new(),
                unexpanded_series: false,
                declined: master.self_response == Some(Response::Declined),
                unanswered: master.self_response == Some(Response::NeedsAction),
                etag: None,
                edit: master.edit,
                color_id: master.color_id.clone(),
            })),
            Err(error) => {
                if overlaps(&master.time, from, to, zone)
                    && !first_instance_replaced(&master, &exceptions)
                {
                    out.items.push(Occurrence {
                        unexpanded_series: true,
                        ..Occurrence::from_stored(master.clone())
                    });
                }
                out.unexpanded.push((master.cal, master.id, error));
            }
        }
    }
    out.items = merge_copies(std::mem::take(&mut out.items), &rank);
    out.items.sort_by(|a, b| {
        (a.start(zone), !is_all_day(a), a.cal, &a.id).cmp(&(
            b.start(zone),
            !is_all_day(b),
            b.cal,
            &b.id,
        ))
    });
    Ok(out)
}

/// The single out of offices on `cal` not over by `now`, soonest first.
pub fn away_ahead(
    store: &Store,
    cal: CalendarKey,
    now: Timestamp,
) -> Result<Vec<Occurrence>, store::Error> {
    let away = store.away_after(cal, now)?;
    Ok(away.into_iter().map(Occurrence::from_stored).collect())
}

/// Whether calzero shows a calendar: as the user set it here, else as
/// Google's grid does (selected, not hidden).
pub fn is_shown(c: &StoredCalendar) -> bool {
    c.prefs.shown.unwrap_or(c.entry.selected && !c.entry.hidden)
}

/// The calendars a view shows (see [`is_shown`]), in the order their copies of a shared event are preferred:
/// an account's own calendar, then calendars it can edit, then the
/// rest. The preferred copy is the one shown, in its calendar's colour.
pub fn shown_calendars(calendars: &[StoredCalendar]) -> Vec<CalendarKey> {
    let mut shown: Vec<&StoredCalendar> = calendars.iter().filter(|c| is_shown(c)).collect();
    shown.sort_by_key(|c| (!c.entry.primary, !c.entry.access_role.can_write(), c.key));
    shown.into_iter().map(|c| c.key).collect()
}

/// Merges the copies of each occurrence into the one from the calendar
/// ranked first; an expanded instance is preferred over a series master
/// shown alone, and a copy the account did not decline over one it did
/// (one account declined, the other is going). Two events of one calendar never merge, even with the
/// same identity: that calendar really holds both.
fn merge_copies(mut items: Vec<Occurrence>, rank: &HashMap<CalendarKey, usize>) -> Vec<Occurrence> {
    items.sort_by_key(|o| {
        (
            o.unexpanded_series,
            o.declined,
            rank.get(&o.cal).copied().unwrap_or(usize::MAX),
            o.cal,
        )
    });
    let mut out: Vec<Occurrence> = Vec::with_capacity(items.len());
    let mut seen: HashMap<(String, OriginalStart), usize> = HashMap::new();
    for o in items {
        let key = o.identity().map(|(uid, at)| (uid.to_owned(), at));
        if let Some(key) = &key
            && let Some(&i) = seen.get(key)
        {
            let first = &mut out[i];
            let same_calendar = first.cal == o.cal || first.copies.iter().any(|c| c.cal == o.cal);
            if !same_calendar {
                first.copies.push(Copy {
                    cal: o.cal,
                    id: o.id,
                    master_id: o.master_id,
                    original_start: o.original_start,
                    time: o.time,
                    unexpanded_series: o.unexpanded_series,
                    declined: o.declined,
                    etag: o.etag,
                    edit: o.edit,
                });
                continue;
            }
        }
        if let Some(key) = key {
            seen.entry(key).or_insert(out.len());
        }
        out.push(o);
    }
    out
}

/// Whether an exception speaks for a series' first instance (the master's
/// own time): it was moved (the exception shows instead), cancelled, or
/// replaced by one this version cannot read.
fn first_instance_replaced(master: &StoredEvent, ex: &SeriesExceptions) -> bool {
    let own = match master.time {
        EventTime::Timed { start, .. } => OriginalStart::Timed(start),
        EventTime::AllDay { start, .. } => OriginalStart::AllDay(start),
    };
    ex.changed
        .iter()
        .filter_map(|e| e.original_start)
        .chain(ex.cancelled.iter().filter_map(|t| t.original_start))
        .chain(ex.unreadable.iter().filter_map(|t| t.original_start))
        .any(|o| o == own)
}

fn is_all_day(o: &Occurrence) -> bool {
    matches!(o.time, EventTime::AllDay { .. })
}

/// The store's overlap rule for one event (see `Store::events_between`).
fn overlaps(time: &EventTime, from: Timestamp, to: Timestamp, zone: &TimeZone) -> bool {
    match time {
        EventTime::Timed { start, end, .. } => *start < to && (*end > from || *start >= from),
        EventTime::AllDay { start, end } => {
            let (first, end_day) = crate::event::day_bounds(from, to, zone);
            *start < end_day && (*end > first || *start >= first)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calendar::CalendarEntry;
    use serde_json::{Value, json};

    const ACCOUNT: &str = "alex@example.com";

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn prague() -> TimeZone {
        TimeZone::get("Europe/Prague").unwrap()
    }

    fn store(calendars: &[&str], page: Vec<Value>) -> (Store, Vec<CalendarKey>) {
        let mut s = Store::open_in_memory().unwrap();
        s.add_account(ACCOUNT).unwrap();
        let entries: Vec<_> = calendars
            .iter()
            .map(|id| {
                CalendarEntry::from_google(json!({
                    "id": id, "summary": id, "accessRole": "owner",
                    "timeZone": "Europe/Prague",
                }))
                .unwrap()
            })
            .collect();
        let keys = s.replace_calendar_list(ACCOUNT, &entries).unwrap().keys;
        let pass = s.begin_sync(keys[0]).unwrap();
        s.apply(&pass, page).unwrap();
        s.finish_sync(pass, "token").unwrap();
        (s, keys)
    }

    fn sync(s: &mut Store, cal: CalendarKey, page: Vec<Value>) {
        let pass = s.begin_sync(cal).unwrap();
        s.apply(&pass, page).unwrap();
        s.finish_sync(pass, "token").unwrap();
    }

    fn with_uid(mut v: Value, uid: &str) -> Value {
        v["iCalUID"] = json!(uid);
        v
    }

    fn lunch() -> Value {
        json!({"id": "lunch", "summary": "Lunch",
            "start": {"dateTime": "2026-11-16T12:00:00+01:00"},
            "end": {"dateTime": "2026-11-16T13:00:00+01:00"}})
    }

    /// Monday 2026-11-16 to Monday 2026-11-23, Prague.
    fn week(s: &Store, shown: &[CalendarKey]) -> Occurrences {
        occurrences(
            s,
            shown,
            ts("2026-11-15T23:00:00Z"),
            ts("2026-11-22T23:00:00Z"),
            &prague(),
        )
        .unwrap()
    }

    fn ids(o: &Occurrences) -> Vec<&str> {
        o.items.iter().map(|o| o.id.as_str()).collect()
    }

    fn standup() -> Value {
        json!({"id": "standup", "summary": "Standup",
            "start": {"dateTime": "2026-11-02T09:00:00+01:00"},
            "end": {"dateTime": "2026-11-02T09:15:00+01:00"},
            "recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=MO,WE"]})
    }

    #[test]
    fn single_events_and_series_instances_merge_by_start() {
        let (s, keys) = store(
            &[ACCOUNT],
            vec![
                standup(),
                json!({"id": "lunch", "summary": "Lunch",
                    "start": {"dateTime": "2026-11-16T12:00:00+01:00"},
                    "end": {"dateTime": "2026-11-16T13:00:00+01:00"}}),
                json!({"id": "trip", "summary": "Trip",
                    "start": {"date": "2026-11-18"}, "end": {"date": "2026-11-19"}}),
            ],
        );
        let o = week(&s, &keys);
        assert_eq!(
            ids(&o),
            [
                "standup_20261116T080000Z",
                "lunch",
                "trip",
                "standup_20261118T080000Z"
            ]
        );
        let instance = &o.items[0];
        assert_eq!(instance.summary.as_deref(), Some("Standup"));
        assert_eq!(instance.master_id.as_deref(), Some("standup"));
        assert!(o.unexpanded.is_empty());
    }

    #[test]
    fn an_all_day_event_comes_before_a_timed_one_at_midnight() {
        let (s, keys) = store(
            &[ACCOUNT],
            vec![
                json!({"id": "a-midnight", "summary": "x",
                    "start": {"dateTime": "2026-11-17T00:00:00+01:00"},
                    "end": {"dateTime": "2026-11-17T01:00:00+01:00"}}),
                json!({"id": "z-day", "summary": "y",
                    "start": {"date": "2026-11-17"}, "end": {"date": "2026-11-18"}}),
            ],
        );
        assert_eq!(ids(&week(&s, &keys)), ["z-day", "a-midnight"]);
    }

    #[test]
    fn a_changed_instance_shows_once_at_its_new_time() {
        let (s, keys) = store(
            &[ACCOUNT],
            vec![
                standup(),
                json!({"id": "standup_20261118T080000Z", "summary": "Standup (moved)",
                    "recurringEventId": "standup",
                    "originalStartTime": {"dateTime": "2026-11-18T09:00:00+01:00"},
                    "start": {"dateTime": "2026-11-18T11:00:00+01:00"},
                    "end": {"dateTime": "2026-11-18T11:15:00+01:00"}}),
            ],
        );
        let o = week(&s, &keys);
        assert_eq!(
            ids(&o),
            ["standup_20261116T080000Z", "standup_20261118T080000Z"]
        );
        assert_eq!(o.items[1].summary.as_deref(), Some("Standup (moved)"));
        assert_eq!(o.items[1].master_id.as_deref(), Some("standup"));
    }

    #[test]
    fn exceptions_hide_instances_that_began_before_the_range() {
        // A three-day trip every week, from Saturday: the one of 14 Nov runs
        // into the week shown and was cancelled; the one of 21 Nov was
        // moved out of the week; an all-day series likewise.
        let (s, keys) = store(
            &[ACCOUNT],
            vec![
                json!({"id": "trip", "summary": "Trip",
                    "start": {"dateTime": "2026-11-07T10:00:00+01:00"},
                    "end": {"dateTime": "2026-11-10T10:00:00+01:00"},
                    "recurrence": ["RRULE:FREQ=WEEKLY"]}),
                json!({"id": "trip_20261114T090000Z", "status": "cancelled",
                    "recurringEventId": "trip",
                    "originalStartTime": {"dateTime": "2026-11-14T10:00:00+01:00"}}),
                json!({"id": "trip_20261121T090000Z", "summary": "Trip",
                    "recurringEventId": "trip",
                    "originalStartTime": {"dateTime": "2026-11-21T10:00:00+01:00"},
                    "start": {"dateTime": "2026-12-05T10:00:00+01:00"},
                    "end": {"dateTime": "2026-12-08T10:00:00+01:00"}}),
                json!({"id": "away", "summary": "Away",
                    "start": {"date": "2026-11-01"}, "end": {"date": "2026-11-04"},
                    "recurrence": ["RRULE:FREQ=WEEKLY"]}),
                json!({"id": "away_20261115", "status": "cancelled",
                    "recurringEventId": "away",
                    "originalStartTime": {"date": "2026-11-15"}}),
            ],
        );
        let o = week(&s, &keys);
        // Only the trip of 21 Nov would fall in: it moved away. The all-day
        // series' 15 Nov occurrence (15–17 Nov) is cancelled; its 22 Nov
        // one shows.
        assert_eq!(ids(&o), ["away_20261122"], "{:?}", ids(&o));
    }

    #[test]
    fn hidden_calendars_are_left_out() {
        let (s, keys) = store(&[ACCOUNT, "other"], vec![standup()]);
        assert!(week(&s, &keys[1..]).items.is_empty());
    }

    #[test]
    fn a_series_that_cannot_be_expanded_shows_its_master() {
        let (s, keys) = store(
            &[ACCOUNT],
            vec![json!({"id": "odd", "summary": "Odd",
                "start": {"dateTime": "2026-11-17T09:00:00+01:00"},
                "end": {"dateTime": "2026-11-17T10:00:00+01:00"},
                "recurrence": ["RRULE:FREQ=FORTNIGHTLY"]})],
        );
        let o = week(&s, &keys);
        assert_eq!(ids(&o), ["odd"]);
        assert_eq!(o.unexpanded.len(), 1);
        assert_eq!(o.unexpanded[0].1, "odd");
        // Outside the master's own week it shows nothing.
        let next = occurrences(
            &s,
            &keys,
            ts("2026-11-22T23:00:00Z"),
            ts("2026-11-29T23:00:00Z"),
            &prague(),
        )
        .unwrap();
        assert!(next.items.is_empty());
        assert_eq!(next.unexpanded.len(), 1);
    }

    #[test]
    fn an_unexpanded_master_hides_behind_its_first_instance_exception() {
        let odd = json!({"id": "odd", "summary": "Odd",
            "start": {"dateTime": "2026-11-17T09:00:00+01:00"},
            "end": {"dateTime": "2026-11-17T10:00:00+01:00"},
            "recurrence": ["RRULE:FREQ=FORTNIGHTLY"]});
        let moved = json!({"id": "odd_20261117T080000Z", "summary": "Odd (moved)",
            "recurringEventId": "odd",
            "originalStartTime": {"dateTime": "2026-11-17T09:00:00+01:00"},
            "start": {"dateTime": "2026-11-18T09:00:00+01:00"},
            "end": {"dateTime": "2026-11-18T10:00:00+01:00"}});
        let (s, keys) = store(&[ACCOUNT], vec![odd.clone(), moved]);
        assert_eq!(
            ids(&week(&s, &keys)),
            ["odd_20261117T080000Z"],
            "once, moved"
        );

        let cancelled = json!({"id": "odd_20261117T080000Z", "status": "cancelled",
            "recurringEventId": "odd",
            "originalStartTime": {"dateTime": "2026-11-17T09:00:00+01:00"}});
        let (s, keys) = store(&[ACCOUNT], vec![odd, cancelled]);
        let o = week(&s, &keys);
        assert!(o.items.is_empty(), "no ghost of a cancelled instance");
        assert_eq!(o.unexpanded.len(), 1);
    }

    #[test]
    fn copies_on_two_calendars_become_one_occurrence() {
        let (mut s, keys) = store(&[ACCOUNT, "work"], vec![with_uid(lunch(), "u1")]);
        let mut other = with_uid(lunch(), "u1");
        other["id"] = json!("lunch-copy");
        sync(&mut s, keys[1], vec![other]);

        let o = week(&s, &keys);
        assert_eq!(ids(&o), ["lunch"]);
        assert_eq!(o.items[0].cal, keys[0]);
        assert_eq!(o.items[0].copies.len(), 1);
        assert_eq!(
            (o.items[0].copies[0].cal, o.items[0].copies[0].id.as_str()),
            (keys[1], "lunch-copy")
        );
        assert_eq!(o.items[0].copies[0].time, o.items[0].time);
        // The preferred calendar decides which copy shows.
        let o = week(&s, &[keys[1], keys[0]]);
        assert_eq!(ids(&o), ["lunch-copy"]);
        assert_eq!(o.items[0].copies[0].cal, keys[0]);
    }

    #[test]
    fn series_on_two_calendars_merge_instance_by_instance() {
        let (mut s, keys) = store(&[ACCOUNT, "work"], vec![with_uid(standup(), "s1")]);
        sync(&mut s, keys[1], vec![with_uid(standup(), "s1")]);
        let o = week(&s, &keys);
        assert_eq!(
            ids(&o),
            ["standup_20261116T080000Z", "standup_20261118T080000Z"]
        );
        assert!(o.items.iter().all(|i| i.copies.len() == 1));
    }

    #[test]
    fn events_that_only_share_a_uid_or_a_calendar_stay_apart() {
        let mut later = with_uid(lunch(), "u1");
        later["id"] = json!("dinner");
        later["start"] = json!({"dateTime": "2026-11-16T19:00:00+01:00"});
        later["end"] = json!({"dateTime": "2026-11-16T20:00:00+01:00"});
        let mut twin = with_uid(lunch(), "u1");
        twin["id"] = json!("lunch-twin");
        let (mut s, keys) = store(
            &[ACCOUNT, "work"],
            vec![with_uid(lunch(), "u1"), later, twin],
        );
        // No iCalUID: never merged.
        sync(&mut s, keys[1], vec![lunch()]);
        let o = week(&s, &keys);
        assert_eq!(o.items.len(), 4, "{:?}", ids(&o));
        assert!(o.items.iter().all(|i| i.copies.is_empty()));
    }

    #[test]
    fn own_calendars_come_first_and_hidden_ones_are_left_out() {
        let entry = |id: &str, role: &str, primary: bool, selected: bool, hidden: bool| {
            CalendarEntry::from_google(json!({
                "id": id, "summary": id, "accessRole": role,
                "primary": primary, "selected": selected, "hidden": hidden,
            }))
            .unwrap()
        };
        let mut s = Store::open_in_memory().unwrap();
        s.add_account(ACCOUNT).unwrap();
        let keys = s
            .replace_calendar_list(
                ACCOUNT,
                &[
                    entry("holidays", "reader", false, true, false),
                    entry("team", "writer", false, true, false),
                    entry(ACCOUNT, "owner", true, true, false),
                    entry("off", "owner", false, false, false),
                    entry("hidden", "owner", false, true, true),
                ],
            )
            .unwrap()
            .keys;
        let shown = shown_calendars(&s.calendars().unwrap());
        assert_eq!(shown, [keys[2], keys[1], keys[0]]);
    }

    #[test]
    fn an_expanded_instance_is_preferred_over_an_unexpanded_master() {
        let odd = json!({"id": "odd", "summary": "Odd", "iCalUID": "s2",
            "start": {"dateTime": "2026-11-16T09:00:00+01:00"},
            "end": {"dateTime": "2026-11-16T09:15:00+01:00"},
            "recurrence": ["RRULE:FREQ=FORTNIGHTLY"]});
        let mut fine = with_uid(standup(), "s2");
        fine["start"] = json!({"dateTime": "2026-11-16T09:00:00+01:00"});
        fine["end"] = json!({"dateTime": "2026-11-16T09:15:00+01:00"});
        let (mut s, keys) = store(&[ACCOUNT, "work"], vec![odd]);
        sync(&mut s, keys[1], vec![fine]);
        let o = week(&s, &keys);
        let first = &o.items[0];
        assert_eq!(first.id, "standup_20261116T080000Z");
        assert!(!first.unexpanded_series);
        assert!(first.copies[0].unexpanded_series);
    }

    #[test]
    fn a_copy_the_account_did_not_decline_is_preferred() {
        let mut mine = with_uid(lunch(), "u9");
        mine["attendees"] = json!([{"email": ACCOUNT, "self": true, "responseStatus": "declined"}]);
        let mut other = with_uid(lunch(), "u9");
        other["id"] = json!("lunch-work");
        other["attendees"] = json!([{"email": "w@x", "self": true, "responseStatus": "accepted"}]);
        let (mut s, keys) = store(&[ACCOUNT, "work"], vec![mine]);
        sync(&mut s, keys[1], vec![other]);
        let o = week(&s, &keys);
        assert_eq!(ids(&o), ["lunch-work"]);
        assert!(!o.items[0].declined);
        assert!(o.items[0].copies[0].declined);
        // Declined on the only copy: it stays, marked.
        let o = week(&s, &keys[..1]);
        assert!(o.items[0].declined);
    }

    #[test]
    fn the_users_choice_overrides_googles_grid() {
        // The test calendars are not selected in Google's grid.
        let (mut s, keys) = store(&[ACCOUNT, "work"], vec![]);
        assert!(shown_calendars(&s.calendars().unwrap()).is_empty());
        s.set_calendar_shown(keys[0], Some(true)).unwrap();
        s.set_calendar_shown(keys[1], Some(true)).unwrap();
        assert_eq!(shown_calendars(&s.calendars().unwrap()).len(), 2);
        s.set_calendar_shown(keys[0], Some(false)).unwrap();
        assert_eq!(shown_calendars(&s.calendars().unwrap()), [keys[1]]);
    }
}
