//! Which days a view shows, and how it moves through time.
//!
//! A [`Period`] is what fills the window: 1–9 consecutive days starting on
//! any day, a week starting on the configured first day of the week, or a
//! month shown as the whole weeks that cover it. Moving forward or back
//! steps by one period (`J` / `K`); switching the kind keeps the user where
//! they are: on today when today is visible, else on the period's first day.
//!
//! Everything here is civil dates; [`Period::bounds`] turns them into the
//! instants the store is queried with, in the view's zone.

use jiff::Timestamp;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;

/// The most days the day view can show side by side.
pub const MAX_DAYS: u8 = 9;

/// What a view shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViewKind {
    /// 1–9 days from any start day.
    Days(u8),
    /// Seven days from the first day of the week.
    Week,
    /// A month, as the whole weeks that cover it.
    Month,
}

impl ViewKind {
    /// `n` days, clamped to `1..=MAX_DAYS`.
    pub fn days(n: u8) -> Self {
        ViewKind::Days(n.clamp(1, MAX_DAYS))
    }

    /// Whether the view is a time grid (hours down, days across), as
    /// opposed to the month's grid of day cells.
    pub fn is_time_grid(self) -> bool {
        !matches!(self, ViewKind::Month)
    }
}

/// The days one view shows; see the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Period {
    kind: ViewKind,
    /// The first day of the period: its first column, the week's first
    /// day, or the 1st of the month.
    start: Date,
    week_start: Weekday,
}

impl Period {
    /// The period of `kind` that contains `date`: for a few days, the
    /// period that starts on it.
    pub fn containing(kind: ViewKind, date: Date, week_start: Weekday) -> Self {
        let kind = match kind {
            ViewKind::Days(n) => ViewKind::days(n),
            other => other,
        };
        let start = match kind {
            ViewKind::Days(_) => date,
            ViewKind::Week => start_of_week(date, week_start),
            ViewKind::Month => date.first_of_month(),
        };
        Self {
            kind,
            start,
            week_start,
        }
    }

    pub fn kind(&self) -> ViewKind {
        self.kind
    }

    /// The first day of the period (for a month, the 1st).
    pub fn start(&self) -> Date {
        self.start
    }

    pub fn week_start(&self) -> Weekday {
        self.week_start
    }

    /// The first day on screen: for a month, the first day of the week
    /// that contains the 1st.
    pub fn first_day(&self) -> Date {
        match self.kind {
            ViewKind::Month => start_of_week(self.start, self.week_start),
            _ => self.start,
        }
    }

    /// The day after the last day on screen.
    pub fn end_day(&self) -> Date {
        match self.kind {
            ViewKind::Days(n) => add_days(self.start, i64::from(n)),
            ViewKind::Week => add_days(self.start, 7),
            ViewKind::Month => add_days(
                start_of_week(self.start.last_of_month(), self.week_start),
                7,
            ),
        }
    }

    /// Every day on screen, in order.
    pub fn days(&self) -> Vec<Date> {
        let (first, end) = (self.first_day(), self.end_day());
        let mut out = Vec::new();
        let mut d = first;
        while d < end {
            out.push(d);
            match d.tomorrow() {
                Ok(next) => d = next,
                Err(_) => break,
            }
        }
        out
    }

    /// The month's rows of seven days; for a time grid, its days as one row.
    pub fn weeks(&self) -> Vec<Vec<Date>> {
        let days = self.days();
        match self.kind {
            ViewKind::Month => days.chunks(7).map(<[Date]>::to_vec).collect(),
            _ => vec![days],
        }
    }

    /// Whether `date` belongs to the period: for a month, to the month
    /// itself, not the neighbouring days that fill its first and last week.
    pub fn contains(&self, date: Date) -> bool {
        match self.kind {
            ViewKind::Month => {
                date.year() == self.start.year() && date.month() == self.start.month()
            }
            _ => self.start <= date && date < self.end_day(),
        }
    }

    /// The period `n` steps later (earlier when negative).
    pub fn shift(&self, n: i32) -> Self {
        let start = match self.kind {
            ViewKind::Days(k) => add_days(self.start, i64::from(n) * i64::from(k)),
            // Realigned: a week saturating at the end of time still
            // starts on the first day of a week.
            ViewKind::Week => {
                start_of_week(add_days(self.start, i64::from(n) * 7), self.week_start)
            }
            ViewKind::Month => jiff::Span::new()
                .try_months(n)
                .ok()
                .and_then(|span| self.start.checked_add(span).ok())
                .map(Date::first_of_month)
                .unwrap_or(if n < 0 {
                    Date::MIN.first_of_month()
                } else {
                    Date::MAX.first_of_month()
                }),
        };
        Self { start, ..*self }
    }

