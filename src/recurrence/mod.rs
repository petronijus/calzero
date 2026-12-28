//! RFC 5545 recurrence: `RRULE`, `EXRULE`, `RDATE` and `EXDATE` lines of a
//! series' master, expanded into the starts of its instances.
//!
//! Expansion runs on the wall clock, as RFC 5545 defines it: a weekly
//! meeting at 10:00 Prague time stays at 10:00 across the change to summer
//! time, so its UTC instant moves. Rules are expanded as civil date-times
//! starting at `DTSTART`'s wall-clock time in the series' zone; only then
//! is each one mapped to an instant, with the system's time zone database
//! (the same one the rest of calzero uses). A wall-clock time that does
//! not exist (inside a DST gap) maps to the later instant, one that exists
//! twice (a fold) to the earlier, as RFC 5545 says.
//!
//! Per period of the rule's frequency, the candidates are every day of the
//! period that passes all `BY*` day filters, crossed with the times from
//! `BYHOUR`/`BYMINUTE`/`BYSECOND`; `BYSETPOS` then picks from the sorted
//! candidates. Rule parts missing from the rule default to `DTSTART`'s, as
//! in RFC 5545 (and python-dateutil): a yearly rule without day parts
//! recurs on `DTSTART`'s month and day, a monthly one on its day of month,
//! a weekly one on its weekday. Days that do not exist (30 February) are
//! never candidates, so they are skipped, not moved.
//!
//! `DTSTART` itself is always an instance: it is where the user put the
//! event, even when it does not match the rule. When the rule does not
//! produce it, it is an extra instance and takes none of `COUNT`'s
//! occurrences: that is what Google does (checked on a test calendar,
//! 2026-11-16: `WEEKLY;BYDAY=MO;COUNT=2` started on a Tuesday gives the
//! Tuesday and two Mondays). RFC 5545 calls this case undefined (3.8.5.3)
//! and reads otherwise elsewhere (3.3.10); Google's answer is the one the
//! user sees in every other client.
//!
//! The work an expansion does follows the range asked for, not the age of
//! the series, and is capped: an absurd rule from the network yields
//! [`TooComplex`] instead of freezing the app.

use std::collections::HashSet;
use std::fmt;

use jiff::Timestamp;
use jiff::civil::{Date, DateTime, Time, Weekday};
use jiff::tz::TimeZone;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Frequency {
    Secondly,
    Minutely,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

/// One `BYDAY` entry: a weekday, optionally the n-th of its month or year
/// (`2TU`, `-1FR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeekdayNum {
    pub ordinal: Option<i8>,
    pub weekday: Weekday,
}

/// `UNTIL`, inclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Until {
    /// `UNTIL=20261231T225959Z`, what Google writes for timed series.
    Instant(Timestamp),
    /// `UNTIL=20261231`, for all-day series.
    Date(Date),
    /// `UNTIL=20261231T235959`: wall-clock time in the series' zone.
    Local(DateTime),
}

/// One `RRULE` (or `EXRULE`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    pub freq: Frequency,
    pub interval: u32,
    pub count: Option<u32>,
    pub until: Option<Until>,
    pub by_second: Vec<i8>,
    pub by_minute: Vec<i8>,
    pub by_hour: Vec<i8>,
    pub by_day: Vec<WeekdayNum>,
    pub by_month_day: Vec<i8>,
    pub by_year_day: Vec<i16>,
    pub by_week_no: Vec<i8>,
    pub by_month: Vec<i8>,
    pub by_set_pos: Vec<i16>,
    pub week_start: Weekday,
}

/// A value of an `RDATE` or `EXDATE` line.
#[derive(Debug, Clone)]
enum DateValue {
    /// `VALUE=DATE`.
    Date(Date),
    /// A UTC date-time (`…Z`).
    Instant(Timestamp),
    /// A wall-clock date-time in its `TZID`, else in the series' zone.
    Local(DateTime, Option<TimeZone>),
}

/// The recurrence lines of one series, parsed.
#[derive(Debug, Clone, Default)]
pub struct Recurrence {
    rules: Vec<Rule>,
    exrules: Vec<Rule>,
    rdates: Vec<DateValue>,
    exdates: Vec<DateValue>,
}

/// A recurrence line calzero cannot read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub line: String,
    pub reason: String,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "recurrence `{}`: {}", self.line, self.reason)
    }
}

impl std::error::Error for Error {}

impl Recurrence {
    /// Parses the `recurrence` lines of an event (`RRULE:…`, `EXDATE;…:…`).
    pub fn parse<S: AsRef<str>>(lines: &[S]) -> Result<Self, Error> {
        let mut set = Recurrence::default();
        for line in lines {
            let line = line.as_ref().trim();
            set.parse_line(line).map_err(|reason| Error {
                line: line.to_owned(),
                reason,
            })?;
        }
        Ok(set)
    }

