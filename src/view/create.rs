//! Creating an event, before it is sent: where a click or a drag on the
//! grid puts it, the default calendar it goes to, and the body Google gets.
//!
//! Times snap to [`SNAP_MINUTES`] on the wall clock of the view's zone. A
//! click makes a [`DEFAULT_MINUTES`] event from the slot clicked; a drag
//! spans the slots it covered, across days too; a click in the all-day lane
//! makes an all-day event. `C` makes one at the next free quarter hour
//! today, or at 09:00 on the period's first day when today is not shown.

use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use serde_json::{Value, json};

use crate::store::CalendarKey;

pub const SNAP_MINUTES: i64 = 15;
pub const DEFAULT_MINUTES: i64 = 30;
const DAY_MINUTES: i64 = 24 * 60;
/// Where `C` puts an event on a day that is not today.
const MORNING_MINUTE: i64 = 9 * 60;

/// When a new event happens.
#[derive(Debug, Clone, PartialEq)]
pub enum DraftTime {
    Timed {
        start: Zoned,
        end: Zoned,
    },
    /// `end` is exclusive: a one-day event on 24 December ends on the 25th.
    AllDay {
        start: Date,
        end: Date,
    },
}

/// The wall-clock minute of the day at `y_px` from the top of a day
/// column, snapped down to the slot it falls in.
pub fn minute_at(y_px: f32, hour_px: f32) -> i64 {
    if !hour_px.is_finite() || hour_px <= 0.0 || !y_px.is_finite() {
        return 0;
    }
    let minute = (f64::from(y_px) / f64::from(hour_px) * 60.0).floor() as i64;
    (minute.div_euclid(SNAP_MINUTES) * SNAP_MINUTES).clamp(0, DAY_MINUTES - SNAP_MINUTES)
}

/// `minute` (0 to 1440) of `day` in `zone`; 1440 is the next midnight. A
/// time the zone skips is read as the moment after the gap.
fn wall(day: Date, minute: i64, zone: &TimeZone) -> Option<Zoned> {
    let (day, minute) = if minute >= DAY_MINUTES {
        (day.tomorrow().ok()?, minute - DAY_MINUTES)
    } else {
        (day, minute.max(0))
    };
    let time = Time::new(
        i8::try_from(minute / 60).ok()?,
        i8::try_from(minute % 60).ok()?,
        0,
        0,
    )
    .ok()?;
    day.to_datetime(time).to_zoned(zone.clone()).ok()
}

/// A click on `day` at `minute`: [`DEFAULT_MINUTES`] from that slot.
pub fn at_click(day: Date, minute: i64, zone: &TimeZone) -> Option<DraftTime> {
    let minute = minute.clamp(0, DAY_MINUTES - SNAP_MINUTES);
    let start = wall(day, minute, zone)?;
    let end = start.checked_add(DEFAULT_MINUTES.minutes()).ok()?;
    Some(DraftTime::Timed { start, end })
}

/// A drag from slot `a` to slot `b` (either order, across days): from the
/// earlier slot's start to the later slot's end.
pub fn from_drag(a: (Date, i64), b: (Date, i64), zone: &TimeZone) -> Option<DraftTime> {
    let (first, last) = if a <= b { (a, b) } else { (b, a) };
    let start = wall(first.0, first.1, zone)?;
    let end = wall(last.0, last.1 + SNAP_MINUTES, zone)?;
    // Across a fall-back hour the later slot can come out earlier.
    let end = if end <= start {
        start.checked_add(SNAP_MINUTES.minutes()).ok()?
    } else {
        end
    };
    Some(DraftTime::Timed { start, end })
}

/// All-day from `a` to `b`, both days included, in either order.
pub fn all_day(a: Date, b: Date) -> Option<DraftTime> {
    let (start, last) = if a <= b { (a, b) } else { (b, a) };
    Some(DraftTime::AllDay {
        start,
        end: last.tomorrow().ok()?,
    })
}

