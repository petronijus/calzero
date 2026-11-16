//! "Go to date" (`.`): a date typed in free text, read against today.
//!
//! Understood, in any case and with any spacing:
//! - `today`, `tomorrow`, `yesterday`;
//! - a weekday (`fri`, `friday`): the next one from today, today included;
//!   `next fri`: the one after that day this week, so never today;
//! - `in 10 weeks`, `+3d`, `-2w`, `2 months ago` (days, weeks, months,
//!   years);
//! - `5 Nov`, `Nov 5`, `5 November 2027`, `5.11.`, `5. 11. 2027`, `24.12.26`,
//!   `2026-11-05`: a day of a month, this year unless a year is given;
//! - `dec`, `December 2027`: the first of that month.
//!
//! Anything else is `None`, and the view keeps its date.

use jiff::civil::{Date, Weekday};
use jiff::{Span, ToSpan};

/// The date `text` names, read against `today`.
pub fn parse(text: &str, today: Date) -> Option<Date> {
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
            .or_else(|| numeric(&text, today))
            .or_else(|| named_month(&words, today)),
    }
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

/// `2026-11-05`, `5.11.`, `5.11.2027`, `5. 11. 2027`.
fn numeric(text: &str, today: Date) -> Option<Date> {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    if let Ok(d) = compact.parse::<Date>() {
        return Some(d);
    }
    let parts: Vec<&str> = compact.split('.').collect();
    let (day, month, year) = match parts.as_slice() {
        [d, m] | [d, m, ""] => (d, m, None),
        [d, m, y] => (d, m, Some(*y)),
        _ => return None,
    };
    let year = match year {
        // `24.12.26`: a two-digit year is this century's.
        Some(y) if y.len() <= 2 => 2000 + y.parse::<i16>().ok()?,
        Some(y) => y.parse().ok()?,
        None => today.year(),
    };
    Date::new(year, month.parse().ok()?, day.parse().ok()?).ok()
}

/// `5 nov`, `nov 5`, `5 november 2027`, `dec`, `december 2027`.
fn named_month(words: &[&str], today: Date) -> Option<Date> {
    let month_at = words.iter().position(|w| month(w).is_some())?;
    let m = month(words[month_at])?;
    let numbers: Vec<i64> = words
        .iter()
        .enumerate()
        .filter(|(i, _)| *i != month_at)
        .map(|(_, w)| w.trim_end_matches('.').parse::<i64>().ok())
        .collect::<Option<_>>()?;
    let (day, year) = match numbers.as_slice() {
        [] => (1, i64::from(today.year())),
        // `nov 2027` is a month and a year; `nov 5` a day.
        [n] if *n > 31 => (1, *n),
        [d] => (*d, i64::from(today.year())),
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
        parse(text, date(2026, 11, 16))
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