    fn parse_line(&mut self, line: &str) -> Result<(), String> {
        let (head, value) = line
            .split_once(':')
            .ok_or("not a NAME:VALUE line".to_owned())?;
        let mut params = head.split(';');
        let name = params.next().unwrap_or_default().to_ascii_uppercase();
        let (mut tzid, mut value_type) = (None, None);
        for p in params {
            if let Some((k, v)) = p.split_once('=') {
                match k.to_ascii_uppercase().as_str() {
                    "TZID" => tzid = Some(v.trim_matches('"')),
                    "VALUE" => value_type = Some(v.to_ascii_uppercase()),
                    _ => {}
                }
            }
        }
        match name.as_str() {
            "RRULE" => self.rules.push(Rule::parse(value)?),
            "EXRULE" => self.exrules.push(Rule::parse(value)?),
            "RDATE" | "EXDATE" => {
                if value_type.as_deref() == Some("PERIOD") {
                    return Err("PERIOD values are not supported".into());
                }
                let zone = tzid
                    .map(|z| TimeZone::get(z).map_err(|_| format!("unknown time zone `{z}`")))
                    .transpose()?;
                let values = value
                    .split(',')
                    .map(|v| {
                        Ok(match parse_date_value(v.trim())? {
                            Parsed::Date(d) => DateValue::Date(d),
                            Parsed::Utc(t) => DateValue::Instant(t),
                            Parsed::Local(dt) => DateValue::Local(dt, zone.clone()),
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                if name == "RDATE" {
                    self.rdates.extend(values);
                } else {
                    self.exdates.extend(values);
                }
            }
            other => return Err(format!("unknown property `{other}`")),
        }
        Ok(())
    }

    /// The starts of a timed series' instances in `[from, to)`, ascending.
    /// `start` is the master's start, `zone` the series' zone.
    pub fn timed_starts(
        &self,
        start: Timestamp,
        zone: &TimeZone,
        from: Timestamp,
        to: Timestamp,
    ) -> Result<Vec<Timestamp>, TooComplex> {
        self.timed_starts_within(start, zone, from, to, &mut Budget::new())
    }

    fn timed_starts_within(
        &self,
        start: Timestamp,
        zone: &TimeZone,
        from: Timestamp,
        to: Timestamp,
        budget: &mut Budget,
    ) -> Result<Vec<Timestamp>, TooComplex> {
        let local_start = zone.to_datetime(start);
        // A day of slack on both ends covers any UTC offset between the
        // wall clock and `from`/`to`.
        let lower = add_seconds(zone.to_datetime(from), -86_400);
        let horizon = add_seconds(zone.to_datetime(to), 86_400);
        let window = Window {
            start: local_start,
            lower,
            horizon,
        };
        // The wall-clock start maps back to `start` itself: inside a DST
        // fold the civil time alone would pick the earlier of two instants.
        let instant = |c: DateTime| {
            if c == local_start {
                Some(start)
            } else {
                zone.to_ambiguous_timestamp(c).compatible().ok()
            }
        };

        let mut civil = |rules: &[Rule]| {
            let mut out = Vec::new();
            for rule in rules {
                let until_ok = |c: DateTime| match rule.until {
                    None => true,
                    Some(Until::Instant(u)) => instant(c).is_some_and(|t| t <= u),
                    Some(Until::Date(d)) => c.date() <= d,
                    Some(Until::Local(l)) => c <= l,
                };
                expand_rule(rule, window, &until_ok, &mut *budget, &mut out)?;
            }
            Ok::<_, TooComplex>(out)
        };
        let included = civil(&self.rules)?;
        let excluded_civil = civil(&self.exrules)?;
        let on_date = |d: Date| instant(d.to_datetime(local_start.time()));
        let resolve = |v: &DateValue| match v {
            DateValue::Instant(t) => Some(*t),
            DateValue::Local(dt, tz) => tz
                .as_ref()
                .unwrap_or(zone)
                .to_ambiguous_timestamp(*dt)
                .compatible()
                .ok(),
            DateValue::Date(d) => on_date(*d),
        };

        let mut starts: Vec<Timestamp> = included
            .into_iter()
            .filter_map(instant)
            .chain(std::iter::once(start))
            .chain(self.rdates.iter().filter_map(resolve))
            .collect();

        let mut excluded: HashSet<Timestamp> =
            excluded_civil.into_iter().filter_map(instant).collect();
        let mut excluded_dates = HashSet::new();
        for ex in &self.exdates {
            match ex {
                // A whole-day EXDATE on a timed series drops every instance
                // on that date.
                DateValue::Date(d) => {
                    excluded_dates.insert(*d);
                }
                other => excluded.extend(resolve(other)),
            }
        }
        starts.retain(|t| {
            *t >= from
                && *t < to
                && !excluded.contains(t)
                && !excluded_dates.contains(&zone.to_datetime(*t).date())
        });
        starts.sort();
        starts.dedup();
        Ok(starts)
    }

    /// The start dates of an all-day series' instances in `[from, to)`,
    /// ascending. `zone` resolves date-time values in `RDATE`/`EXDATE`
    /// (the calendar's zone).
    pub fn all_day_starts(
        &self,
        start: Date,
        zone: &TimeZone,
        from: Date,
        to: Date,
    ) -> Result<Vec<Date>, TooComplex> {
        let local_start = start.to_datetime(Time::midnight());
        let lower = from.to_datetime(Time::midnight());
        let horizon = to.to_datetime(Time::midnight());
        let window = Window {
            start: local_start,
            lower,
            horizon,
        };
        let mut budget = Budget::new();
        let mut civil = |rules: &[Rule]| {
            let mut out = Vec::new();
            for rule in rules {
                let until_ok = |c: DateTime| match rule.until {
                    None => true,
                    // A UTC `UNTIL` on an all-day series: its UTC date, the
                    // same for `T000000Z` and `T235959Z`.
                    Some(Until::Instant(u)) => c.date() <= u.to_zoned(TimeZone::UTC).date(),
                    Some(Until::Date(d)) => c.date() <= d,
                    Some(Until::Local(l)) => c.date() <= l.date(),
                };
                expand_rule(rule, window, &until_ok, &mut budget, &mut out)?;
            }
            Ok::<_, TooComplex>(out.into_iter().map(|c| c.date()).collect::<Vec<_>>())
        };
        let resolve = |v: &DateValue| match v {
            DateValue::Date(d) => *d,
            DateValue::Instant(t) => zone.to_datetime(*t).date(),
            DateValue::Local(dt, _) => dt.date(),
        };

        let mut starts = civil(&self.rules)?;
        starts.push(start);
        starts.extend(self.rdates.iter().map(resolve));
        let mut excluded: HashSet<Date> = civil(&self.exrules)?.into_iter().collect();
        excluded.extend(self.exdates.iter().map(resolve));
        starts.retain(|d| *d >= from && *d < to && !excluded.contains(d));
        starts.sort();
        starts.dedup();
        Ok(starts)
    }

    /// A moment no instance starts after, for a series whose master starts
    /// at `start` on its wall clock: the latest of the master's own start,
    /// each rule's `UNTIL` or `COUNT`-th occurrence, and the `RDATE`s.
    /// `None` when a rule has no end, or one too costly to find.
    ///
    /// Zones are left out: every wall-clock time and UTC instant is taken
    /// as it is written, so the true last start may be up to a day and a
    /// half later. The caller leaves room for that.
    pub fn last_start(&self, start: DateTime) -> Option<DateTime> {
        let utc = |t: Timestamp| TimeZone::UTC.to_datetime(t);
        let mut budget = Budget(COUNT_STEPS);
        let mut last = start;
        for rule in &self.rules {
            last = last.max(match (rule.until, rule.count) {
                (Some(Until::Instant(t)), _) => utc(t),
                (Some(Until::Date(d)), _) => d.to_datetime(Time::MAX),
                (Some(Until::Local(l)), _) => l,
                (None, Some(_)) => {
                    let whole = Window {
                        start,
                        lower: start,
                        horizon: DateTime::MAX,
                    };
                    let mut all = Vec::new();
                    expand_rule(rule, whole, &|_| true, &mut budget, &mut all).ok()?;
                    all.last().copied().unwrap_or(start)
                }
                (None, None) => return None,
            });
        }
        let dates = self.rdates.iter().map(|v| match v {
            DateValue::Date(d) => d.to_datetime(Time::MAX),
            DateValue::Instant(t) => utc(*t),
            DateValue::Local(l, _) => *l,
        });
        dates.chain([last]).max()
    }
}

impl Rule {
    /// Parses the value of an `RRULE` line (`FREQ=WEEKLY;BYDAY=MO,WE`).
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut freq = None;
        let mut rule = Rule {
            freq: Frequency::Daily,
            interval: 1,
            count: None,
            until: None,
            by_second: Vec::new(),
            by_minute: Vec::new(),
            by_hour: Vec::new(),
            by_day: Vec::new(),
            by_month_day: Vec::new(),
            by_year_day: Vec::new(),
            by_week_no: Vec::new(),
            by_month: Vec::new(),
            by_set_pos: Vec::new(),
            week_start: Weekday::Monday,
        };
        for part in s.split(';').filter(|p| !p.is_empty()) {
            let (key, value) = part
                .split_once('=')
                .ok_or_else(|| format!("`{part}` is not NAME=VALUE"))?;
            match key.to_ascii_uppercase().as_str() {
                "FREQ" => freq = Some(parse_frequency(value)?),
                "INTERVAL" => rule.interval = parse_number(value, 1, i64::from(u32::MAX))? as u32,
                "COUNT" => rule.count = Some(parse_number(value, 0, i64::from(u32::MAX))? as u32),
                "UNTIL" => {
                    rule.until = Some(match parse_date_value(value)? {
                        Parsed::Date(d) => Until::Date(d),
                        Parsed::Utc(t) => Until::Instant(t),
                        Parsed::Local(dt) => Until::Local(dt),
                    })
                }
                "BYSECOND" => rule.by_second = narrow(unsigned_list(value, 0, 60)?),
                "BYMINUTE" => rule.by_minute = narrow(unsigned_list(value, 0, 59)?),
                "BYHOUR" => rule.by_hour = narrow(unsigned_list(value, 0, 23)?),
                "BYDAY" => {
                    rule.by_day = value
                        .split(',')
                        .map(parse_weekday_num)
                        .collect::<Result<_, _>>()?
                }
                "BYMONTHDAY" => rule.by_month_day = narrow(signed_list(value, 31)?),
                "BYYEARDAY" => rule.by_year_day = signed_list(value, 366)?,
                "BYWEEKNO" => rule.by_week_no = narrow(signed_list(value, 53)?),
                "BYMONTH" => rule.by_month = narrow(unsigned_list(value, 1, 12)?),
                "BYSETPOS" => rule.by_set_pos = signed_list(value, 366)?,
                "WKST" => rule.week_start = parse_weekday(value)?,
                k if k.starts_with("X-") => {}
                other => return Err(format!("unknown rule part `{other}`")),
            }
        }
        rule.freq = freq.ok_or("FREQ is missing")?;
        Ok(rule)
    }
}

// ── expansion ───────────────────────────────────────────────────────────

/// A rule with `DTSTART`'s defaults filled in.
struct Effective<'a> {
    rule: &'a Rule,
    by_month_day: Vec<i8>,
    by_day: Vec<WeekdayNum>,
    by_month: Vec<i8>,
    /// Ordinal `BYDAY` entries count within the month, else the year.
    ordinal_in_month: bool,
    hours: Vec<i8>,
    minutes: Vec<i8>,
    seconds: Vec<i8>,
}

/// The part of the time of day a sub-daily period fixes.
#[derive(Clone, Copy)]
enum Fixed {
    None,
    Hour(i8),
    Minute(i8, i8),
    Second(i8, i8, i8),
}

impl<'a> Effective<'a> {
    fn new(rule: &'a Rule, start: DateTime) -> Self {
        let (mut by_month_day, mut by_day, mut by_month) = (
            rule.by_month_day.clone(),
            rule.by_day.clone(),
            rule.by_month.clone(),
        );
        if rule.by_week_no.is_empty()
            && rule.by_year_day.is_empty()
            && rule.by_month_day.is_empty()
            && rule.by_day.is_empty()
        {
            match rule.freq {
                Frequency::Yearly => {
                    if by_month.is_empty() {
                        by_month = vec![start.month()];
                    }
                    by_month_day = vec![start.day()];
                }
                Frequency::Monthly => by_month_day = vec![start.day()],
                Frequency::Weekly => {
                    by_day = vec![WeekdayNum {
                        ordinal: None,
                        weekday: start.weekday(),
                    }]
                }
                _ => {}
            }
        }
        let or = |list: &[i8], default: i8| {
            if list.is_empty() {
                vec![default]
            } else {
                let mut v = list.to_vec();
                v.sort_unstable();
                v.dedup();
                v
            }
        };
        Effective {
            ordinal_in_month: rule.freq == Frequency::Monthly
                || (rule.freq == Frequency::Yearly && !by_month.is_empty()),
            rule,
            by_month_day,
            by_day,
            by_month,
            hours: or(&rule.by_hour, start.hour()),
            minutes: or(&rule.by_minute, start.minute()),
            seconds: or(&rule.by_second, start.second()),
        }
    }

    fn day_matches(&self, d: Date, dn: i64) -> bool {
        let r = self.rule;
        if !self.by_month.is_empty() && !self.by_month.contains(&d.month()) {
            return false;
        }
        if !r.by_week_no.is_empty() && !week_matches(&r.by_week_no, d, dn, r.week_start) {
            return false;
        }
        if !r.by_year_day.is_empty() {
            let (doy, len) = (d.day_of_year(), d.days_in_year());
            if !r
                .by_year_day
                .iter()
                .any(|&n| n == doy || (n < 0 && len + 1 + n == doy))
            {
                return false;
            }
        }
        if !self.by_month_day.is_empty() {
            let (day, len) = (d.day(), d.days_in_month());
            if !self
                .by_month_day
                .iter()
                .any(|&n| n == day || (n < 0 && len + 1 + n == day))
            {
                return false;
            }
        }
        if !self.by_day.is_empty() {
            let ordinals_apply = matches!(r.freq, Frequency::Monthly | Frequency::Yearly);
            let (from_start, from_end) = if self.ordinal_in_month {
                let (day, len) = (i16::from(d.day()), i16::from(d.days_in_month()));
                ((day - 1) / 7 + 1, (len - day) / 7 + 1)
            } else {
                let (doy, len) = (d.day_of_year(), d.days_in_year());
                ((doy - 1) / 7 + 1, (len - doy) / 7 + 1)
            };
            let weekday = d.weekday();
            if !self.by_day.iter().any(|e| {
                e.weekday == weekday
                    && match e.ordinal {
                        Some(n) if ordinals_apply => {
                            let n = i16::from(n);
                            n == from_start || -n == from_end
                        }
                        _ => true,
                    }
            }) {
                return false;
            }
        }
        true
    }

    /// The times of day a period contributes, sorted.
    fn times(&self, fixed: Fixed) -> Vec<Time> {
        let r = self.rule;
        let allowed = |list: &[i8], v: i8| list.is_empty() || list.contains(&v);
        let (hours, minutes, seconds) = match fixed {
            Fixed::None => (
                self.hours.clone(),
                self.minutes.clone(),
                self.seconds.clone(),
            ),
            Fixed::Hour(h) if allowed(&r.by_hour, h) => {
                (vec![h], self.minutes.clone(), self.seconds.clone())
            }
            Fixed::Minute(h, m) if allowed(&r.by_hour, h) && allowed(&r.by_minute, m) => {
                (vec![h], vec![m], self.seconds.clone())
            }
            Fixed::Second(h, m, s)
                if allowed(&r.by_hour, h)
                    && allowed(&r.by_minute, m)
                    && allowed(&r.by_second, s) =>
            {
                (vec![h], vec![m], vec![s])
            }
            _ => return Vec::new(),
        };
        let mut out = Vec::with_capacity(hours.len() * minutes.len() * seconds.len());
        for &h in &hours {
            for &m in &minutes {
                for &s in &seconds {
                    // A leap second (60) has no civil time; it is skipped.
                    if let Ok(t) = Time::new(h, m, s, 0) {
                        out.push(t);
                    }
                }
            }
        }
        out
    }
}

/// The most work one expansion may do: periods visited plus days examined
/// plus candidates built, over every rule of the set. A plain daily series
/// from 1990 needs about 13 000; reaching the limit takes a hostile or
/// absurd rule (a `MINUTELY` series counted from 1900, every second of
/// every day), which would otherwise freeze the app.
const MAX_STEPS: u64 = 2_000_000;

/// The most work finding the end of a series that counts its occurrences
/// may take ([`Recurrence::last_start`]), in the same steps: a daily series
/// of 30 000. It is done once for each version of an event stored.
const COUNT_STEPS: u64 = 100_000;

/// The most candidates one period may produce before `BYSETPOS`: a day of
/// every minute is 1 440, a year of every day 366.
const MAX_PERIOD_CANDIDATES: usize = 10_000;

/// A rule too expensive to expand (see [`MAX_STEPS`]); the caller shows
/// the series' first instance alone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooComplex;

impl fmt::Display for TooComplex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("recurrence too complex to expand")
    }
}