/// `C`: today at the next quarter hour after `now` (at least five minutes
/// ahead), or at 09:00 on `first_shown` when today is not on screen.
pub fn at_key(
    now: Timestamp,
    zone: &TimeZone,
    today_shown: bool,
    first_shown: Date,
) -> Option<DraftTime> {
    if !today_shown {
        return at_click(first_shown, MORNING_MINUTE, zone);
    }
    let here = now.to_zoned(zone.clone());
    let minute = i64::from(here.hour()) * 60 + i64::from(here.minute()) + 5;
    let slot = (minute + SNAP_MINUTES - 1).div_euclid(SNAP_MINUTES) * SNAP_MINUTES;
    if slot > DAY_MINUTES - SNAP_MINUTES {
        // Too late today: tomorrow morning.
        return at_click(here.date().tomorrow().ok()?, MORNING_MINUTE, zone);
    }
    at_click(here.date(), slot, zone)
}

/// The body of `events.insert` for a new event. Timed events carry the
/// wall-clock time and the zone's IANA name, so Google keeps the event at
/// that local time across summer time; a zone without a name (a bare
/// system offset) sends the instant with its offset.
pub fn to_google(time: &DraftTime, title: &str) -> Value {
    let point = |z: &Zoned| match z.time_zone().iana_name() {
        Some(name) => json!({
            "dateTime": z.datetime().strftime("%Y-%m-%dT%H:%M:%S").to_string(),
            "timeZone": name,
        }),
        None => json!({"dateTime": z.strftime("%Y-%m-%dT%H:%M:%S%:z").to_string()}),
    };
    let mut body = match time {
        DraftTime::Timed { start, end } => json!({"start": point(start), "end": point(end)}),
        DraftTime::AllDay { start, end } => json!({
            "start": {"date": start.to_string()},
            "end": {"date": end.to_string()},
        }),
    };
    let title = title.trim();
    if !title.is_empty() {
        body["summary"] = Value::String(title.to_owned());
    }
    body
}

/// What [`default_calendar`] needs to know of a calendar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub key: CalendarKey,
    pub is_default: bool,
    pub is_primary: bool,
    pub can_write: bool,
}

/// Where a new event goes: the calendar the user made the default, else
/// the first account's primary calendar, else the first calendar that
/// takes new events. `None` when no calendar does. `candidates` are in
/// the sidebar's order.
pub fn default_calendar(candidates: &[Candidate]) -> Option<CalendarKey> {
    let writable = || candidates.iter().filter(|c| c.can_write);
    writable()
        .find(|c| c.is_default)
        .or_else(|| writable().find(|c| c.is_primary))
        .or_else(|| writable().next())
        .map(|c| c.key)
}

#[cfg(test)]
mod tests {
    use jiff::civil::date;

    use super::*;

    fn prague() -> TimeZone {
        TimeZone::get("Europe/Prague").unwrap()
    }

    fn times(d: &DraftTime) -> (String, String) {
        match d {
            DraftTime::Timed { start, end } => (
                start.strftime("%F %H:%M").to_string(),
                end.strftime("%F %H:%M").to_string(),
            ),
            DraftTime::AllDay { start, end } => (start.to_string(), end.to_string()),
        }
    }

    #[test]
    fn a_position_snaps_down_to_its_quarter() {
        assert_eq!(minute_at(0.0, 48.0), 0);
        assert_eq!(minute_at(48.0 * 9.0 + 11.0, 48.0), 9 * 60);
        assert_eq!(minute_at(48.0 * 9.0 + 13.0, 48.0), 9 * 60 + 15);
        assert_eq!(minute_at(-5.0, 48.0), 0);
        assert_eq!(minute_at(48.0 * 30.0, 48.0), DAY_MINUTES - SNAP_MINUTES);
        assert_eq!(minute_at(f32::NAN, 48.0), 0);
        assert_eq!(minute_at(10.0, 0.0), 0);
    }

    #[test]
    fn a_click_makes_half_an_hour_even_at_the_end_of_the_day() {
        let d = at_click(date(2026, 11, 17), 9 * 60, &prague()).unwrap();
        assert_eq!(
            times(&d),
            ("2026-11-17 09:00".into(), "2026-11-17 09:30".into())
        );
        let late = at_click(date(2026, 11, 17), 23 * 60 + 45, &prague()).unwrap();
        assert_eq!(times(&late).1, "2026-11-18 00:15");
    }