    pub fn next(&self) -> Self {
        self.shift(1)
    }

    pub fn prev(&self) -> Self {
        self.shift(-1)
    }

    /// The same place shown as `kind`: anchored on today when today is
    /// visible, else on the period's first day.
    pub fn switch(&self, kind: ViewKind, today: Date) -> Self {
        let anchor = if self.contains(today) {
            today
        } else {
            self.start
        };
        Self::containing(kind, anchor, self.week_start)
    }

    /// The period of the same kind that contains today. A few days start
    /// on today, so today is the first column.
    pub fn today(&self, today: Date) -> Self {
        Self::containing(self.kind, today, self.week_start)
    }

    /// The instants from the start of the first day on screen to the start
    /// of the day after the last, in `zone`: the range the store and the
    /// series expansion are asked for.
    pub fn bounds(&self, zone: &TimeZone) -> (Timestamp, Timestamp) {
        (
            start_of_day(self.first_day(), zone),
            start_of_day(self.end_day(), zone),
        )
    }

    /// The header's title: "November 2026", "November – December 2026",
    /// "December 2026 – January 2027". A month view names its month.
    pub fn title(&self) -> String {
        if self.kind == ViewKind::Month {
            return self.start.strftime("%B %Y").to_string();
        }
        let first = self.start;
        let last = self.end_day().yesterday().unwrap_or(first).max(first);
        if (first.year(), first.month()) == (last.year(), last.month()) {
            first.strftime("%B %Y").to_string()
        } else if first.year() == last.year() {
            format!("{} – {}", first.strftime("%B"), last.strftime("%B %Y"))
        } else {
            format!("{} – {}", first.strftime("%B %Y"), last.strftime("%B %Y"))
        }
    }
}

/// The first day of the week that contains `date`.
pub fn start_of_week(date: Date, week_start: Weekday) -> Date {
    add_days(date, -i64::from(date.weekday().since(week_start)))
}

/// The instant a civil day begins in `zone` (the first instant that
/// exists, on a day whose midnight a DST change skips).
pub fn start_of_day(date: Date, zone: &TimeZone) -> Timestamp {
    date.to_zoned(zone.clone())
        .and_then(|z| z.start_of_day())
        .map(|z| z.timestamp())
        .unwrap_or_else(|_| {
            if date <= Date::MIN {
                Timestamp::MIN
            } else {
                Timestamp::MAX
            }
        })
}