impl std::error::Error for TooComplex {}

struct Budget(u64);

/// Civil bounds of one expansion: the series' `DTSTART`, and the range of
/// occurrences wanted (both inclusive).
#[derive(Clone, Copy)]
struct Window {
    start: DateTime,
    lower: DateTime,
    horizon: DateTime,
}

impl Budget {
    fn new() -> Self {
        Budget(MAX_STEPS)
    }

    #[cfg(test)]
    fn spent(&self) -> u64 {
        MAX_STEPS - self.0
    }

    fn spend(&mut self, steps: u64) -> Result<(), TooComplex> {
        self.0 = self.0.checked_sub(steps).ok_or(TooComplex)?;
        Ok(())
    }
}

/// Appends `rule`'s occurrences in `[lower, horizon]` (civil, inclusive)
/// to `out`, ascending, honouring `COUNT` and `UNTIL` (`until_ok`).
///
/// Without `COUNT`, nothing before `lower` matters, so the walk starts at
/// the period just before it instead of at `DTSTART`: the cost follows the
/// range shown, not the series' age. With `COUNT` every earlier occurrence
/// must be counted, but is neither stored nor converted.
///
/// `DTSTART` counts toward `COUNT` only when the rule produces it (see
/// the module's notes).
fn expand_rule(
    rule: &Rule,
    window: Window,
    until_ok: &dyn Fn(DateTime) -> bool,
    budget: &mut Budget,
    out: &mut Vec<DateTime>,
) -> Result<(), TooComplex> {
    let Window {
        start,
        lower,
        horizon,
    } = window;
    if rule.count == Some(0) {
        return Ok(());
    }
    let eff = Effective::new(rule, start);
    let interval = i64::from(rule.interval);
    let start_dn = day_number(start.date());
    let start_secs = start_dn * 86_400 + seconds_of_day(start.time());
    let horizon_dn = day_number(horizon.date());
    let unit = match rule.freq {
        Frequency::Hourly => 3_600,
        Frequency::Minutely => 60,
        _ => 1,
    };
    let week_back = (weekday_of(start_dn) - offset(rule.week_start)).rem_euclid(7);

    // The first period that can hold an occurrence at or after `lower`,
    // one period early to be safe.
    let first_k = if rule.count.is_some() || lower <= start {
        0
    } else {
        let lower_dn = day_number(lower.date());
        let lower_secs = lower_dn * 86_400 + seconds_of_day(lower.time());
        let periods = match rule.freq {
            Frequency::Yearly => i64::from(lower.year()) - i64::from(start.year()),
            Frequency::Monthly => {
                (i64::from(lower.year()) * 12 + i64::from(lower.month()))
                    - (i64::from(start.year()) * 12 + i64::from(start.month()))
            }
            Frequency::Weekly => (lower_dn - (start_dn - week_back)).div_euclid(7),
            Frequency::Daily => lower_dn - start_dn,
            _ => (lower_secs - (start_secs - start_secs.rem_euclid(unit))).div_euclid(unit),
        };
        (periods.div_euclid(interval) - 1).max(0)
    };

    let mut emitted: u32 = 0;
    let mut candidates: Vec<DateTime> = Vec::new();
    let truncated_start = start_secs - start_secs.rem_euclid(unit);
    let mut next_k = first_k;
    loop {
        let k = next_k;
        next_k += 1;
        budget.spend(1)?;
        let Some(step) = k.checked_mul(interval) else {
            return Ok(());
        };
        let (first_dn, days, fixed) = match rule.freq {
            Frequency::Yearly => {
                let Some(jan1) = civil_date(i64::from(start.year()) + step, 1, 1) else {
                    return Ok(());
                };
                (
                    day_number(jan1),
                    i64::from(jan1.days_in_year()),
                    Fixed::None,
                )
            }
            Frequency::Monthly => {
                let index = i64::from(start.year()) * 12 + i64::from(start.month()) - 1 + step;
                let Some(first) = civil_date(index.div_euclid(12), index.rem_euclid(12) + 1, 1)
                else {
                    return Ok(());
                };
                (
                    day_number(first),
                    i64::from(first.days_in_month()),
                    Fixed::None,
                )
            }
            Frequency::Weekly => (start_dn - week_back + 7 * step, 7, Fixed::None),
            Frequency::Daily => (start_dn + step, 1, Fixed::None),
            Frequency::Hourly | Frequency::Minutely | Frequency::Secondly => {
                let Some(at) = step.checked_mul(unit).map(|s| truncated_start + s) else {
                    return Ok(());
                };
                let tod = at.rem_euclid(86_400);
                let (h, m, s) = ((tod / 3_600) as i8, (tod / 60 % 60) as i8, (tod % 60) as i8);
                let fixed = match rule.freq {
                    Frequency::Hourly => Fixed::Hour(h),
                    Frequency::Minutely => Fixed::Minute(h, m),
                    _ => Fixed::Second(h, m, s),
                };
                (at.div_euclid(86_400), 1, fixed)
            }
        };
        if first_dn > horizon_dn {
            return Ok(());
        }
        if !matches!(fixed, Fixed::None) {
            // A sub-daily period on a day the day filters reject: jump to
            // the first period of the next day instead of visiting every
            // hour, minute or second of it.
            let Some(d) = from_day_number(first_dn) else {
                return Ok(());
            };
            if !eff.day_matches(d, first_dn) {
                let next_day = (first_dn + 1) * 86_400 - truncated_start;
                let per_period = interval * unit;
                next_k = next_k.max(
                    next_day.div_euclid(per_period)
                        + i64::from(next_day.rem_euclid(per_period) != 0),
                );
                continue;
            }
        }

        candidates.clear();
        let times = eff.times(fixed);
        if !times.is_empty() {
            budget.spend(days as u64)?;
            for dn in first_dn..first_dn + days {
                let Some(d) = from_day_number(dn) else {
                    return Ok(());
                };
                if eff.day_matches(d, dn) {
                    candidates.extend(times.iter().map(|t| d.to_datetime(*t)));
                    if candidates.len() > MAX_PERIOD_CANDIDATES {
                        return Err(TooComplex);
                    }
                }
            }
            budget.spend(candidates.len() as u64)?;
        }
        if !rule.by_set_pos.is_empty() {
            candidates = select_positions(&candidates, &rule.by_set_pos);
        }
        for &c in &candidates {
            if c < start {
                continue;
            }
            if c > horizon || !until_ok(c) {
                return Ok(());
            }
            emitted += 1;
            if rule.count.is_some_and(|n| emitted > n) {
                return Ok(());
            }
            if c >= lower {
                out.push(c);
            }
        }
    }
}

