//! "Go to date" (`.`): a date typed in free text, read against today.
//!
//! Understood, in any case and with any spacing:
//! - `today`, `tomorrow`, `yesterday`;
//! - a weekday (`fri`, `friday`): the next one from today, today included;
//!   `next fri`: the one after that day this week, so never today;
//! - `in 10 weeks`, `+3d`, `-2w`, `2 months ago` (days, weeks, months,
//!   years);
//! - `5 Nov`, `Nov 5`, `5 November 2027`, `5.11.`, `5. 11. 2027`, `24.12.26`,
//!   `2026-11-05`, `5/11` (the order the date format writes): a day of a
//!   month, this year unless a year is given ([`nearest`] takes the year
//!   that brings it closest);
//! - `dec`, `December 2027`: the first of that month.
//!
//! Anything else is `None`, and the view keeps its date.

use jiff::civil::{Date, Weekday};
use jiff::{Span, ToSpan};

use super::dates::DateFormat;

/// How far a last day without a year may be in the next one.
const ACROSS_NEW_YEAR_DAYS: i32 = 183;
/// The years a date is read in: others are a slip (`5.1.226`).
const YEARS: std::ops::RangeInclusive<i16> = 1900..=2200;

/// The year of a day and month typed without one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoYear {
    This,
    /// The one that brings it closest to this day.
    Nearest(Date),
}

impl NoYear {
    fn date(self, month: i8, day: i8, today: Date) -> Option<Date> {
        let in_year = |year: i16| Date::new(year, month, day).ok();
        let NoYear::Nearest(near) = self else {
            return in_year(today.year());
        };
        let days_off = |d: &Date| near.until(*d).map_or(i32::MAX, |s| s.get_days().abs());
        [
            in_year(near.year()),
            near.year().checked_add(1).and_then(in_year),
            near.year().checked_sub(1).and_then(in_year),
        ]
        .into_iter()
        .flatten()
        .min_by_key(days_off)
    }
}

/// The date `text` names, read against `today`; with slashes in the order
/// of `format`.
pub fn parse(text: &str, today: Date, format: DateFormat) -> Option<Date> {
    read(text, today, format, NoYear::This)
}

/// [`parse`] for when something is: a day and month without a year are
/// the ones closest to `near`, the day it is on now, so `5 Jan` typed in
/// December is three weeks ahead and not eleven months ago.
pub fn nearest(text: &str, today: Date, near: Date, format: DateFormat) -> Option<Date> {
    read(text, today, format, NoYear::Nearest(near))
}

/// The last day of what starts on `first`: read from there, `today` and
/// the like from `today`; a day and month without a year are the next ones
/// after it over a New Year (`5.1.` after 20 December). A day shortly
/// before `first` is that day, for the caller to refuse, and not one in
/// almost a year.
pub fn last_day(text: &str, first: Date, today: Date, format: DateFormat) -> Option<Date> {
    let text = text.trim().to_lowercase();
    if ["today", "now", "tomorrow", "yesterday"].contains(&text.as_str()) {
        return parse(&text, today, format);
    }
    let last = parse(&text, first, format)?;
    if last >= first || text.ends_with("ago") || text.starts_with('-') {
        return Some(last);
    }
    let a_year_on = first.checked_add(1.year()).ok()?;
    let next = parse(&text, a_year_on, format)?;
    let ahead = first.until(next).ok()?.get_days();
    Some(
        if next.year() > last.year() && ahead <= ACROSS_NEW_YEAR_DAYS {
            next
        } else {
            last
        },
    )
}

fn read(text: &str, today: Date, format: DateFormat, no_year: NoYear) -> Option<Date> {
    let text = text.trim().to_lowercase();
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|w| !w.is_empty())
        .collect();
    match words.as_slice() {
        [] => None,
        ["today"] | ["now"] => Some(today),
        ["tomorrow"] => today.tomorrow().ok(),
        ["yesterday"] => today.yesterday().ok(),
        [day] if weekday(day).is_some() => weekday(day).map(|w| upcoming(today, w, false)),
        ["next", day] => weekday(day).map(|w| upcoming(today, w, true)),
        _ => relative(&words, today)
            .or_else(|| numeric(&text, today, format, no_year))
            .or_else(|| named_month(&words, today, no_year)),
    }
    .filter(|d| YEARS.contains(&d.year()))
}

/// The first `day` from today (today included), or after today when
/// `strictly_after`.
fn upcoming(today: Date, day: Weekday, strictly_after: bool) -> Date {
    let mut ahead = i64::from(day.since(today.weekday()));
    if strictly_after && ahead == 0 {
        ahead = 7;
    }
    today.checked_add(ahead.days()).unwrap_or(today)
}

