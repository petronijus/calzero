//! Quick add: a new event typed as a sentence, read locally.
//!
//! What is read, anywhere in the text (the rest is the title):
//! - a day as "go to date" reads it ([`super::goto::parse`]): `tomorrow`,
//!   `fri`, `next mon`, `5 dec`, `24.12.`, `in 2 weeks`; a month name
//!   alone is a title word ("Call May");
//! - a time: `12`, `9:30`, `9am`, `3.30pm`, `15h`, `at 7` (a bare number
//!   only from 7 to 23, or after `at`; `1:1` is a title), and a range
//!   `10-11`, `10:00–11:30`, `14 to 15`;
//! - a length: `for 30m`, `90 min`, `2h`, `1.5h`;
//! - `all day`;
//! - a repeat: `daily`, `weekly`, `monthly`, `yearly`, `every day`,
//!   `every week`, `every weekday`, `every mon`, `every tue and thu`;
//! - people: the words after `w/` or `with` up to the next thing read
//!   (`w/ alice and bob`), for the guest suggestions to resolve.

use jiff::civil::{Date, Time, Weekday};

use super::dates::DateFormat;

/// What a quick-add text says.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct QuickAdd {
    pub title: String,
    pub day: Option<Date>,
    pub start: Option<Time>,
    pub end: Option<Time>,
    /// Its length, when one was given and no end.
    pub minutes: Option<i64>,
    pub all_day: bool,
    /// `RRULE` lines.
    pub repeat: Vec<String>,
    /// People named, as typed.
    pub people: Vec<String>,
    /// The day was typed (not taken from a repeat's first day): with no
    /// time, the event is all day.
    pub day_typed: bool,
}