/// `BYSETPOS`: the n-th candidates of the sorted period set (negative from
/// the end), sorted again.
fn select_positions(candidates: &[DateTime], positions: &[i16]) -> Vec<DateTime> {
    let len = candidates.len() as i64;
    let mut out: Vec<DateTime> = positions
        .iter()
        .filter_map(|&p| {
            let i = if p > 0 {
                i64::from(p) - 1
            } else {
                len + i64::from(p)
            };
            usize::try_from(i)
                .ok()
                .and_then(|i| candidates.get(i).copied())
        })
        .collect();
    out.sort();
    out.dedup();
    out
}

/// `BYWEEKNO`: weeks start on `week_start`; week 1 is the first with at
/// least four days in the year. A day belongs to the week-numbering year
/// its week falls in (30 December can be in week 1 of the next year).
fn week_matches(weeks: &[i8], d: Date, dn: i64, week_start: Weekday) -> bool {
    let Some((week, weeks_in_year)) = week_number(d, dn, week_start) else {
        return false;
    };
    weeks.iter().any(|&n| {
        let n = i64::from(n);
        n == week || (n < 0 && weeks_in_year + 1 + n == week)
    })
}

/// The week number of `d` and the number of weeks in its week-numbering
/// year.
fn week_number(d: Date, dn: i64, week_start: Weekday) -> Option<(i64, i64)> {
    let y = i64::from(d.year());
    let this = week1_start(y, week_start)?;
    if dn < this {
        let prev = week1_start(y - 1, week_start)?;
        return Some(((dn - prev) / 7 + 1, (this - prev) / 7));
    }
    let next = week1_start(y + 1, week_start)?;
    if dn >= next {
        let after = week1_start(y + 2, week_start)?;
        return Some((1, (after - next) / 7));
    }
    Some(((dn - this) / 7 + 1, (next - this) / 7))
}