    #[test]
    fn a_drag_spans_its_slots_in_either_direction_and_across_days() {
        let z = prague();
        let d = from_drag(
            (date(2026, 11, 17), 10 * 60),
            (date(2026, 11, 17), 9 * 60),
            &z,
        )
        .unwrap();
        assert_eq!(
            times(&d),
            ("2026-11-17 09:00".into(), "2026-11-17 10:15".into())
        );
        let d = from_drag((date(2026, 11, 17), 22 * 60), (date(2026, 11, 18), 60), &z).unwrap();
        assert_eq!(
            times(&d),
            ("2026-11-17 22:00".into(), "2026-11-18 01:15".into())
        );
        let d = from_drag(
            (date(2026, 11, 17), 23 * 60 + 45),
            (date(2026, 11, 17), 23 * 60 + 45),
            &z,
        )
        .unwrap();
        assert_eq!(
            times(&d).1,
            "2026-11-18 00:00",
            "the last slot ends at midnight"
        );
    }

    #[test]
    fn a_click_in_the_skipped_hour_starts_after_the_gap() {
        // 2026-03-29, Prague skips 02:00-03:00.
        let d = at_click(date(2026, 3, 29), 2 * 60 + 15, &prague()).unwrap();
        let DraftTime::Timed { start, end } = &d else {
            panic!()
        };
        assert_eq!(start.strftime("%H:%M %Z").to_string(), "03:15 CEST");
        assert_eq!(end.duration_since(start).as_mins(), 30);
    }

    #[test]
    fn all_day_ends_the_day_after_its_last() {
        let d = all_day(date(2026, 12, 25), date(2026, 12, 24)).unwrap();
        assert_eq!(times(&d), ("2026-12-24".into(), "2026-12-26".into()));
    }

    #[test]
    fn c_picks_the_next_quarter_or_a_morning() {
        let z = prague();
        let now: Timestamp = "2026-11-17T09:07:00Z".parse().unwrap(); // 10:07 in Prague
        let d = at_key(now, &z, true, date(2026, 11, 16)).unwrap();
        assert_eq!(times(&d).0, "2026-11-17 10:15");
        let d = at_key(now, &z, false, date(2026, 12, 1)).unwrap();
        assert_eq!(times(&d).0, "2026-12-01 09:00");
        let late: Timestamp = "2026-11-17T22:50:00Z".parse().unwrap(); // 23:50
        assert_eq!(
            times(&at_key(late, &z, true, date(2026, 11, 16)).unwrap()).0,
            "2026-11-18 09:00"
        );
    }

    #[test]
    fn the_body_says_the_wall_clock_and_the_zone() {
        let d = at_click(date(2026, 11, 17), 9 * 60, &prague()).unwrap();
        assert_eq!(
            to_google(&d, "  Lunch "),
            json!({
                "summary": "Lunch",
                "start": {"dateTime": "2026-11-17T09:00:00", "timeZone": "Europe/Prague"},
                "end": {"dateTime": "2026-11-17T09:30:00", "timeZone": "Europe/Prague"},
            })
        );
        let fixed = TimeZone::fixed(jiff::tz::offset(2));
        let d = at_click(date(2026, 11, 17), 9 * 60, &fixed).unwrap();
        assert_eq!(
            to_google(&d, "")["start"],
            json!({"dateTime": "2026-11-17T09:00:00+02:00"})
        );
        assert!(to_google(&d, " ").get("summary").is_none());
        let d = all_day(date(2026, 12, 24), date(2026, 12, 24)).unwrap();
        assert_eq!(
            to_google(&d, "Christmas Eve"),
            json!({"summary": "Christmas Eve", "start": {"date": "2026-12-24"},
                "end": {"date": "2026-12-25"}})
        );
    }

    #[test]
    fn the_default_calendar_is_chosen_in_order() {
        let c = |k: i64, is_default, is_primary, can_write| Candidate {
            key: CalendarKey::for_test(k),
            is_default,
            is_primary,
            can_write,
        };
        assert_eq!(
            default_calendar(&[c(1, false, true, true), c(2, true, false, true)]),
            Some(CalendarKey::for_test(2))
        );
        // A default that no longer takes events is passed over.
        assert_eq!(
            default_calendar(&[
                c(1, false, false, true),
                c(2, true, false, false),
                c(3, false, true, true)
            ]),
            Some(CalendarKey::for_test(3))
        );
        assert_eq!(
            default_calendar(&[c(1, false, false, false), c(2, false, false, true)]),
            Some(CalendarKey::for_test(2))
        );
        assert_eq!(default_calendar(&[c(1, true, true, false)]), None);
    }
}