/// `date` plus `n` days, saturating at the ends of the calendar.
pub fn add_days(date: Date, n: i64) -> Date {
    jiff::Span::new()
        .try_days(n)
        .ok()
        .and_then(|span| date.checked_add(span).ok())
        .unwrap_or(if n < 0 { Date::MIN } else { Date::MAX })
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    const MON: Weekday = Weekday::Monday;

    fn prague() -> TimeZone {
        TimeZone::get("Europe/Prague").unwrap()
    }

    #[test]
    fn a_week_starts_on_the_configured_day() {
        // Sunday 2026-11-15.
        let p = Period::containing(ViewKind::Week, date(2026, 11, 15), MON);
        assert_eq!(p.start(), date(2026, 11, 9));
        assert_eq!(p.end_day(), date(2026, 11, 16));
        let p = Period::containing(ViewKind::Week, date(2026, 11, 15), Weekday::Sunday);
        assert_eq!(p.start(), date(2026, 11, 15));
        assert_eq!(p.days().len(), 7);
    }

    #[test]
    fn a_few_days_start_on_the_given_day_and_step_by_their_length() {
        let p = Period::containing(ViewKind::Days(3), date(2026, 11, 15), MON);
        assert_eq!(
            p.days(),
            [date(2026, 11, 15), date(2026, 11, 16), date(2026, 11, 17)]
        );
        assert_eq!(p.next().start(), date(2026, 11, 18));
        assert_eq!(p.prev().start(), date(2026, 11, 12));
        assert_eq!(p.shift(-2).start(), date(2026, 11, 9));
    }

    #[test]
    fn days_are_clamped_to_one_through_nine() {
        assert_eq!(ViewKind::days(0), ViewKind::Days(1));
        assert_eq!(ViewKind::days(12), ViewKind::Days(9));
        let p = Period::containing(ViewKind::Days(20), date(2026, 1, 1), MON);
        assert_eq!(p.days().len(), 9);
    }

    #[test]
    fn a_month_covers_whole_weeks() {
        // November 2026: Sunday the 1st, Monday the 30th.
        let p = Period::containing(ViewKind::Month, date(2026, 11, 15), MON);
        assert_eq!(p.start(), date(2026, 11, 1));
        assert_eq!(p.first_day(), date(2026, 10, 26));
        assert_eq!(p.end_day(), date(2026, 12, 7));
        let weeks = p.weeks();
        assert_eq!(weeks.len(), 6);
        assert!(weeks.iter().all(|w| w.len() == 7));
        // February 2027 fills exactly four weeks from Monday the 1st.
        let feb = Period::containing(ViewKind::Month, date(2027, 2, 10), MON);
        assert_eq!(feb.weeks().len(), 4);
        assert!(p.contains(date(2026, 11, 30)));
        assert!(
            !p.contains(date(2026, 12, 1)),
            "a filler day is not the month"
        );
    }

    #[test]
    fn months_step_from_the_first() {
        let p = Period::containing(ViewKind::Month, date(2027, 1, 31), MON);
        assert_eq!(p.next().start(), date(2027, 2, 1));
        assert_eq!(p.shift(-2).start(), date(2026, 11, 1));
    }

    #[test]
    fn switching_keeps_today_when_it_is_visible() {
        let today = date(2026, 11, 18); // Wednesday
        let week = Period::containing(ViewKind::Week, today, MON);
        assert_eq!(week.switch(ViewKind::Days(1), today).start(), today);
        assert_eq!(
            week.switch(ViewKind::Month, today).start(),
            date(2026, 11, 1)
        );
        // Not visible: the period's first day.
        let later = week.shift(3);
        assert_eq!(
            later.switch(ViewKind::Days(2), today).start(),
            date(2026, 12, 7)
        );
        // Month → week anchors on the 1st when today is elsewhere.
        let december = Period::containing(ViewKind::Month, date(2026, 12, 20), MON);
        assert_eq!(
            december.switch(ViewKind::Week, today).start(),
            date(2026, 11, 30)
        );
    }

    #[test]
    fn today_returns_to_the_period_that_contains_it() {
        let today = date(2026, 11, 18);
        let far = Period::containing(ViewKind::Week, date(2027, 6, 1), MON);
        assert_eq!(far.today(today).start(), date(2026, 11, 16));
        let days = Period::containing(ViewKind::Days(4), date(2027, 6, 1), MON);
        assert_eq!(days.today(today).start(), today);
    }

    #[test]
    fn bounds_follow_the_zone_across_a_dst_change() {
        // The week of 2026-10-25, when Prague leaves summer time.
        let p = Period::containing(ViewKind::Week, date(2026, 10, 21), MON);
        let (from, to) = p.bounds(&prague());
        assert_eq!(from, "2026-10-18T22:00:00Z".parse::<Timestamp>().unwrap());
        assert_eq!(to, "2026-10-25T23:00:00Z".parse::<Timestamp>().unwrap());
    }

    #[test]
    fn titles_name_the_months_on_screen() {
        let nov = Period::containing(ViewKind::Week, date(2026, 11, 18), MON);
        assert_eq!(nov.title(), "November 2026");
        let across = Period::containing(ViewKind::Week, date(2026, 12, 1), MON);
        assert_eq!(across.title(), "November – December 2026");
        let new_year = Period::containing(ViewKind::Days(3), date(2026, 12, 31), MON);
        assert_eq!(new_year.title(), "December 2026 – January 2027");
        let month = Period::containing(ViewKind::Month, date(2026, 11, 18), MON);
        assert_eq!(month.title(), "November 2026");
    }

    #[test]
    fn the_ends_of_the_calendar_do_not_panic() {
        let p = Period::containing(ViewKind::Week, Date::MAX, MON);
        let _ = p.next().days();
        let _ = p.bounds(&prague());
        let p = Period::containing(ViewKind::Month, Date::MIN, MON);
        let _ = p.prev().weeks();
        // Absurd steps saturate instead of panicking.
        assert_eq!(p.shift(i32::MIN).start(), Date::MIN.first_of_month());
        let w = Period::containing(ViewKind::Week, date(2026, 1, 1), MON);
        assert_eq!(w.shift(i32::MAX).start(), start_of_week(Date::MAX, MON));
        let d = Period::containing(ViewKind::Days(9), date(2026, 1, 1), MON);
        let _ = d.shift(i32::MIN).days();
        let _ = p.title();
    }
}