/// `in 3 weeks`, `3 weeks ago`, `+3w`, `-3 w`, `+3 weeks`.
fn relative(words: &[&str], today: Date) -> Option<Date> {
    let joined: String = words.concat();
    let (sign, rest) = match words {
        ["in", ..] => (1, words[1..].concat()),
        [.., "ago"] => (-1, words[..words.len() - 1].concat()),
        _ => match joined.chars().next()? {
            '+' => (1, joined[1..].to_owned()),
            '-' => (-1, joined[1..].to_owned()),
            _ => return None,
        },
    };
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let n: i64 = digits.parse().ok()?;
    let unit = &rest[digits.len()..];
    let n = sign * n;
    let span: Span = match unit {
        "d" | "day" | "days" => Span::new().try_days(n).ok()?,
        "w" | "wk" | "week" | "weeks" => Span::new().try_weeks(n).ok()?,
        "m" | "mo" | "month" | "months" => Span::new().try_months(n).ok()?,
        "y" | "yr" | "year" | "years" => Span::new().try_years(n).ok()?,
        _ => return None,
    };
    today.checked_add(span).ok()
}

/// `2026-11-05`, `5.11.`, `5.11.2027`, `5. 11. 2027`, `5/11/2027`.
fn numeric(text: &str, today: Date, format: DateFormat, no_year: NoYear) -> Option<Date> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if let Ok(d) = compact.parse::<Date>() {
        return Some(d);
    }
    let slashes = compact.contains('/');
    let parts: Vec<&str> = compact.split(if slashes { '/' } else { '.' }).collect();
    let (day, month, year) = match parts.as_slice() {
        [d, m] => (d, m, None),
        [d, m, ""] if !slashes => (d, m, None),
        [d, m, y] => (d, m, Some(*y)),
        _ => return None,
    };
    let (day, month) = if slashes && format.month_first() {
        (month, day)
    } else {
        (day, month)
    };
    let (month, day) = (month.parse().ok()?, day.parse().ok()?);
    let year = match year {
        // `24.12.26`: a two-digit year is this century's.
        Some(y) if y.len() <= 2 => 2000 + y.parse::<i16>().ok()?,
        Some(y) => y.parse().ok()?,
        None => return no_year.date(month, day, today),
    };
    Date::new(year, month, day).ok()
}

/// `5 nov`, `nov 5`, `5 november 2027`, `dec`, `december 2027`.
fn named_month(words: &[&str], today: Date, no_year: NoYear) -> Option<Date> {
    let month_at = words.iter().position(|w| month(w).is_some())?;
    let m = month(words[month_at])?;
    let numbers: Vec<i64> = words
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != month_at)
        .map(|(_, w)| w.trim_end_matches('.').parse::<i64>().ok())
        .collect::<Option<_>>()?;
    let (day, year) = match numbers.as_slice() {
        [] => return no_year.date(m, 1, today),
        // `nov 2027` is a month and a year; `nov 5` a day.
        [n] if *n > 31 => (1, *n),
        [d] => return no_year.date(m, i8::try_from(*d).ok()?, today),
        // `5 jan 27`, as in `5.1.27`.
        [d, y @ 0..=99] => (*d, 2000 + *y),
        [d, y] => (*d, *y),
        _ => return None,
    };
    Date::new(i16::try_from(year).ok()?, m, i8::try_from(day).ok()?).ok()
}

fn weekday(w: &str) -> Option<Weekday> {
    Some(match w {
        "mon" | "monday" => Weekday::Monday,
        "tue" | "tues" | "tuesday" => Weekday::Tuesday,
        "wed" | "wednesday" => Weekday::Wednesday,
        "thu" | "thur" | "thurs" | "thursday" => Weekday::Thursday,
        "fri" | "friday" => Weekday::Friday,
        "sat" | "saturday" => Weekday::Saturday,
        "sun" | "sunday" => Weekday::Sunday,
        _ => return None,
    })
}