/// Reads `text` against `today`.
pub fn parse(text: &str, today: Date, dates: DateFormat) -> QuickAdd {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let lower: Vec<String> = tokens.iter().map(|t| t.to_lowercase()).collect();
    let mut used = vec![false; tokens.len()];
    let mut q = QuickAdd::default();
    let mut repeat_days: Vec<&'static str> = Vec::new();

    // Repeats first: `every mon` must not be read as a day.
    let mut i = 0;
    while i < lower.len() {
        // A first word is the title's ("Weekly review"), not a repeat.
        let rule_word = i > 0;
        match lower[i].as_str() {
            "daily" if rule_word => set_rule(&mut q, &mut used, i, 1, "DAILY"),
            "weekly" if rule_word => set_rule(&mut q, &mut used, i, 1, "WEEKLY"),
            "monthly" if rule_word => set_rule(&mut q, &mut used, i, 1, "MONTHLY"),
            "yearly" | "annually" if rule_word => set_rule(&mut q, &mut used, i, 1, "YEARLY"),
            "every" if i + 1 < lower.len() => {
                let next = lower[i + 1].as_str();
                match next {
                    "day" => set_rule(&mut q, &mut used, i, 2, "DAILY"),
                    "week" => set_rule(&mut q, &mut used, i, 2, "WEEKLY"),
                    "month" => set_rule(&mut q, &mut used, i, 2, "MONTHLY"),
                    "year" => set_rule(&mut q, &mut used, i, 2, "YEARLY"),
                    "weekday" | "workday" => {
                        used[i] = true;
                        used[i + 1] = true;
                        repeat_days.extend(["MO", "TU", "WE", "TH", "FR"]);
                    }
                    _ => {
                        // `every mon`, `every tue and thu`, `every mon, wed`.
                        let mut j = i + 1;
                        while j < lower.len() {
                            let w = lower[j].trim_end_matches(',');
                            if let Some(d) = byday(w) {
                                repeat_days.push(d);
                                used[j] = true;
                            } else if w != "and"
                                || j + 1 >= lower.len()
                                || byday(&lower[j + 1]).is_none()
                            {
                                break;
                            } else {
                                used[j] = true;
                            }
                            j += 1;
                        }
                        if !repeat_days.is_empty() {
                            used[i] = true;
                        }
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    if !repeat_days.is_empty() {
        q.repeat = vec![format!("RRULE:FREQ=WEEKLY;BYDAY={}", repeat_days.join(","))];
    }

    // All day.
    for i in 0..lower.len() {
        if used[i] {
            continue;
        }
        if lower[i] == "allday" || lower[i] == "all-day" {
            used[i] = true;
            q.all_day = true;
        } else if lower[i] == "all" && lower.get(i + 1).is_some_and(|w| w == "day") && !used[i + 1]
        {
            used[i] = true;
            used[i + 1] = true;
            q.all_day = true;
        }
    }

    // Lengths: `for 30m`, `90 min`, `2h` (a bare `2h` is a length, `15h`
    // after `at` a time; `for` makes it a length).
    for i in 0..lower.len() {
        if used[i] {
            continue;
        }
        let after_for = i > 0 && lower[i - 1] == "for" && !used[i - 1];
        let joined = match lower.get(i + 1) {
            Some(unit) if !used[i + 1] && is_unit(unit) => Some(format!("{}{unit}", lower[i])),
            _ => None,
        };
        let (text, width) = match &joined {
            Some(j) if length(j).is_some() => (j.as_str(), 2),
            _ => (lower[i].as_str(), 1),
        };
        let Some(m) = length(text) else {
            continue;
        };
        // `15h` alone reads as a length only when it is not a time.
        if width == 1 && !after_for && text.ends_with('h') && !text.contains('.') && m >= 7 * 60 {
            continue;
        }
        q.minutes = Some(m);
        for u in &mut used[i..i + width] {
            *u = true;
        }
        if after_for {
            used[i - 1] = true;
        }
        break;
    }

    // Times and ranges.
    for i in 0..lower.len() {
        if used[i] || q.start.is_some() {
            continue;
        }
        let after_at = i > 0 && lower[i - 1] == "at" && !used[i - 1];
        // `10-11`, `10:00–11:30` in one token.
        if let Some((a, b)) = lower[i].split_once(['-', '–'])
            && let Some((s, e)) = range(a, b)
        {
            q.start = Some(s);
            q.end = Some(e);
            used[i] = true;
            continue;
        }
        // `14 to 15`, `9 - 10`, `2 to 3pm`.
        if lower
            .get(i + 1)
            .is_some_and(|w| matches!(w.as_str(), "to" | "-" | "–" | "until"))
            && let Some((s, e)) = lower.get(i + 2).and_then(|b| range(&lower[i], b))
        {
            q.start = Some(s);
            q.end = Some(e);
            for u in &mut used[i..i + 3] {
                *u = true;
            }
            if after_at {
                used[i - 1] = true;
            }
            continue;
        }
        let Some(s) = time(&lower[i], after_at) else {
            continue;
        };
        q.start = Some(s);
        used[i] = true;
        if after_at {
            used[i - 1] = true;
        }
    }

    // The day: the longest run of words "go to date" reads.
    'day: for len in (1..=3).rev() {
        for i in 0..lower.len().saturating_sub(len - 1) {
            if used[i..i + len].iter().any(|u| *u) {
                continue;
            }
            let words = &lower[i..i + len];
            // A month name alone is a title word.
            if len == 1 && is_month(&words[0]) {
                continue;
            }
            // `24/7` and `1/2` are title words: slashes are a date only
            // with the year.
            if words.iter().any(|w| w.matches('/').count() == 1) {
                continue;
            }
            let mut at = i;
            // `on fri`, `next mon`.
            if i > 0 && lower[i - 1] == "on" && !used[i - 1] {
                at = i - 1;
            }
            if let Some(d) = super::goto::parse(&words.join(" "), today, dates) {
                q.day = Some(d);
                q.day_typed = true;
                for u in &mut used[at..i + len] {
                    *u = true;
                }
                break 'day;
            }
        }
    }

    // People: after `w/` or `with`, the words not read as anything else,
    // up to the first one that was.
    for i in 0..lower.len() {
        if used[i] || !matches!(lower[i].as_str(), "w/" | "with") {
            continue;
        }
        let mut j = i + 1;
        let mut names = Vec::new();
        while j < lower.len() && !used[j] {
            let w = tokens[j].trim_end_matches(',');
            if !is_filler(&w.to_lowercase()) && !w.is_empty() {
                names.push(w.to_owned());
            }
            j += 1;
        }
        if !names.is_empty() {
            for u in &mut used[i..j] {
                *u = true;
            }
            q.people.extend(names);
        }
    }

    // A repeat on given weekdays starts on the first of them from the day
    // given (or today): a start off the rule would be an extra instance.
    if !repeat_days.is_empty() {
        let mut d = q.day.unwrap_or(today);
        for _ in 0..7 {
            if repeat_days
                .iter()
                .filter_map(|c| weekday_of(c))
                .any(|w| w == d.weekday())
            {
                q.day = Some(d);
                break;
            }
            d = d.tomorrow().unwrap_or(d);
        }
    }

    let mut title: Vec<&str> = tokens
        .iter()
        .zip(&used)
        .filter(|(_, u)| !**u)
        .map(|(t, _)| *t)
        .collect();
    while title.last().is_some_and(|w| {
        matches!(
            w.to_lowercase().as_str(),
            "at" | "on" | "for" | "from" | "w/" | "with"
        )
    }) {
        title.pop();
    }
    q.title = title.join(" ");
    q
}

/// Words after `with` that name nobody ("with the team").
fn is_filler(w: &str) -> bool {
    matches!(
        w,
        "and"
            | "&"
            | "the"
            | "a"
            | "an"
            | "team"
            | "everyone"
            | "all"
            | "us"
            | "me"
            | "my"
            | "our"
            | "people"
            | "guys"
            | "folks"
    )
}

/// A range `a`–`b` as the hours people mean: a bare start takes the end's
/// am/pm ("2-3pm" is 14–15, "11-1pm" 11–13); with neither, the end is the
/// reading that makes the shortest meeting ("12-1" is 12–13, "9-5" 9–17,
/// "22-1" 22–01 the next day).
fn range(a: &str, b: &str) -> Option<(Time, Time)> {
    let (sh, sm, shalf) = parts(a, true)?;
    let (eh, em, ehalf) = parts(b, true)?;
    let to24 = |h: i8, pm: bool| h % 12 + if pm { 12 } else { 0 };
    let after = |s: i64, e: i64| (e - s).rem_euclid(24 * 60);
    let at = |h: i8, m: i8| i64::from(h) * 60 + i64::from(m);
    let (start, end) = match (shalf, ehalf) {
        (Some(sp), Some(ep)) => (to24(sh, sp), to24(eh, ep)),
        (None, Some(ep)) => {
            let e = to24(eh, ep);
            let same = to24(sh, ep);
            // The start's own half when the end's would put it after the end.
            if sh <= 12 && at(same, sm) < at(e, em) {
                (same, e)
            } else if sh <= 12 {
                (to24(sh, !ep), e)
            } else {
                (sh, e)
            }
        }
        (Some(sp), None) => {
            let s = to24(sh, sp);
            let e = [eh, eh + 12]
                .into_iter()
                .filter(|h| *h < 24 && (eh <= 12 || *h == eh))
                .min_by_key(|h| after(at(s, sm), at(*h, em)).max(1))?;
            (s, e)
        }
        (None, None) => {
            let e = [eh, eh + 12]
                .into_iter()
                .filter(|h| *h < 24 && (eh < 12 || *h == eh))
                .filter(|h| after(at(sh, sm), at(*h, em)) > 0)
                .min_by_key(|h| after(at(sh, sm), at(*h, em)))?;
            (sh, e)
        }
    };
    Some((
        Time::new(start, sm, 0, 0).ok()?,
        Time::new(end, em, 0, 0).ok()?,
    ))
}

/// A time's hour, minute and half (`Some(pm)` with am/pm); a bare number
/// only when `loose` or from 7 to 23 (see [`time`]).
fn parts(w: &str, loose: bool) -> Option<(i8, i8, Option<bool>)> {
    let w = w.trim_end_matches(',');
    let (body, half) = if let Some(b) = w.strip_suffix("am") {
        (b, Some(false))
    } else if let Some(b) = w.strip_suffix("pm") {
        (b, Some(true))
    } else if let Some(b) = w.strip_suffix('h') {
        (b, None)
    } else {
        (w, None)
    };
    let explicit = half.is_some() || w.ends_with('h');
    let (h, m) = match body.split_once([':', '.']) {
        Some((h, m)) if m.len() == 2 => (h.parse::<i8>().ok()?, m.parse::<i8>().ok()?),
        Some(_) => return None,
        None => {
            let h = body.parse::<i8>().ok()?;
            if !explicit && !loose && !(7..=23).contains(&h) {
                return None;
            }
            (h, 0)
        }
    };
    if body.is_empty() || !(0..24).contains(&h) || !(0..60).contains(&m) {
        return None;
    }
    if half.is_some() && !(1..=12).contains(&h) {
        return None;
    }
    Some((h, m, half))
}

fn set_rule(q: &mut QuickAdd, used: &mut [bool], i: usize, n: usize, freq: &str) {
    for u in &mut used[i..i + n] {
        *u = true;
    }
    q.repeat = vec![format!("RRULE:FREQ={freq}")];
}

fn byday(w: &str) -> Option<&'static str> {
    Some(match w.trim_end_matches(',') {
        "mon" | "monday" | "mondays" => "MO",
        "tue" | "tues" | "tuesday" | "tuesdays" => "TU",
        "wed" | "wednesday" | "wednesdays" => "WE",
        "thu" | "thur" | "thurs" | "thursday" | "thursdays" => "TH",
        "fri" | "friday" | "fridays" => "FR",
        "sat" | "saturday" | "saturdays" => "SA",
        "sun" | "sunday" | "sundays" => "SU",
        _ => return None,
    })
}

fn weekday_of(code: &str) -> Option<Weekday> {
    Some(match code {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        _ => return None,
    })
}

fn is_month(w: &str) -> bool {
    const MONTHS: [&str; 24] = [
        "jan",
        "feb",
        "mar",
        "apr",
        "may",
        "jun",
        "jul",
        "aug",
        "sep",
        "oct",
        "nov",
        "dec",
        "january",
        "february",
        "march",
        "april",
        "june",
        "july",
        "august",
        "september",
        "october",
        "november",
        "december",
        "sept",
    ];
    MONTHS.contains(&w)
}

fn is_unit(w: &str) -> bool {
    matches!(
        w,
        "m" | "min" | "mins" | "minute" | "minutes" | "h" | "hr" | "hrs" | "hour" | "hours"
    )
}

/// `30m`, `90min`, `2h`, `1.5h`, `2hours` as minutes.
fn length(w: &str) -> Option<i64> {
    let digits_end = w.find(|c: char| !c.is_ascii_digit() && c != '.')?;
    let (n, unit) = w.split_at(digits_end);
    let n: f64 = n.parse().ok()?;
    let per = match unit {
        "m" | "min" | "mins" | "minute" | "minutes" => 1.0,
        "h" | "hr" | "hrs" | "hour" | "hours" => 60.0,
        _ => return None,
    };
    let m = (n * per).round() as i64;
    (m > 0 && m <= 24 * 60).then_some(m)
}

/// A time of day: `9:30`, `9am`, `3.30pm`, `15h`, `12`; a bare number
/// only when `loose` (after `at`, in a range) or from 7 to 23.
fn time(w: &str, loose: bool) -> Option<Time> {
    let (h, m, half) = parts(w, loose)?;
    let h = match half {
        Some(pm) => h % 12 + if pm { 12 } else { 0 },
        None => h,
    };
    Time::new(h, m, 0, 0).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::{date, time as t};

    // Tuesday.
    const TODAY: Date = date(2026, 11, 17);

    #[test]
    fn lunch_tomorrow_at_noon() {
        let q = parse("Lunch tomorrow 12", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Lunch");
        assert_eq!(q.day, Some(date(2026, 11, 18)));
        assert_eq!(q.start, Some(t(12, 0, 0, 0)));
        assert_eq!(q.end, None);
    }

    #[test]
    fn a_weekly_one_to_one_with_someone() {
        let q = parse("1:1 w/ alice mon 10 weekly", TODAY, DateFormat::Named);
        assert_eq!(q.title, "1:1");
        assert_eq!(q.people, ["alice"]);
        assert_eq!(q.day, Some(date(2026, 11, 23)));
        assert_eq!(q.start, Some(t(10, 0, 0, 0)));
        assert_eq!(q.repeat, ["RRULE:FREQ=WEEKLY"]);
    }

    #[test]
    fn ranges_lengths_and_am_pm() {
        let q = parse("Workshop 5 dec 10-11:30", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Workshop");
        assert_eq!(q.day, Some(date(2026, 12, 5)));
        assert_eq!(
            (q.start, q.end),
            (Some(t(10, 0, 0, 0)), Some(t(11, 30, 0, 0)))
        );

        let q = parse("Call at 3.30pm for 45 min", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Call");
        assert_eq!(q.start, Some(t(15, 30, 0, 0)));
        assert_eq!(q.minutes, Some(45));

        let q = parse("Run 7am 1.5h", TODAY, DateFormat::Named);
        assert_eq!((q.start, q.minutes), (Some(t(7, 0, 0, 0)), Some(90)));

        let q = parse("Review 14 to 15 on fri", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Review");
        assert_eq!(q.day, Some(date(2026, 11, 20)));
        assert_eq!(
            (q.start, q.end),
            (Some(t(14, 0, 0, 0)), Some(t(15, 0, 0, 0)))
        );
    }

    #[test]
    fn numbers_and_month_names_in_titles_stay_titles() {
        let q = parse("Support 24/7", TODAY, DateFormat::DaySlash);
        assert_eq!((q.title.as_str(), q.day), ("Support 24/7", None));
        let q = parse("Dinner 5/12/2026 19", TODAY, DateFormat::DaySlash);
        assert_eq!(
            (q.title.as_str(), q.day),
            ("Dinner", Some(date(2026, 12, 5)))
        );
        let q = parse("Order 2 chairs", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Order 2 chairs");
        assert_eq!(q.start, None);
        let q = parse("Call May", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Call May");
        assert_eq!(q.day, None);
        let q = parse("Dentist at 8", TODAY, DateFormat::Named);
        assert_eq!(q.start, Some(t(8, 0, 0, 0)));
        assert_eq!(q.title, "Dentist");
    }

    #[test]
    fn repeats_on_given_days_start_on_the_first_of_them() {
        let q = parse("Standup every weekday 9:15", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Standup");
        assert_eq!(q.repeat, ["RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"]);
        assert_eq!(q.day, Some(TODAY));
        let q = parse("Football every sat", TODAY, DateFormat::Named);
        assert_eq!(q.day, Some(date(2026, 11, 21)));
        // From Friday 20th on, the first Monday.
        let q = parse("Review every mon from fri", TODAY, DateFormat::Named);
        assert_eq!(q.day, Some(date(2026, 11, 23)));
        let q = parse("Yoga every tue and thu 18", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Yoga");
        assert_eq!(q.repeat, ["RRULE:FREQ=WEEKLY;BYDAY=TU,TH"]);
        assert_eq!(q.day, Some(TODAY));
        assert_eq!(q.start, Some(t(18, 0, 0, 0)));
    }

    #[test]
    fn ranges_read_as_people_mean_them() {
        let r = |text: &str| {
            let q = parse(text, TODAY, DateFormat::Named);
            (q.start.map(|t| t.hour()), q.end.map(|t| t.hour()))
        };
        assert_eq!(r("Call 2-3pm"), (Some(14), Some(15)));
        assert_eq!(r("Lunch 12-1"), (Some(12), Some(13)));
        assert_eq!(r("Workshop 9-5"), (Some(9), Some(17)));
        assert_eq!(r("Party 22-1"), (Some(22), Some(1)));
        assert_eq!(r("Talk 11-1"), (Some(11), Some(13)));
        assert_eq!(r("Talk 11-1pm"), (Some(11), Some(13)));
        assert_eq!(r("Talk 2pm-3"), (Some(14), Some(15)));
        assert_eq!(r("Review 2 to 3pm"), (Some(14), Some(15)));
    }

    #[test]
    fn a_first_word_and_filler_words_stay_in_the_title() {
        let q = parse("Weekly review fri 14", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Weekly review");
        assert!(q.repeat.is_empty());
        let q = parse("Coffee with the team fri 10", TODAY, DateFormat::Named);
        assert_eq!(q.title, "Coffee with the team");
        assert!(q.people.is_empty());
        let q = parse("Standup every weekday", TODAY, DateFormat::Named);
        assert!(!q.day_typed, "the repeat's first day, not a typed one");
    }

    #[test]
    fn all_day_and_people() {
        let q = parse(
            "Offsite 24.11. all day with Anna and Bob",
            TODAY,
            DateFormat::Named,
        );
        assert_eq!(q.title, "Offsite");
        assert!(q.all_day);
        assert_eq!(q.day, Some(date(2026, 11, 24)));
        assert_eq!(q.people, ["Anna", "Bob"]);
    }
}
