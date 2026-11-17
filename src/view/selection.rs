//! Which events are selected, and the moves between them: `N` and `B`
//! step through the events in time order, `X` toggles the event under the
//! mouse, `Shift`/`Ctrl`-click adds or removes one, `Shift`-drag selects
//! the timed events inside a box, `Ctrl+A` selects all that the period
//! shows. Edits (move, delete, copy) act on the selection.
//!
//! An occurrence is named by its calendar and its id ([`EventKey`]): a
//! single event's or an exception's id, or Google's id of a generated
//! instance (`<master>_<start>`), which is unique within the calendar.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::grid::in_all_day_lane;
use super::occurrence::Occurrence;
use super::period::start_of_day;
use crate::event::EventTime;
use crate::store::CalendarKey;

/// An occurrence on screen, by calendar and id.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EventKey {
    pub cal: CalendarKey,
    pub id: String,
}

impl EventKey {
    pub fn of(o: &Occurrence) -> Self {
        Self {
            cal: o.cal,
            id: o.id.clone(),
        }
    }

    pub fn is(&self, o: &Occurrence) -> bool {
        self.cal == o.cal && self.id == o.id
    }
}

/// The selected events, in the order they were selected (the last is the
/// one `N` and `B` step from).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Selection {
    keys: Vec<EventKey>,
}

impl Selection {
    pub fn is_empty(&self) -> bool {
        self.keys.is_empty()
    }

    pub fn len(&self) -> usize {
        self.keys.len()
    }

    pub fn keys(&self) -> &[EventKey] {
        &self.keys
    }

    pub fn contains(&self, o: &Occurrence) -> bool {
        self.keys.iter().any(|k| k.is(o))
    }

    /// The one selected last.
    pub fn last(&self) -> Option<&EventKey> {
        self.keys.last()
    }

    pub fn clear(&mut self) {
        self.keys.clear();
    }

    /// Selects `key` alone.
    pub fn only(&mut self, key: EventKey) {
        self.keys = vec![key];
    }

    /// Adds `key`, or removes it when it is selected already.
    pub fn toggle(&mut self, key: EventKey) {
        match self.keys.iter().position(|k| *k == key) {
            Some(at) => {
                self.keys.remove(at);
            }
            None => self.keys.push(key),
        }
    }

    /// Removes `key` when it is selected.
    pub fn toggle_off(&mut self, key: &EventKey) {
        self.keys.retain(|k| k != key);
    }

    /// Selects exactly `keys`, in that order.
    pub fn set(&mut self, keys: Vec<EventKey>) {
        self.keys = keys;
        self.keys.dedup();
    }

    /// Adds `keys` that are not selected yet.
    pub fn extend(&mut self, keys: impl IntoIterator<Item = EventKey>) {
        for key in keys {
            if !self.keys.contains(&key) {
                self.keys.push(key);
            }
        }
    }

    /// Forgets events `items` no longer has (deleted, or out of the loaded
    /// range).
    pub fn retain_in(&mut self, items: &[Occurrence]) {
        self.keys.retain(|k| items.iter().any(|o| k.is(o)));
    }
}

/// The event `N` (`forward`) or `B` selects: the next or previous one in
/// time order from the last selected, or, with nothing selected, the
/// first that starts at or after `now` (the last that starts before it).
/// `items` is in time order, as [`super::occurrence::occurrences`] gives
/// it. `None` past the ends.
pub fn step(
    items: &[Occurrence],
    selection: &Selection,
    now: Timestamp,
    zone: &TimeZone,
    forward: bool,
) -> Option<EventKey> {
    let order = sorted(items, zone);
    let at = selection
        .last()
        .and_then(|key| order.iter().position(|&i| key.is(&items[i])));
    let next = match (at, forward) {
        (Some(at), true) => order.get(at + 1),
        (Some(at), false) => at.checked_sub(1).and_then(|at| order.get(at)),
        (None, true) => order.iter().find(|&&i| items[i].start(zone) >= now),
        (None, false) => order.iter().rev().find(|&&i| items[i].start(zone) < now),
    };
    next.map(|&i| EventKey::of(&items[i]))
}

/// Indexes of `items` by start, then by position (all-day before timed
/// at the same instant, as loaded).
fn sorted(items: &[Occurrence], zone: &TimeZone) -> Vec<usize> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&i| (items[i].start(zone), i));
    order
}

/// The events of `items` on the days `first..=last` (in either order),
/// all-day ones included: what `Ctrl+A` selects for a shown period.
pub fn on_days(items: &[Occurrence], first: Date, last: Date, zone: &TimeZone) -> Vec<EventKey> {
    let (first, last) = if first <= last {
        (first, last)
    } else {
        (last, first)
    };
    let from = start_of_day(first, zone);
    let to = start_of_day(last.tomorrow().unwrap_or(last), zone);
    let mut order = sorted(items, zone);
    order.retain(|&i| overlaps(&items[i], from, to, first, last));
    order.into_iter().map(|i| EventKey::of(&items[i])).collect()
}