fn month(w: &str) -> Option<i8> {
    const NAMES: [&str; 12] = [
        "january",
        "february",
        "march",
        "april",
        "may",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
    ];
    let w = w.trim_end_matches('.');
    if w.len() < 3 {
        return None;
    }
    NAMES
        .iter()
        .position(|name| name.starts_with(w))
        .and_then(|i| i8::try_from(i + 1).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    /// Monday 2026-11-16.
    fn at(text: &str) -> Option<Date> {
        parse(text, date(2026, 11, 16), DateFormat::Named)
    }

    #[test]
    fn words_for_days() {
        assert_eq!(at("Today"), Some(date(2026, 11, 16)));
        assert_eq!(at(" tomorrow "), Some(date(2026, 11, 17)));
        assert_eq!(at("yesterday"), Some(date(2026, 11, 15)));
        assert_eq!(at("fri"), Some(date(2026, 11, 20)));
        assert_eq!(at("monday"), Some(date(2026, 11, 16)), "today counts");
        assert_eq!(at("next monday"), Some(date(2026, 11, 23)));
        assert_eq!(at("next fri"), Some(date(2026, 11, 20)));
    }

    #[test]
    fn relative_dates() {
        assert_eq!(at("in 10 weeks"), Some(date(2027, 1, 25)));
        assert_eq!(at("+3d"), Some(date(2026, 11, 19)));
        assert_eq!(at("- 2 w"), Some(date(2026, 11, 2)));
        assert_eq!(at("2 months ago"), Some(date(2026, 9, 16)));
        assert_eq!(at("in 1 year"), Some(date(2027, 11, 16)));
        assert_eq!(at("+99999999999y"), None);
        assert_eq!(at("in many weeks"), None);
    }

    #[test]
    fn day_and_month() {
        assert_eq!(at("5 Nov"), Some(date(2026, 11, 5)));
        assert_eq!(at("Nov 5"), Some(date(2026, 11, 5)));
        assert_eq!(at("5 november 2027"), Some(date(2027, 11, 5)));
        assert_eq!(at("24 dec, 2026"), Some(date(2026, 12, 24)));
        assert_eq!(at("5.11."), Some(date(2026, 11, 5)));
        assert_eq!(at("5. 11. 2027"), Some(date(2027, 11, 5)));
        assert_eq!(at("24.12.26"), Some(date(2026, 12, 24)));
        assert_eq!(at("2026-12-24"), Some(date(2026, 12, 24)));
        assert_eq!(at("dec"), Some(date(2026, 12, 1)));
        assert_eq!(at("December 2027"), Some(date(2027, 12, 1)));
    }

    #[test]
    fn slashes_follow_the_date_format() {
        let today = date(2026, 11, 16);
        let read = |t: &str, f| parse(t, today, f);
        for f in [DateFormat::Named, DateFormat::Dots, DateFormat::DaySlash] {
            assert_eq!(read("5/12", f), Some(date(2026, 12, 5)));
            assert_eq!(read("5/12/27", f), Some(date(2027, 12, 5)));
            assert_eq!(read("12/16/2026", f), None, "no sixteenth month");
        }
        let us = DateFormat::MonthSlash;
        assert_eq!(read("12/5", us), Some(date(2026, 12, 5)));
        assert_eq!(read("12/16/2026", us), Some(date(2026, 12, 16)));
        assert_eq!(
            read("5.12.", us),
            Some(date(2026, 12, 5)),
            "dots are day first"
        );
        assert_eq!(read("5/12/", us), None);
    }

    #[test]
    fn a_day_without_a_year_can_be_the_nearest() {
        let today = date(2026, 12, 16);
        let near = |t: &str| nearest(t, today, today, DateFormat::Dots);
        assert_eq!(near("5.1."), Some(date(2027, 1, 5)));
        assert_eq!(near("5 jan"), Some(date(2027, 1, 5)));
        assert_eq!(near("5 dec"), Some(date(2026, 12, 5)));
        assert_eq!(near("5.1.2026"), Some(date(2026, 1, 5)), "a year is kept");
        assert_eq!(near("in 11 months"), Some(date(2027, 11, 16)));
        assert_eq!(
            nearest("20.12.", today, date(2027, 1, 3), DateFormat::Dots),
            Some(date(2026, 12, 20))
        );
        // Only a leap year has it: 2028's, from the year before.
        assert_eq!(
            nearest("29.2.", today, date(2027, 12, 1), DateFormat::Dots),
            Some(date(2028, 2, 29))
        );
        let last = |t: &str| last_day(t, date(2026, 12, 20), today, DateFormat::Dots);
        assert_eq!(last("5.1."), Some(date(2027, 1, 5)));
        assert_eq!(last("fri"), Some(date(2026, 12, 25)));
        assert_eq!(last("tomorrow"), Some(date(2026, 12, 17)));
        assert_eq!(last("18.12."), Some(date(2026, 12, 18)), "not in a year");
        // Closest to the day it is on, not to today.
        let far = date(2027, 9, 10);
        let near_far = |t: &str| nearest(t, today, far, DateFormat::Dots);
        assert_eq!(near_far("12.9."), Some(date(2027, 9, 12)));
        assert_eq!(near_far("tomorrow"), Some(date(2026, 12, 17)));
        assert_eq!(near("5 jan 27"), Some(date(2027, 1, 5)));
        assert_eq!(near("5.1.226"), None);
        assert_eq!(near("0226-01-05"), None);
    }

    #[test]
    fn nonsense_is_none() {
        for text in [
            "",
            "31 feb",
            "ma",
            "5 smarch",
            "32.1.",
            "1.13.",
            "next blursday",
            "1 2 3 nov",
        ] {
            assert_eq!(at(text), None, "{text}");
        }
    }
}