/// The day number of the first day of week 1 of `year`.
fn week1_start(year: i64, week_start: Weekday) -> Option<i64> {
    let jan1 = day_number(civil_date(year, 1, 1)?);
    let into_week = (weekday_of(jan1) - offset(week_start)).rem_euclid(7);
    Some(if into_week <= 3 {
        jan1 - into_week
    } else {
        jan1 + 7 - into_week
    })
}

// ── civil arithmetic ────────────────────────────────────────────────────
//
// Expansion walks millions of days in the worst case, so dates are handled
// as day numbers (days since 1970-01-01, proleptic Gregorian; Howard
// Hinnant's algorithms) instead of through checked span arithmetic.

fn day_number(d: Date) -> i64 {
    let (y, m, day) = (
        i64::from(d.year()),
        i64::from(d.month()),
        i64::from(d.day()),
    );
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `None` outside the years jiff supports (-9999..=9999).
fn from_day_number(n: i64) -> Option<Date> {
    let z = n + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    civil_date(year, month, day)
}

fn civil_date(year: i64, month: i64, day: i64) -> Option<Date> {
    Date::new(
        i16::try_from(year).ok()?,
        i8::try_from(month).ok()?,
        i8::try_from(day).ok()?,
    )
    .ok()
}

/// Monday = 0.
fn offset(w: Weekday) -> i64 {
    i64::from(w.to_monday_zero_offset())
}

/// The weekday of a day number, Monday = 0 (1970-01-01 was a Thursday).
fn weekday_of(dn: i64) -> i64 {
    (dn + 3).rem_euclid(7)
}

fn seconds_of_day(t: Time) -> i64 {
    i64::from(t.hour()) * 3_600 + i64::from(t.minute()) * 60 + i64::from(t.second())
}

fn add_seconds(dt: DateTime, secs: i64) -> DateTime {
    let total = day_number(dt.date()) * 86_400 + seconds_of_day(dt.time()) + secs;
    let tod = total.rem_euclid(86_400);
    match (
        from_day_number(total.div_euclid(86_400)),
        Time::new(
            (tod / 3_600) as i8,
            (tod / 60 % 60) as i8,
            (tod % 60) as i8,
            0,
        ),
    ) {
        (Some(d), Ok(t)) => d.to_datetime(t),
        // Past the last representable day: the end of time is far enough.
        _ => DateTime::MAX,
    }
}

// ── splitting a series ──────────────────────────────────────────────────

/// An `RDATE` or `EXDATE` line split at `at`: the line with the values
/// before it, and the one with the values from it on (`None` where no
/// value is left). A date counts from the start of its day in `zone`, a
/// wall-clock value in its `TZID`, else in `zone`. Any other line comes
/// back as it is on both sides.
pub fn split_date_line(
    line: &str,
    at: Timestamp,
    zone: &TimeZone,
) -> Result<(Option<String>, Option<String>), Error> {
    let fail = |reason: String| Error {
        line: line.to_owned(),
        reason,
    };
    let Some((head, value)) = line.split_once(':') else {
        return Err(fail("not a NAME:VALUE line".into()));
    };
    let mut params = head.split(';');
    let name = params.next().unwrap_or_default().to_ascii_uppercase();
    if name != "RDATE" && name != "EXDATE" {
        return Ok((Some(line.to_owned()), Some(line.to_owned())));
    }
    let tzid = params
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.eq_ignore_ascii_case("TZID"))
        .map(|(_, v)| {
            TimeZone::get(v.trim_matches('"')).map_err(|_| fail(format!("unknown time zone `{v}`")))
        })
        .transpose()?;
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for v in value.split(',').map(str::trim) {
        let instant = match parse_date_value(v).map_err(fail)? {
            Parsed::Date(d) => d
                .to_zoned(zone.clone())
                .map_err(|e| fail(e.to_string()))?
                .timestamp(),
            Parsed::Utc(t) => t,
            Parsed::Local(dt) => dt
                .to_zoned(tzid.clone().unwrap_or_else(|| zone.clone()))
                .map_err(|e| fail(e.to_string()))?
                .timestamp(),
        };
        if instant < at {
            before.push(v);
        } else {
            after.push(v);
        }
    }
    let join =
        |values: Vec<&str>| (!values.is_empty()).then(|| format!("{head}:{}", values.join(",")));
    Ok((join(before), join(after)))
}

