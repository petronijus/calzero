//! Dates as the user wants to read and type them: the order of day and
//! month, and the region that sets it with the clock and the week.
//!
//! Typing follows reading: a date with slashes is read in the order the
//! setting writes it, so `5/11` is never the other day. Every format reads
//! what "go to date" reads besides ([`super::goto`]).

use jiff::civil::{Date, Weekday};

use super::clock::Clock;

/// How a date with its year is written.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DateFormat {
    /// `16 Dec 2026`: cannot be misread, whatever one is used to.
    #[default]
    Named,
    /// `16.12.2026`
    Dots,
    /// `16/12/2026`
    DaySlash,
    /// `12/16/2026`
    MonthSlash,
    /// `2026-12-16`
    Iso,
}

impl DateFormat {
    pub const ALL: [DateFormat; 5] = [
        DateFormat::Named,
        DateFormat::Dots,
        DateFormat::DaySlash,
        DateFormat::MonthSlash,
        DateFormat::Iso,
    ];

    pub fn as_setting(self) -> &'static str {
        match self {
            DateFormat::Named => "named",
            DateFormat::Dots => "dmy.",
            DateFormat::DaySlash => "dmy/",
            DateFormat::MonthSlash => "mdy/",
            DateFormat::Iso => "iso",
        }
    }

    pub fn from_setting(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|f| f.as_setting() == s)
            .unwrap_or_default()
    }

    /// `d` as a date field shows it and reads it back.
    pub fn write(self, d: Date) -> String {
        match self {
            DateFormat::Named => d.strftime("%-d %b %Y"),
            DateFormat::Dots => d.strftime("%-d.%-m.%Y"),
            DateFormat::DaySlash => d.strftime("%d/%m/%Y"),
            DateFormat::MonthSlash => d.strftime("%m/%d/%Y"),
            DateFormat::Iso => return d.to_string(),
        }
        .to_string()
    }

    /// The month comes before the day.
    pub fn month_first(self) -> bool {
        self == DateFormat::MonthSlash
    }

    /// `Wed 16 Dec`, `Wed Dec 16`.
    pub fn short(self, d: Date) -> String {
        d.strftime(if self.month_first() {
            "%a %b %-d"
        } else {
            "%a %-d %b"
        })
        .to_string()
    }

    /// `Wed 16 Dec 2026`, `Wed Dec 16, 2026`.
    pub fn short_year(self, d: Date) -> String {
        d.strftime(if self.month_first() {
            "%a %b %-d, %Y"
        } else {
            "%a %-d %b %Y"
        })
        .to_string()
    }

    /// `16 Dec`, `Dec 16`.
    pub fn day_month(self, d: Date) -> String {
        d.strftime(if self.month_first() {
            "%b %-d"
        } else {
            "%-d %b"
        })
        .to_string()
    }

    /// `16 December`, `December 16`.
    pub fn day_month_long(self, d: Date) -> String {
        d.strftime(if self.month_first() {
            "%B %-d"
        } else {
            "%-d %B"
        })
        .to_string()
    }
}

/// How typed days and times are read, and shown back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Typing {
    pub clock: Clock,
    pub dates: DateFormat,
    /// What `tomorrow` and `fri` are counted from.
    pub today: Date,
}

/// Where the user is used to reading dates: the week's first day, the
/// clock and the date format in one choice. Not stored: it is whatever
/// the three settings are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    International,
    CentralEurope,
    UnitedKingdom,
    UnitedStates,
}

impl Region {
    pub const ALL: [Region; 4] = [
        Region::International,
        Region::CentralEurope,
        Region::UnitedKingdom,
        Region::UnitedStates,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Region::International => "International",
            Region::CentralEurope => "Central Europe",
            Region::UnitedKingdom => "United Kingdom",
            Region::UnitedStates => "United States",
        }
    }

    pub fn sets(self) -> (Weekday, Clock, DateFormat) {
        match self {
            Region::International => (Weekday::Monday, Clock::H24, DateFormat::Named),
            Region::CentralEurope => (Weekday::Monday, Clock::H24, DateFormat::Dots),
            Region::UnitedKingdom => (Weekday::Monday, Clock::H24, DateFormat::DaySlash),
            Region::UnitedStates => (Weekday::Sunday, Clock::H12, DateFormat::MonthSlash),
        }
    }

    /// The region the settings are those of; `None` for a mix of one's own.
    pub fn of(week_start: Weekday, clock: Clock, dates: DateFormat) -> Option<Region> {
        Self::ALL
            .into_iter()
            .find(|r| r.sets() == (week_start, clock, dates))
    }
}

/// The days of `month`'s page in a calendar to pick from: six weeks (the
/// page keeps its height from month to month) from the first day of the
/// week the month starts in. `None` at the ends of time.
pub fn month_page(month: Date, week_start: Weekday) -> Option<Vec<Date>> {
    let first = month.first_of_month();
    let back = i64::from(first.weekday().since(week_start));
    let start = first.checked_sub(jiff::Span::new().days(back)).ok()?;
    (0..42)
        .map(|n| start.checked_add(jiff::Span::new().days(n)).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::goto;
    use super::*;
    use jiff::civil::date;

    #[test]
    fn every_format_reads_back_what_it_writes() {
        let today = date(2026, 12, 16);
        for f in DateFormat::ALL {
            assert_eq!(DateFormat::from_setting(f.as_setting()), f);
            // The fifth of November is where the orders would swap.
            for d in [date(2026, 11, 5), date(2027, 2, 28), date(2031, 12, 31)] {
                assert_eq!(goto::parse(&f.write(d), today, f), Some(d), "{f:?}");
                assert_eq!(
                    goto::nearest(&f.write(d), today, today, f),
                    Some(d),
                    "{f:?}"
                );
            }
        }
        assert_eq!(DateFormat::from_setting("??"), DateFormat::Named);
        let d = date(2026, 12, 5);
        let written = DateFormat::ALL.map(|f| f.write(d));
        assert_eq!(
            written,
            [
                "5 Dec 2026",
                "5.12.2026",
                "05/12/2026",
                "12/05/2026",
                "2026-12-05"
            ]
        );
    }

    #[test]
    fn labels_put_the_month_first_only_where_dates_do() {
        let d = date(2026, 12, 16);
        assert_eq!(DateFormat::Dots.short(d), "Wed 16 Dec");
        assert_eq!(DateFormat::Iso.short_year(d), "Wed 16 Dec 2026");
        assert_eq!(DateFormat::MonthSlash.short(d), "Wed Dec 16");
        assert_eq!(DateFormat::MonthSlash.short_year(d), "Wed Dec 16, 2026");
        assert_eq!(DateFormat::MonthSlash.day_month(d), "Dec 16");
        assert_eq!(DateFormat::Named.day_month_long(d), "16 December");
    }

    #[test]
    fn a_region_is_what_its_three_settings_are() {
        for r in Region::ALL {
            let (week, clock, dates) = r.sets();
            assert_eq!(Region::of(week, clock, dates), Some(r));
        }
        assert_eq!(
            Region::of(Weekday::Sunday, Clock::H24, DateFormat::Dots),
            None
        );
    }

    #[test]
    fn a_month_page_is_six_weeks_from_the_weeks_first_day() {
        let page = month_page(date(2026, 12, 16), Weekday::Monday).unwrap();
        assert_eq!((page.len(), page[0]), (42, date(2026, 11, 30)));
        let page = month_page(date(2026, 12, 16), Weekday::Sunday).unwrap();
        assert_eq!(page[0], date(2026, 11, 29));
        assert_eq!(month_page(Date::MAX, Weekday::Monday), None);
    }
}