/// The timed events inside a box drawn on the grid from `(day, minute)`
/// to `(day, minute)`, corners in either order: on each day the box
/// covers, those that overlap its minutes (wall clock in `zone`).
pub fn in_box(
    items: &[Occurrence],
    a: (Date, f64),
    b: (Date, f64),
    zone: &TimeZone,
) -> Vec<EventKey> {
    let (first, last) = if a.0 <= b.0 { (a.0, b.0) } else { (b.0, a.0) };
    let (low, high) = (a.1.min(b.1), a.1.max(b.1));
    let mut order = sorted(items, zone);
    order.retain(|&i| {
        let o = &items[i];
        if in_all_day_lane(&o.time) {
            return false;
        }
        let EventTime::Timed { start, end, .. } = o.time else {
            return false;
        };
        let mut day = first;
        loop {
            let midnight = start_of_day(day, zone);
            let minute = |m: f64| {
                midnight
                    .checked_add(jiff::SignedDuration::from_secs_f64(m * 60.0))
                    .unwrap_or(midnight)
            };
            let (from, to) = (minute(low), minute(high));
            // A box of no height still catches the event under it.
            if start < to.max(from + jiff::SignedDuration::from_secs(1)) && end > from {
                return true;
            }
            if day >= last {
                return false;
            }
            match day.tomorrow() {
                Ok(next) => day = next,
                Err(_) => return false,
            }
        }
    });
    order.into_iter().map(|i| EventKey::of(&items[i])).collect()
}

/// Whether `o` happens in `[from, to)` (the days `first..=last`).
fn overlaps(o: &Occurrence, from: Timestamp, to: Timestamp, first: Date, last: Date) -> bool {
    match o.time {
        EventTime::Timed { start, end, .. } => start < to && (end > from || start >= from),
        EventTime::AllDay { start, end } => start <= last && end > first,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Status;
    use jiff::civil::date;

    fn prague() -> TimeZone {
        TimeZone::get("Europe/Prague").unwrap()
    }

    fn timed(id: &str, start: &str, end: &str) -> Occurrence {
        let at = |s: &str| {
            date(2026, 11, s[..2].parse().unwrap())
                .at(s[3..5].parse().unwrap(), s[6..8].parse().unwrap(), 0, 0)
                .to_zoned(prague())
                .unwrap()
                .timestamp()
        };
        occurrence(
            id,
            EventTime::Timed {
                start: at(start),
                end: at(end),
                start_zone: None,
                end_zone: None,
            },
        )
    }

    fn occurrence(id: &str, time: EventTime) -> Occurrence {
        Occurrence {
            cal: CalendarKey::for_test(1),
            id: id.into(),
            master_id: None,
            original_start: None,
            status: Status::Confirmed,
            summary: Some(id.into()),
            time,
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

    fn key(id: &str) -> EventKey {
        EventKey {
            cal: CalendarKey::for_test(1),
            id: id.into(),
        }
    }

    fn week() -> Vec<Occurrence> {
        vec![
            occurrence(
                "trip",
                EventTime::AllDay {
                    start: date(2026, 11, 17),
                    end: date(2026, 11, 19),
                },
            ),
            timed("a", "16 09:00", "16 10:00"),
            timed("b", "16 11:00", "16 12:00"),
            timed("c", "17 09:30", "17 10:00"),
            timed("night", "17 23:00", "18 01:00"),
        ]
    }

    #[test]
    fn toggling_adds_and_removes_and_only_replaces() {
        let mut s = Selection::default();
        s.toggle(key("a"));
        s.toggle(key("b"));
        assert_eq!(s.keys(), [key("a"), key("b")]);
        s.toggle(key("a"));
        assert_eq!(s.keys(), [key("b")]);
        s.only(key("c"));
        assert_eq!(s.keys(), [key("c")]);
        s.extend([key("c"), key("a")]);
        assert_eq!(s.keys(), [key("c"), key("a")]);
        s.retain_in(&week()[..2]);
        assert_eq!(s.keys(), [key("a")]);
    }

    #[test]
    fn n_and_b_step_in_time_order_from_the_last_selected_or_from_now() {
        let items = week();
        let z = prague();
        let now = date(2026, 11, 16)
            .at(10, 30, 0, 0)
            .to_zoned(z.clone())
            .unwrap()
            .timestamp();
        let none = Selection::default();
        assert_eq!(step(&items, &none, now, &z, true), Some(key("b")));
        assert_eq!(step(&items, &none, now, &z, false), Some(key("a")));
        let mut s = Selection::default();
        s.only(key("b"));
        assert_eq!(
            step(&items, &s, now, &z, true),
            Some(key("trip")),
            "the all-day trip starts at midnight on the 17th"
        );
        s.only(key("trip"));
        assert_eq!(step(&items, &s, now, &z, true), Some(key("c")));
        s.only(key("night"));
        assert_eq!(step(&items, &s, now, &z, true), None);
        s.only(key("a"));
        assert_eq!(step(&items, &s, now, &z, false), None);
    }

    #[test]
    fn ctrl_a_takes_the_days_shown() {
        let items = week();
        let z = prague();
        let monday = date(2026, 11, 16);
        assert_eq!(on_days(&items, monday, monday, &z), [key("a"), key("b")]);
        assert_eq!(
            on_days(&items, date(2026, 11, 18), date(2026, 11, 18), &z),
            [key("trip"), key("night")],
            "the trip's last day and the night's morning"
        );
    }

    #[test]
    fn a_box_takes_the_timed_events_it_touches_on_each_day() {
        let items = week();
        let z = prague();
        let (mon, tue, wed) = (date(2026, 11, 16), date(2026, 11, 17), date(2026, 11, 18));
        // 09:45 to 11:15 on Monday and Tuesday.
        assert_eq!(
            in_box(&items, (tue, 675.0), (mon, 585.0), &z),
            [key("a"), key("b"), key("c")]
        );
        assert_eq!(
            in_box(&items, (mon, 600.0), (mon, 660.0), &z),
            Vec::<EventKey>::new(),
            "10:00 to 11:00 touches neither"
        );
        assert_eq!(
            in_box(&items, (wed, 30.0), (wed, 30.0), &z),
            [key("night")],
            "a click-sized box"
        );
        assert!(
            in_box(&items, (tue, 0.0), (tue, 1440.0), &z)
                .iter()
                .all(|k| k.id != "trip"),
            "never all-day events"
        );
    }
}