/// An `RDATE` or `EXDATE` line with every value moved by `days` and then
/// `minutes` on the wall clock (of its `TZID`, else `zone`; a UTC value
/// on `zone`'s wall clock), written back in the form it had. Any other
/// line comes back as it is.
pub fn shift_date_line(
    line: &str,
    days: i64,
    minutes: i64,
    zone: &TimeZone,
) -> Result<String, Error> {
    use jiff::ToSpan;
    let fail = |reason: String| Error {
        line: line.to_owned(),
        reason,
    };
    let Some((head, value)) = line.split_once(':') else {
        return Err(fail("not a NAME:VALUE line".into()));
    };
    let mut params = head.split(';');
    let name = params.next().unwrap_or_default().to_ascii_uppercase();
    if (name != "RDATE" && name != "EXDATE") || (days == 0 && minutes == 0) {
        return Ok(line.to_owned());
    }
    let tz = params
        .filter_map(|p| p.split_once('='))
        .find(|(k, _)| k.eq_ignore_ascii_case("TZID"))
        .map(|(_, v)| {
            TimeZone::get(v.trim_matches('"')).map_err(|_| fail(format!("unknown time zone `{v}`")))
        })
        .transpose()?
        .unwrap_or_else(|| zone.clone());
    let mut out = Vec::new();
    for v in value.split(',').map(str::trim) {
        let shifted = match parse_date_value(v).map_err(fail)? {
            Parsed::Date(d) => d
                .checked_add((days + (minutes as f64 / 1440.0).round() as i64).days())
                .map_err(|e| fail(e.to_string()))?
                .strftime("%Y%m%d")
                .to_string(),
            Parsed::Local(dt) => dt
                .to_zoned(tz.clone())
                .and_then(|z| z.checked_add(days.days()))
                .and_then(|z| z.checked_add(minutes.minutes()))
                .map_err(|e| fail(e.to_string()))?
                .datetime()
                .strftime("%Y%m%dT%H%M%S")
                .to_string(),
            Parsed::Utc(t) => t
                .to_zoned(zone.clone())
                .checked_add(days.days())
                .and_then(|z| z.checked_add(minutes.minutes()))
                .map_err(|e| fail(e.to_string()))?
                .timestamp()
                .strftime("%Y%m%dT%H%M%SZ")
                .to_string(),
        };
        out.push(shifted);
    }
    Ok(format!("{head}:{}", out.join(",")))
}

