//! The agenda: the shown days as a list, each day with its events.
//!
//! An event is listed on every day it covers in the view's zone (a
//! three-day trip on each of the three days; a timed event that ends at
//! midnight not on the next day). All-day events come first, then the
//! timed ones by start, then by end.

use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::occurrence::Occurrence;
use super::period::start_of_day;
use crate::event::EventTime;

/// Each of `days` with the indices of `items` on it; days without events
/// are left out.
pub fn by_day(items: &[Occurrence], days: &[Date], zone: &TimeZone) -> Vec<(Date, Vec<usize>)> {
    days.iter()
        .filter_map(|&day| {
            let from = start_of_day(day, zone);
            let to = start_of_day(day.tomorrow().ok()?, zone);
            let mut on: Vec<usize> = items
                .iter()
                .enumerate()
                .filter(|(_, o)| match &o.time {
                    EventTime::AllDay { start, end } => *start <= day && day < *end,
                    EventTime::Timed { start, end, .. } => {
                        *start < to && (from < *end || (start == end && *start >= from))
                    }
                })
                .map(|(i, _)| i)
                .collect();
            on.sort_by_key(|&i| {
                let o = &items[i];
                match &o.time {
                    EventTime::AllDay { .. } => (0, o.start(zone), o.start(zone)),
                    EventTime::Timed { start, end, .. } => (1, *start, *end),
                }
            });
            (!on.is_empty()).then_some((day, on))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::occurrence::Occurrence;
    use jiff::civil::date;

    fn timed(id: &str, s: &str, e: &str) -> Occurrence {
        let mut o = Occurrence::for_test(id);
        o.time = EventTime::Timed {
            start: s.parse().unwrap(),
            end: e.parse().unwrap(),
            start_zone: None,
            end_zone: None,
        };
        o
    }

    fn all_day(id: &str, s: Date, e: Date) -> Occurrence {
        let mut o = Occurrence::for_test(id);
        o.time = EventTime::AllDay { start: s, end: e };
        o
    }

    #[test]
    fn events_are_listed_on_each_day_they_cover() {
        let zone = TimeZone::get("Europe/Prague").unwrap();
        let items = vec![
            timed("late", "2026-11-17T15:00:00Z", "2026-11-17T16:00:00Z"),
            // 23:00 to 00:00 Prague: the 17th only.
            timed(
                "to-midnight",
                "2026-11-17T22:00:00Z",
                "2026-11-17T23:00:00Z",
            ),
            all_day("trip", date(2026, 11, 17), date(2026, 11, 20)),
            timed("early", "2026-11-17T08:00:00Z", "2026-11-17T09:00:00Z"),
            timed("over-night", "2026-11-18T22:00:00Z", "2026-11-19T06:00:00Z"),
        ];
        let days = [
            date(2026, 11, 17),
            date(2026, 11, 18),
            date(2026, 11, 19),
            date(2026, 11, 20),
        ];
        let got: Vec<(Date, Vec<&str>)> = by_day(&items, &days, &zone)
            .into_iter()
            .map(|(d, on)| (d, on.iter().map(|&i| items[i].id.as_str()).collect()))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    date(2026, 11, 17),
                    vec!["trip", "early", "late", "to-midnight"]
                ),
                (date(2026, 11, 18), vec!["trip", "over-night"]),
                (date(2026, 11, 19), vec!["trip", "over-night"]),
            ]
        );
    }
}