// ── value parsing ───────────────────────────────────────────────────────

enum Parsed {
    Date(Date),
    Utc(Timestamp),
    Local(DateTime),
}

/// `YYYYMMDD`, `YYYYMMDDTHHMMSS` or `YYYYMMDDTHHMMSSZ`.
fn parse_date_value(s: &str) -> Result<Parsed, String> {
    let bad = || format!("invalid date or date-time `{s}`");
    let digits = |r: std::ops::Range<usize>| -> Result<i64, String> {
        let part = s.get(r).ok_or_else(bad)?;
        if !part.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        part.parse().map_err(|_| bad())
    };
    let date = civil_date(digits(0..4)?, digits(4..6)?, digits(6..8)?).ok_or_else(bad)?;
    if s.len() == 8 {
        return Ok(Parsed::Date(date));
    }
    if !(s.len() == 15 || s.len() == 16) || s.as_bytes()[8] != b'T' {
        return Err(bad());
    }
    let time = Time::new(
        digits(9..11)? as i8,
        digits(11..13)? as i8,
        digits(13..15)? as i8,
        0,
    )
    .map_err(|_| bad())?;
    let dt = date.to_datetime(time);
    match s.as_bytes().get(15) {
        None => Ok(Parsed::Local(dt)),
        Some(b'Z') => TimeZone::UTC
            .to_ambiguous_timestamp(dt)
            .compatible()
            .map(Parsed::Utc)
            .map_err(|_| bad()),
        Some(_) => Err(bad()),
    }
}

fn parse_frequency(s: &str) -> Result<Frequency, String> {
    Ok(match s.to_ascii_uppercase().as_str() {
        "SECONDLY" => Frequency::Secondly,
        "MINUTELY" => Frequency::Minutely,
        "HOURLY" => Frequency::Hourly,
        "DAILY" => Frequency::Daily,
        "WEEKLY" => Frequency::Weekly,
        "MONTHLY" => Frequency::Monthly,
        "YEARLY" => Frequency::Yearly,
        other => return Err(format!("unknown FREQ `{other}`")),
    })
}

fn parse_weekday(s: &str) -> Result<Weekday, String> {
    Ok(match s.to_ascii_uppercase().as_str() {
        "MO" => Weekday::Monday,
        "TU" => Weekday::Tuesday,
        "WE" => Weekday::Wednesday,
        "TH" => Weekday::Thursday,
        "FR" => Weekday::Friday,
        "SA" => Weekday::Saturday,
        "SU" => Weekday::Sunday,
        other => return Err(format!("unknown weekday `{other}`")),
    })
}

fn parse_weekday_num(s: &str) -> Result<WeekdayNum, String> {
    let s = s.trim();
    let split = s
        .len()
        .checked_sub(2)
        .filter(|_| s.is_ascii())
        .ok_or_else(|| format!("invalid BYDAY `{s}`"))?;
    let (num, day) = s.split_at(split);
    let weekday = parse_weekday(day)?;
    let ordinal = if num.is_empty() {
        None
    } else {
        let n: i8 = num
            .trim_start_matches('+')
            .parse()
            .map_err(|_| format!("invalid BYDAY `{s}`"))?;
        if n == 0 || !(-53..=53).contains(&n) {
            return Err(format!("invalid BYDAY `{s}`"));
        }
        Some(n)
    };
    Ok(WeekdayNum { ordinal, weekday })
}

fn parse_number(s: &str, min: i64, max: i64) -> Result<i64, String> {
    s.trim()
        .trim_start_matches('+')
        .parse::<i64>()
        .ok()
        .filter(|n| (min..=max).contains(n))
        .ok_or_else(|| format!("`{s}` is not a number in {min}..={max}"))
}

fn unsigned_list(s: &str, min: i64, max: i64) -> Result<Vec<i16>, String> {
    s.split(',')
        .map(|v| parse_number(v, min, max).map(|n| n as i16))
        .collect()
}

/// `±1..=max`, never 0.
fn signed_list(s: &str, max: i64) -> Result<Vec<i16>, String> {
    s.split(',')
        .map(|v| {
            let n = parse_number(v.trim().trim_start_matches('-'), 1, max)?;
            Ok((if v.trim().starts_with('-') { -n } else { n }) as i16)
        })
        .collect()
}

/// Lists whose range fits an `i8`.
fn narrow(v: Vec<i16>) -> Vec<i8> {
    v.into_iter().map(|n| n as i8).collect()
}

#[cfg(test)]
mod tests;
