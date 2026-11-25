//! Changing events that exist: which copy a change goes to, and what
//! Google gets for it (new times, a deletion's local trace, a duplicate).
//!
//! A merged occurrence holds every calendar's copy of one event
//! ([`Occurrence::copies`]). A change goes to the copy whose change
//! reaches the event: the organiser's (`organizer.self`), on a calendar
//! the account may write; never just to the copy shown. A guest's copy
//! takes only an answer (RSVP): even with `guestsCanModify`, Google keeps
//! a guest's change to that guest's copy.

use jiff::civil::Date;
use jiff::tz::TimeZone;
use jiff::{SignedDuration, Timestamp, ToSpan};
use serde_json::{Map, Value, json};

use super::occurrence::Occurrence;
use crate::event::{EditFacts, EventTime, OriginalStart};
use crate::store::CalendarKey;

/// The copy of an occurrence a change goes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub cal: CalendarKey,
    /// The event's id in that calendar: an instance's for an occurrence
    /// of a series (`<master>_<start>`), else the event's.
    pub id: String,
    pub master_id: Option<String>,
    pub original_start: Option<OriginalStart>,
    /// The version the user saw; `None` for a generated instance.
    pub etag: Option<String>,
    pub edit: EditFacts,
    pub time: EventTime,
    /// A series master shown alone: a change of "this event" would change
    /// the whole series.
    pub unexpanded_series: bool,
}

impl Target {
    /// One occurrence of a series (an instance or a changed one).
    pub fn is_recurring(&self) -> bool {
        self.master_id.is_some() || self.unexpanded_series
    }

    /// Whether changing it raises the questions "which instances?" (a
    /// series) or "tell the guests?" (others are invited).
    pub fn needs_asking(&self) -> bool {
        self.is_recurring() || self.edit.guests > 0
    }
}

/// Why an occurrence cannot be changed here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// No copy is on a calendar the account may write.
    ReadOnly,
    /// The account is a guest: only the organiser changes it (an answer
    /// is still possible).
    Guest,
}

impl Refused {
    pub fn message(self) -> &'static str {
        match self {
            Refused::ReadOnly => "this calendar is read-only",
            Refused::Guest => "only the organiser can change it",
        }
    }
}

/// The copy of `o` a change goes to; `writable` says which calendars the
/// account may write.
pub fn target(o: &Occurrence, writable: impl Fn(CalendarKey) -> bool) -> Result<Target, Refused> {
    let shown = Target {
        cal: o.cal,
        id: o.id.clone(),
        master_id: o.master_id.clone(),
        original_start: o.original_start,
        etag: o.etag.clone(),
        edit: o.edit,
        time: o.time.clone(),
        unexpanded_series: o.unexpanded_series,
    };
    let copies = std::iter::once(shown).chain(o.copies.iter().map(|c| Target {
        cal: c.cal,
        id: c.id.clone(),
        master_id: c.master_id.clone(),
        original_start: c.original_start,
        etag: c.etag.clone(),
        edit: c.edit,
        time: c.time.clone(),
        unexpanded_series: c.unexpanded_series,
    }));
    let writable: Vec<Target> = copies.filter(|t| writable(t.cal)).collect();
    if writable.is_empty() {
        return Err(Refused::ReadOnly);
    }
    writable
        .iter()
        .find(|t| t.edit.changes_reach_everyone())
        .cloned()
        .ok_or(Refused::Guest)
}

/// `time` moved so it starts at `start`, keeping its length (an all-day
/// event moves by whole days to `start`'s date in `zone`).
pub fn moved_to(time: &EventTime, start: Timestamp, zone: &TimeZone) -> Option<EventTime> {
    match time {
        EventTime::Timed {
            start: old,
            end,
            start_zone,
            end_zone,
        } => {
            let length = end.duration_since(*old);
            Some(EventTime::Timed {
                start,
                end: start.checked_add(length).ok()?,
                start_zone: start_zone.clone(),
                end_zone: end_zone.clone(),
            })
        }
        EventTime::AllDay { start: old, .. } => {
            let day = start.to_zoned(zone.clone()).date();
            shifted_days(time, old.until(day).ok()?.get_days().into())
        }
    }
}

/// A move on the wall clock: whole days, then minutes. A day is a day
/// on the calendar, so an event at 09:00 is at 09:00 the next day across
/// a change to or from summer time (never 08:00 or 10:00).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WallShift {
    pub days: i64,
    pub minutes: i64,
}

impl WallShift {
    pub fn days(days: i64) -> Self {
        Self { days, minutes: 0 }
    }

    pub fn minutes(minutes: i64) -> Self {
        Self { days: 0, minutes }
    }

    /// From the wall time of `from` to that of `to`, in `zone`.
    pub fn between(from: Timestamp, to: Timestamp, zone: &TimeZone) -> Self {
        let (a, b) = (from.to_zoned(zone.clone()), to.to_zoned(zone.clone()));
        let minute = |z: &jiff::Zoned| i64::from(z.hour()) * 60 + i64::from(z.minute());
        Self {
            days: a
                .date()
                .until(b.date())
                .map(|s| i64::from(s.get_days()))
                .unwrap_or(0),
            minutes: minute(&b) - minute(&a),
        }
    }

    /// From one all-day date to another.
    pub fn between_days(from: Date, to: Date) -> Self {
        Self::days(from.until(to).map(|s| i64::from(s.get_days())).unwrap_or(0))
    }
}

/// `time` moved by `by` on the wall clock of its own zone (else `zone`),
/// keeping its length; an all-day event moves by whole days (minutes of a
/// day or more count as days, rounded to the nearest).
pub fn shifted(time: &EventTime, by: WallShift, zone: &TimeZone) -> Option<EventTime> {
    match time {
        EventTime::Timed {
            start,
            end,
            start_zone,
            end_zone,
        } => {
            let tz = start_zone
                .as_deref()
                .and_then(|z| TimeZone::get(z).ok())
                .unwrap_or_else(|| zone.clone());
            let new_start = start
                .to_zoned(tz)
                .checked_add(by.days.days())
                .ok()?
                .checked_add(by.minutes.minutes())
                .ok()?
                .timestamp();
            Some(EventTime::Timed {
                start: new_start,
                end: new_start.checked_add(end.duration_since(*start)).ok()?,
                start_zone: start_zone.clone(),
                end_zone: end_zone.clone(),
            })
        }
        EventTime::AllDay { .. } => {
            let extra = (by.minutes as f64 / 1440.0).round() as i64;
            shifted_days(time, by.days + extra)
        }
    }
}

/// An all-day `time` moved by `days`; a timed one is left as it is.
pub fn shifted_days(time: &EventTime, days: i64) -> Option<EventTime> {
    match time {
        EventTime::AllDay { start, end } => Some(EventTime::AllDay {
            start: start.checked_add(days.days()).ok()?,
            end: end.checked_add(days.days()).ok()?,
        }),
        timed => Some(timed.clone()),
    }
}

/// `time` with its end moved to `end`; at least `min` long.
pub fn with_end(time: &EventTime, end: Timestamp, min: SignedDuration) -> Option<EventTime> {
    match time {
        EventTime::Timed {
            start,
            start_zone,
            end_zone,
            ..
        } => Some(EventTime::Timed {
            start: *start,
            end: end.max(start.checked_add(min).ok()?),
            start_zone: start_zone.clone(),
            end_zone: end_zone.clone(),
        }),
        EventTime::AllDay { .. } => None,
    }
}

/// `time` with its start moved to `start`; at least `min` long.
pub fn with_start(time: &EventTime, start: Timestamp, min: SignedDuration) -> Option<EventTime> {
    match time {
        EventTime::Timed {
            end,
            start_zone,
            end_zone,
            ..
        } => Some(EventTime::Timed {
            start: start.min(end.checked_sub(min).ok()?),
            end: *end,
            start_zone: start_zone.clone(),
            end_zone: end_zone.clone(),
        }),
        EventTime::AllDay { .. } => None,
    }
}

/// An all-day `time` whose last day is `last` (it ends the day after);
/// at least one day long.
pub fn with_last_day(time: &EventTime, last: Date) -> Option<EventTime> {
    match time {
        EventTime::AllDay { start, .. } => Some(EventTime::AllDay {
            start: *start,
            end: last.max(*start).tomorrow().ok()?,
        }),
        EventTime::Timed { .. } => None,
    }
}

/// The `start` and `end` Google gets for `time`. A timed event keeps its
/// own zone (`timeZone`), else takes `calendar_zone`; the wall-clock time
/// goes with it, so a series keeps its local time across summer time. The
/// other form of each field is cleared, so a change between timed and
/// all-day replaces it whole.
pub fn time_changes(time: &EventTime, calendar_zone: Option<&str>) -> Value {
    match time {
        EventTime::Timed {
            start,
            end,
            start_zone,
            end_zone,
        } => {
            let point = |at: Timestamp, zone: Option<&str>| match zone
                .and_then(|z| TimeZone::get(z).ok().map(|tz| (z, tz)))
            {
                Some((name, tz)) => json!({
                    "dateTime": at.to_zoned(tz).strftime("%Y-%m-%dT%H:%M:%S%:z").to_string(),
                    "timeZone": name,
                    "date": null,
                }),
                None => json!({
                    "dateTime": at.strftime("%Y-%m-%dT%H:%M:%SZ").to_string(),
                    "date": null,
                }),
            };
            json!({
                "start": point(*start, start_zone.as_deref().or(calendar_zone)),
                "end": point(*end, end_zone.as_deref().or(start_zone.as_deref()).or(calendar_zone)),
            })
        }
        EventTime::AllDay { start, end } => json!({
            "start": {"date": start.to_string(), "dateTime": null, "timeZone": null},
            "end": {"date": end.to_string(), "dateTime": null, "timeZone": null},
        }),
    }
}

/// What the store keeps of a deleted `target` until the next poll:
/// a cancellation, naming its series for an instance (so the series
/// leaves the instance out).
pub fn gone(target: &Target) -> Value {
    let mut v = json!({"id": target.id, "status": "cancelled"});
    if let Some(master) = &target.master_id {
        v["recurringEventId"] = json!(master);
        v["originalStartTime"] = match target.original_start {
            Some(OriginalStart::Timed(t)) => {
                json!({"dateTime": t.strftime("%Y-%m-%dT%H:%M:%SZ").to_string()})
            }
            Some(OriginalStart::AllDay(d)) => json!({"date": d.to_string()}),
            None => Value::Null,
        };
    }
    v
}

/// The body of a duplicate of the event `raw` at `time`: its own content
/// (title, description, location, colour, reminders, busy/free,
/// visibility), without what makes it that event (ids, versions, its
/// series), without guests and conferencing (a copy never invites
/// anyone) and without the organiser's say.
pub fn duplicate_body(raw: &Value, time: &EventTime, calendar_zone: Option<&str>) -> Value {
    const KEPT: &[&str] = &[
        "summary",
        "description",
        "location",
        "colorId",
        "reminders",
        "transparency",
        "visibility",
        "eventType",
    ];
    let mut body = Map::new();
    if let Some(fields) = raw.as_object() {
        for key in KEPT {
            if let Some(v) = fields.get(*key) {
                body.insert((*key).to_owned(), v.clone());
            }
        }
    }
    // Only ordinary events can be made by insert.
    if body.get("eventType").and_then(Value::as_str) != Some("default") {
        body.remove("eventType");
    }
    let times = time_changes(time, calendar_zone);
    for key in ["start", "end"] {
        let mut point = times[key].clone();
        if let Some(fields) = point.as_object_mut() {
            fields.retain(|_, v| !v.is_null());
        }
        body.insert(key.to_owned(), point);
    }
    Value::Object(body)
}

/// What a drag on an event does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grip {
    /// The body: the event moves.
    Move,
    /// The top edge: its start moves.
    Start,
    /// The bottom edge: its end moves.
    End,
}

/// A timed `time` dragged by `grip` from the exact point `from` to `to`
/// (a day and a wall-clock minute in `zone`, as on the grid). A move
/// keeps the length and puts the start on the `snap` boundary nearest to
/// where the drag takes it; an edge goes to the boundary nearest the
/// mouse, one step from the other edge at least. An all-day `time` moves
/// by whole days (its edges are not dragged: `None`).
pub fn dragged(
    time: &EventTime,
    grip: Grip,
    from: (Date, f64),
    to: (Date, f64),
    snap: super::create::Snap,
    zone: &TimeZone,
) -> Option<EventTime> {
    let EventTime::Timed { start, .. } = time else {
        // An all-day event moves by the days between (in its lane).
        return match grip {
            Grip::Move => shifted_days(time, from.0.until(to.0).ok()?.get_days().into()),
            Grip::Start | Grip::End => None,
        };
    };
    let step = snap.minutes();
    let min = SignedDuration::from_mins(step);
    let wall = |at: Timestamp| {
        let z = at.to_zoned(zone.clone());
        (z.date(), f64::from(z.hour()) * 60.0 + f64::from(z.minute()))
    };
    // Minutes from the start of `base`'s day to `p`.
    let minutes_from = |base: Date, p: (Date, f64)| -> Option<f64> {
        Some(f64::from(base.until(p.0).ok()?.get_days()) * 1440.0 + p.1)
    };
    let at = |base: Date, m: i64| -> Option<Timestamp> {
        let day = base.checked_add(m.div_euclid(1440).days()).ok()?;
        let m = m.rem_euclid(1440);
        Some(
            day.at((m / 60) as i8, (m % 60) as i8, 0, 0)
                .to_zoned(zone.clone())
                .ok()?
                .timestamp(),
        )
    };
    let round = |m: f64| (m / step as f64).round() as i64 * step;
    match grip {
        Grip::Move => {
            let (day, minute) = wall(*start);
            let delta = minutes_from(from.0, to)? - from.1;
            let new_start = at(day, round(minute + delta))?;
            moved_to(time, new_start, zone)
        }
        Grip::End => with_end(time, at(to.0, round(to.1))?, min),
        Grip::Start => with_start(time, at(to.0, round(to.1))?, min),
    }
}

/// A series cut at one of its instances: the recurrence its master keeps
/// so it ends before that instance, and the recurrence of a new series
/// that goes on from there ("this and following events").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cut {
    pub master: Vec<String>,
    pub following: Vec<String>,
}

/// Why a series cannot be cut here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CutError {
    /// The instance is the series' first: "this and following" is all.
    AtFirst,
    /// Its rule is one calzero cannot expand (or too long to).
    Unsupported(String),
}

/// The series' recurrence for its instances moved by `by` on the wall
/// clock of `zone`, `days` of which change their date: the days a rule
/// names (`BYDAY`, `BYMONTHDAY`) move with them, as do its `UNTIL` and its
/// `RDATE`s and `EXDATE`s. A rule whose days cannot simply move (an
/// ordinal weekday, a day of the year, a set position, a month that
/// would change, its own hours) is refused rather than left to repeat on
/// the old days.
pub fn shift_recurrence(
    lines: &[String],
    by: WallShift,
    days: i64,
    month_changes: bool,
    zone: &TimeZone,
) -> Result<Vec<String>, CutError> {
    use crate::recurrence::shift_date_line;
    let unsupported = |why: &str| CutError::Unsupported(why.to_owned());
    if by == WallShift::default() {
        return Ok(lines.to_vec());
    }
    let mut out = Vec::with_capacity(lines.len());
    for line in lines {
        let Some(rule) = rrule_of(line) else {
            out.push(
                shift_date_line(line, by.days, by.minutes, zone)
                    .map_err(|e| CutError::Unsupported(e.to_string()))?,
            );
            continue;
        };
        let mut parts = Vec::new();
        for part in rule.split(';').filter(|p| !p.is_empty()) {
            let Some((key, value)) = part.split_once('=') else {
                parts.push(part.to_owned());
                continue;
            };
            let key_upper = key.to_ascii_uppercase();
            match key_upper.as_str() {
                "BYHOUR" | "BYMINUTE" | "BYSECOND" => {
                    return Err(unsupported("it names its own hours"));
                }
                "BYYEARDAY" | "BYWEEKNO" | "BYSETPOS" if days != 0 => {
                    return Err(unsupported("its days are counted within the year or month"));
                }
                "BYMONTH" if month_changes => {
                    return Err(unsupported("it names its months"));
                }
                "BYDAY" if days != 0 => {
                    let mut moved = Vec::new();
                    for d in value.split(',') {
                        let d = d.trim().to_ascii_uppercase();
                        if d.len() != 2 {
                            return Err(unsupported("it names the n-th weekday of a month"));
                        }
                        moved.push(
                            weekday_after(&d, days)
                                .ok_or_else(|| unsupported("an unknown weekday"))?,
                        );
                    }
                    parts.push(format!("{key}={}", moved.join(",")));
                }
                "BYMONTHDAY" if days != 0 => {
                    let mut moved = Vec::new();
                    for d in value.split(',') {
                        let n: i64 = d
                            .trim()
                            .parse()
                            .map_err(|_| unsupported("an odd day of the month"))?;
                        let m = n + days;
                        if !(1..=28).contains(&n) || !(1..=28).contains(&m) {
                            return Err(unsupported("its day of the month would leave the month"));
                        }
                        moved.push(m.to_string());
                    }
                    parts.push(format!("{key}={}", moved.join(",")));
                }
                "UNTIL" => {
                    let line =
                        shift_date_line(&format!("EXDATE:{value}"), by.days, by.minutes, zone)
                            .map_err(|e| CutError::Unsupported(e.to_string()))?;
                    parts.push(format!("{key}={}", &line["EXDATE:".len()..]));
                }
                _ => parts.push(part.to_owned()),
            }
        }
        out.push(format!("RRULE:{}", parts.join(";")));
    }
    Ok(out)
}

/// A series as the store has it: its master's JSON and the instances that
/// differ from what its rule makes.
#[derive(Debug, Clone, Default)]
pub struct SeriesParts {
    pub master: Value,
    /// Instances deleted on their own (and ones this version cannot read,
    /// kept out like them).
    pub cancelled: Vec<OriginalStart>,
    /// Instances changed on their own, with their JSON.
    pub changed: Vec<(OriginalStart, Value)>,
}

/// The fields of an instance changed on its own that go with it when its
/// series is moved or cut (Google drops such instances then: checked
/// live, 2026-11-16).
const CARRIED: &[&str] = &[
    "summary",
    "description",
    "location",
    "colorId",
    "transparency",
    "visibility",
    "reminders",
    "attendees",
    "attachments",
];

/// The id Google gives the instance of series `series_id` that starts at
/// `at` (`<id>_<UTC start>`, or `<id>_<date>` all day).
pub fn instance_id(series_id: &str, at: OriginalStart) -> String {
    let series_id = crate::series::instance_base(series_id);
    match at {
        OriginalStart::Timed(t) => format!("{series_id}_{}", t.strftime("%Y%m%dT%H%M%SZ")),
        OriginalStart::AllDay(d) => format!("{series_id}_{}", d.strftime("%Y%m%d")),
    }
}

/// The changes to make again, after a series' instances moved by `by`
/// (or were cut into the series `series_id`), to its instances changed on
/// their own from `from` on: `(instance id, changes)`. Each keeps its own
/// fields; its own time too when it had been moved on its own, else it
/// moves with the series.
pub fn carried(
    changed: &[(OriginalStart, Value)],
    from: Option<OriginalStart>,
    series_id: &str,
    by: WallShift,
    zone: &TimeZone,
) -> Vec<(String, Value)> {
    let instant = |o: OriginalStart| match o {
        OriginalStart::Timed(t) => t,
        OriginalStart::AllDay(d) => super::period::start_of_day(d, zone),
    };
    let mut out = Vec::new();
    for (original, raw) in changed {
        if from.is_some_and(|f| instant(*original) < instant(f)) {
            continue;
        }
        let moved = match *original {
            OriginalStart::Timed(t) => {
                let Some(at) = t
                    .to_zoned(zone.clone())
                    .checked_add(by.days.days())
                    .ok()
                    .and_then(|z| z.checked_add(by.minutes.minutes()).ok())
                else {
                    continue;
                };
                OriginalStart::Timed(at.timestamp())
            }
            OriginalStart::AllDay(d) => match d.checked_add(by.days.days()) {
                Ok(d) => OriginalStart::AllDay(d),
                Err(_) => continue,
            },
        };
        let mut changes = Map::new();
        if let Some(fields) = raw.as_object() {
            for key in CARRIED {
                if let Some(v) = fields.get(*key) {
                    changes.insert((*key).to_owned(), v.clone());
                }
            }
        }
        // Moved on its own: it keeps its own time.
        let start = raw.get("start");
        let own_start = start
            .and_then(|s| s.get("dateTime"))
            .and_then(Value::as_str)
            .and_then(|t| t.parse::<Timestamp>().ok())
            .map(OriginalStart::Timed)
            .or_else(|| {
                start
                    .and_then(|s| s.get("date"))
                    .and_then(Value::as_str)
                    .and_then(|d| d.parse::<Date>().ok())
                    .map(OriginalStart::AllDay)
            });
        if own_start.is_some_and(|s| s != *original) {
            for key in ["start", "end"] {
                if let Some(v) = raw.get(key) {
                    changes.insert(key.to_owned(), v.clone());
                }
            }
        }
        if !changes.is_empty() {
            out.push((instance_id(series_id, moved), Value::Object(changes)));
        }
    }
    out
}

/// `EXDATE` lines that keep the instances in `excluded` (deleted, or
/// changed on their own) out of a series whose instances move by `by` on
/// the wall clock of `zone`: at their new slots. Moving a whole series
/// otherwise brings its deleted instances back (checked live,
/// 2026-11-16: a cancelled exception no longer matches the moved
/// instance) and shows a changed one twice.
pub fn exdates_moved(excluded: &[OriginalStart], by: WallShift, zone: &TimeZone) -> Vec<String> {
    excluded
        .iter()
        .filter_map(|x| match *x {
            OriginalStart::Timed(t) => {
                let at = t
                    .to_zoned(zone.clone())
                    .checked_add(by.days.days())
                    .ok()?
                    .checked_add(by.minutes.minutes())
                    .ok()?
                    .timestamp();
                Some(format!("EXDATE:{}", at.strftime("%Y%m%dT%H%M%SZ")))
            }
            OriginalStart::AllDay(d) => {
                let day = d.checked_add(by.days.days()).ok()?;
                Some(format!("EXDATE;VALUE=DATE:{}", day.strftime("%Y%m%d")))
            }
        })
        .collect()
}

/// The rule of an `RRULE` line.
fn rrule_of(line: &str) -> Option<&str> {
    let (name, rule) = line.split_once(':')?;
    name.eq_ignore_ascii_case("RRULE").then_some(rule)
}

/// The two-letter weekday `days` after `d`.
fn weekday_after(d: &str, days: i64) -> Option<String> {
    const DAYS: [&str; 7] = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"];
    let at = DAYS.iter().position(|x| *x == d)? as i64;
    Some(DAYS[(at + days).rem_euclid(7) as usize].to_owned())
}

/// How the instances move when the one at `at` goes to `to` (on the wall
/// clock of `zone`): the shift, the days its date moves, and whether its
/// month changes.
pub fn instance_moved(
    at: OriginalStart,
    to: &EventTime,
    zone: &TimeZone,
) -> (WallShift, i64, bool) {
    match (at, to) {
        (OriginalStart::Timed(from), EventTime::Timed { start, .. }) => {
            let (a, b) = (
                from.to_zoned(zone.clone()).date(),
                start.to_zoned(zone.clone()).date(),
            );
            (
                WallShift::between(from, *start, zone),
                a.until(b).map(|s| i64::from(s.get_days())).unwrap_or(0),
                (a.year(), a.month()) != (b.year(), b.month()),
            )
        }
        (OriginalStart::AllDay(from), EventTime::AllDay { start, .. }) => {
            let shift = WallShift::between_days(from, *start);
            (
                shift,
                shift.days,
                (from.year(), from.month()) != (start.year(), start.month()),
            )
        }
        _ => (WallShift::default(), 0, false),
    }
}

/// Cuts the series whose master starts at `first` (its `recurrence`
/// lines, its zone `zone`) at the instance that originally starts at
/// `at`, which the new series puts at `to`.
///
/// Each `RRULE` of the master ends the instant before `at` (or earlier,
/// where it ended already). The new series' copy keeps its `UNTIL`, or
/// ends where its `COUNT` ended (the instant of its last instance, so no
/// count has to be split), moved as the instances move
/// ([`shift_recurrence`]). `RDATE`s and `EXDATE`s go to the side they
/// fall on; `EXRULE`s to both. The instances in `excluded` (deleted or
/// changed on their own) at or after `at` are left out of the new series,
/// so none comes back and none shows twice.
pub fn cut_series(
    recurrence: &[String],
    first: &EventTime,
    at: OriginalStart,
    to: &EventTime,
    excluded: &[OriginalStart],
    zone: &TimeZone,
) -> Result<Cut, CutError> {
    use crate::recurrence::{Recurrence, split_date_line};
    let unsupported = |e: String| CutError::Unsupported(e);
    let instant = |o: OriginalStart| match o {
        OriginalStart::Timed(t) => t,
        OriginalStart::AllDay(d) => super::period::start_of_day(d, zone),
    };
    let first_instant = match first {
        EventTime::Timed { start, .. } => *start,
        EventTime::AllDay { start, .. } => super::period::start_of_day(*start, zone),
    };
    let at_instant = instant(at);
    if at_instant <= first_instant {
        return Err(CutError::AtFirst);
    }
    let until_before = match at {
        OriginalStart::Timed(t) => (t - SignedDuration::from_secs(1))
            .strftime("%Y%m%dT%H%M%SZ")
            .to_string(),
        OriginalStart::AllDay(d) => d
            .yesterday()
            .map_err(|e| unsupported(e.to_string()))?
            .strftime("%Y%m%d")
            .to_string(),
    };
    // The last instance a rule makes alone (no RDATE/EXDATE), as an
    // instant; `None` for a rule without end.
    let last_of = |line: &str| -> Result<Option<Timestamp>, CutError> {
        let alone = Recurrence::parse(&[line]).map_err(|e| unsupported(e.to_string()))?;
        Ok(match first {
            EventTime::Timed { start, .. } => {
                let horizon = start
                    .to_zoned(zone.clone())
                    .checked_add(400.years())
                    .map_err(|e| unsupported(e.to_string()))?
                    .timestamp();
                alone
                    .timed_starts(*start, zone, *start, horizon)
                    .map_err(|_| unsupported("too many instances".into()))?
                    .last()
                    .copied()
            }
            EventTime::AllDay { start, .. } => {
                let horizon = start
                    .checked_add(400.years())
                    .map_err(|e| unsupported(e.to_string()))?;
                alone
                    .all_day_starts(*start, zone, *start, horizon)
                    .map_err(|_| unsupported("too many instances".into()))?
                    .last()
                    .map(|d| super::period::start_of_day(*d, zone))
            }
        })
    };
    let (mut master, mut following) = (Vec::new(), Vec::new());
    for line in recurrence {
        let Some(rule) = rrule_of(line) else {
            let (before, after) =
                split_date_line(line, at_instant, zone).map_err(|e| unsupported(e.to_string()))?;
            master.extend(before);
            following.extend(after);
            continue;
        };
        let parts: Vec<&str> = rule.split(';').filter(|p| !p.is_empty()).collect();
        let is = |p: &&str, key: &str| {
            p.split_once('=')
                .is_some_and(|(k, _)| k.eq_ignore_ascii_case(key))
        };
        let bounded = parts.iter().any(|p| is(p, "COUNT") || is(p, "UNTIL"));
        let last = if bounded { last_of(line)? } else { None };
        // A rule that had ended before the cut stays as it was, and does
        // not go on.
        if bounded && last.is_none_or(|l| l < at_instant) {
            master.push(line.clone());
            continue;
        }
        let open: Vec<&str> = parts
            .iter()
            .copied()
            .filter(|p| !is(p, "COUNT") && !is(p, "UNTIL"))
            .collect();
        master.push(format!("RRULE:{};UNTIL={until_before}", open.join(";")));
        let until = match last {
            Some(last) if parts.iter().any(|p| is(p, "COUNT")) => Some(match first {
                EventTime::Timed { .. } => last.strftime("%Y%m%dT%H%M%SZ").to_string(),
                EventTime::AllDay { .. } => last
                    .to_zoned(zone.clone())
                    .date()
                    .strftime("%Y%m%d")
                    .to_string(),
            }),
            _ => parts
                .iter()
                .find(|p| is(p, "UNTIL"))
                .and_then(|p| p.split_once('='))
                .map(|(_, v)| v.to_owned()),
        };
        following.push(match until {
            Some(until) => format!("RRULE:{};UNTIL={until}", open.join(";")),
            None => format!("RRULE:{}", open.join(";")),
        });
    }
    // The rest leaves out what was deleted or changed on its own.
    for &x in excluded.iter().filter(|&&x| instant(x) >= at_instant) {
        following.push(match x {
            OriginalStart::Timed(t) => format!("EXDATE:{}", t.strftime("%Y%m%dT%H%M%SZ")),
            OriginalStart::AllDay(d) => format!("EXDATE;VALUE=DATE:{}", d.strftime("%Y%m%d")),
        });
    }
    let (by, days, month_changes) = instance_moved(at, to, zone);
    let following = shift_recurrence(&following, by, days, month_changes, zone)?;
    Ok(Cut { master, following })
}

/// The body of the series that goes on after a cut ("this and following
/// events"): the master's content, its guests included (it is the same
/// meeting, going on), at `time` with the recurrence `following`.
/// Conferencing is not copied: a new series gets its own.
pub fn following_body(
    master_raw: &Value,
    following: Vec<String>,
    time: &EventTime,
    calendar_zone: Option<&str>,
) -> Value {
    let mut body = duplicate_body(master_raw, time, calendar_zone);
    if let (Some(fields), Some(out)) = (master_raw.as_object(), body.as_object_mut()) {
        for key in [
            "attendees",
            "guestsCanModify",
            "guestsCanInviteOthers",
            "guestsCanSeeOtherGuests",
            "anyoneCanAddSelf",
        ] {
            if let Some(v) = fields.get(key) {
                out.insert(key.to_owned(), v.clone());
            }
        }
        out.insert("recurrence".into(), json!(following));
    }
    body
}

/// The time of the event `raw` (a series' master), as Google has it.
pub fn time_of(raw: &Value, calendar_zone: Option<&str>) -> Option<EventTime> {
    match crate::event::Change::from_google(raw.clone(), calendar_zone).ok()? {
        crate::event::Change::Upsert(e) => Some(e.time),
        crate::event::Change::Cancel(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Status;
    use crate::view::occurrence::Copy;
    use jiff::civil::date;

    fn prague() -> TimeZone {
        TimeZone::get("Europe/Prague").unwrap()
    }

    fn at(d: Date, h: i8, m: i8) -> Timestamp {
        d.at(h, m, 0, 0).to_zoned(prague()).unwrap().timestamp()
    }

    fn timed(start: Timestamp, end: Timestamp) -> EventTime {
        EventTime::Timed {
            start,
            end,
            start_zone: Some("Europe/Prague".into()),
            end_zone: None,
        }
    }

    fn occurrence(cal: i64, edit: EditFacts) -> Occurrence {
        let day = date(2026, 11, 17);
        Occurrence {
            cal: CalendarKey::for_test(cal),
            id: format!("e{cal}"),
            master_id: None,
            original_start: None,
            status: Status::Confirmed,
            summary: None,
            time: timed(at(day, 9, 0), at(day, 10, 0)),
            ical_uid: Some("uid".into()),
            copies: Vec::new(),
            unexpanded_series: false,
            declined: false,
            unanswered: false,
            etag: Some(format!("\"{cal}\"")),
            edit,
            color_id: None,
        }
    }

    fn copy_of(o: &Occurrence) -> Copy {
        Copy {
            cal: o.cal,
            id: o.id.clone(),
            master_id: None,
            original_start: None,
            time: o.time.clone(),
            unexpanded_series: false,
            declined: false,
            etag: o.etag.clone(),
            edit: o.edit,
        }
    }

    #[test]
    fn a_change_goes_to_the_copy_it_reaches_everyone_through() {
        let guest = EditFacts {
            guests: 3,
            ..EditFacts::default()
        };
        let organiser = EditFacts {
            organizer_self: true,
            guests: 3,
            ..EditFacts::default()
        };
        // Shown from the guest's calendar; the organiser's copy is merged in.
        let mut o = occurrence(1, guest);
        o.copies.push(copy_of(&occurrence(2, organiser)));
        let t = target(&o, |_| true).unwrap();
        assert_eq!(
            (t.cal, t.etag.as_deref()),
            (CalendarKey::for_test(2), Some("\"2\""))
        );
        assert!(t.needs_asking(), "guests are invited");
        // The organiser's calendar is read-only here: nothing to change.
        assert_eq!(
            target(&o, |c| c == CalendarKey::for_test(1)),
            Err(Refused::Guest)
        );
        assert_eq!(target(&o, |_| false), Err(Refused::ReadOnly));
        // Even where guests may modify it: a guest's change would stay in
        // the guest's copy.
        let mut free = occurrence(
            1,
            EditFacts {
                guests_can_modify: true,
                ..guest
            },
        );
        free.copies.clear();
        assert_eq!(target(&free, |_| true), Err(Refused::Guest));
        // Alone, organised here, no guests: no questions.
        let mine = occurrence(
            3,
            EditFacts {
                organizer_self: true,
                ..EditFacts::default()
            },
        );
        assert!(!target(&mine, |_| true).unwrap().needs_asking());
    }

    #[test]
    fn moves_keep_the_length_and_resizes_keep_a_minimum() {
        let z = prague();
        let day = date(2026, 11, 17);
        let t = timed(at(day, 9, 0), at(day, 10, 30));
        let EventTime::Timed { start, end, .. } = moved_to(&t, at(day, 14, 15), &z).unwrap() else {
            panic!()
        };
        assert_eq!((start, end), (at(day, 14, 15), at(day, 15, 45)));
        let EventTime::Timed { start, end, .. } = shifted(&t, WallShift::minutes(-30), &z).unwrap()
        else {
            panic!()
        };
        assert_eq!((start, end), (at(day, 8, 30), at(day, 10, 0)));
        // A day later across the end of summer time: the same wall time.
        let sat = date(2026, 10, 24);
        let summer = timed(at(sat, 9, 0), at(sat, 10, 0));
        let EventTime::Timed { start, end, .. } = shifted(&summer, WallShift::days(1), &z).unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (start, end),
            (at(date(2026, 10, 25), 9, 0), at(date(2026, 10, 25), 10, 0))
        );
        assert_eq!(
            WallShift::between(at(sat, 9, 0), at(date(2026, 10, 25), 9, 30), &z),
            WallShift {
                days: 1,
                minutes: 30
            },
            "a wall-clock day, not 25 hours"
        );
        let min = SignedDuration::from_mins(15);
        let EventTime::Timed { end, .. } = with_end(&t, at(day, 8, 0), min).unwrap() else {
            panic!()
        };
        assert_eq!(end, at(day, 9, 15), "never shorter than the minimum");
        let EventTime::Timed { start, .. } = with_start(&t, at(day, 8, 45), min).unwrap() else {
            panic!()
        };
        assert_eq!(start, at(day, 8, 45));

        let all_day = EventTime::AllDay {
            start: day,
            end: date(2026, 11, 19),
        };
        assert_eq!(
            moved_to(&all_day, at(date(2026, 11, 20), 12, 0), &z),
            Some(EventTime::AllDay {
                start: date(2026, 11, 20),
                end: date(2026, 11, 22)
            })
        );
        assert_eq!(
            shifted(
                &all_day,
                WallShift {
                    days: 0,
                    minutes: -23 * 60
                },
                &z
            ),
            Some(EventTime::AllDay {
                start: date(2026, 11, 16),
                end: date(2026, 11, 18)
            }),
            "rounded to whole days"
        );
        assert_eq!(
            with_last_day(&all_day, date(2026, 11, 16)),
            Some(EventTime::AllDay {
                start: day,
                end: date(2026, 11, 18)
            }),
            "one day at least"
        );
    }

    #[test]
    fn google_gets_wall_clock_times_with_their_zone_and_clears_the_other_form() {
        let day = date(2026, 11, 17);
        let changes = time_changes(&timed(at(day, 9, 0), at(day, 10, 0)), None);
        assert_eq!(
            changes,
            json!({
                "start": {"dateTime": "2026-11-17T09:00:00+01:00", "timeZone": "Europe/Prague", "date": null},
                "end": {"dateTime": "2026-11-17T10:00:00+01:00", "timeZone": "Europe/Prague", "date": null},
            })
        );
        let bare = EventTime::Timed {
            start: at(day, 9, 0),
            end: at(day, 10, 0),
            start_zone: None,
            end_zone: None,
        };
        assert_eq!(
            time_changes(&bare, Some("America/New_York"))["start"]["dateTime"],
            "2026-11-17T03:00:00-05:00",
            "the calendar's zone"
        );
        assert_eq!(
            time_changes(&bare, None)["start"],
            json!({"dateTime": "2026-11-17T08:00:00Z", "date": null})
        );
        let all_day = EventTime::AllDay {
            start: day,
            end: date(2026, 11, 18),
        };
        assert_eq!(
            time_changes(&all_day, Some("Europe/Prague"))["end"],
            json!({"date": "2026-11-18", "dateTime": null, "timeZone": null})
        );
    }

    #[test]
    fn a_series_is_cut_before_an_instance_and_goes_on_after_it() {
        let z = prague();
        let first = timed(at(date(2026, 11, 2), 9, 0), at(date(2026, 11, 2), 10, 0));
        let third = at(date(2026, 11, 16), 9, 0);
        let stays = timed(third, at(date(2026, 11, 16), 10, 0));
        let cut =
            |lines: &[&str], instance: Timestamp, to: &EventTime, excluded: &[OriginalStart]| {
                let lines: Vec<String> = lines.iter().map(|l| (*l).to_owned()).collect();
                cut_series(
                    &lines,
                    &first,
                    OriginalStart::Timed(instance),
                    to,
                    excluded,
                    &z,
                )
            };
        assert_eq!(
            cut(
                &[
                    "RRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=5",
                    "EXDATE;TZID=Europe/Prague:20261109T090000,20261123T090000",
                ],
                third,
                &stays,
                // Deleted on its own after the cut: it must not come back.
                &[OriginalStart::Timed(at(date(2026, 11, 30), 9, 0))],
            ),
            Ok(Cut {
                master: vec![
                    "RRULE:FREQ=WEEKLY;BYDAY=MO;UNTIL=20261116T075959Z".into(),
                    "EXDATE;TZID=Europe/Prague:20261109T090000".into(),
                ],
                following: vec![
                    // The fifth Monday, where COUNT=5 ended.
                    "RRULE:FREQ=WEEKLY;BYDAY=MO;UNTIL=20261130T080000Z".into(),
                    "EXDATE;TZID=Europe/Prague:20261123T090000".into(),
                    "EXDATE:20261130T080000Z".into(),
                ],
            })
        );
        assert_eq!(
            cut(
                &["RRULE:FREQ=DAILY;UNTIL=20261231T225959Z;INTERVAL=2"],
                third,
                &stays,
                &[]
            )
            .unwrap()
            .following,
            ["RRULE:FREQ=DAILY;INTERVAL=2;UNTIL=20261231T225959Z"]
        );
        assert_eq!(
            cut(&["RRULE:FREQ=DAILY"], third, &stays, &[])
                .unwrap()
                .following,
            ["RRULE:FREQ=DAILY"],
            "an endless series goes on endlessly"
        );
        assert_eq!(
            cut(&["RRULE:FREQ=DAILY;COUNT=3"], third, &stays, &[]),
            Ok(Cut {
                master: vec!["RRULE:FREQ=DAILY;COUNT=3".into()],
                following: Vec::new(),
            }),
            "a rule that ended before the cut stays as it was and does not go on"
        );
        assert_eq!(
            cut(
                &["RRULE:FREQ=DAILY"],
                at(date(2026, 11, 2), 9, 0),
                &stays,
                &[]
            ),
            Err(CutError::AtFirst)
        );

        // Moved from Monday 09:00 to Tuesday 10:30: the rest repeats on
        // Tuesdays, its end and its EXDATEs move as far.
        let tuesday = timed(
            at(date(2026, 11, 17), 10, 30),
            at(date(2026, 11, 17), 11, 30),
        );
        assert_eq!(
            cut(
                &[
                    "RRULE:FREQ=WEEKLY;BYDAY=MO;COUNT=5",
                    "EXDATE;TZID=Europe/Prague:20261123T090000",
                ],
                third,
                &tuesday,
                &[],
            )
            .unwrap()
            .following,
            [
                "RRULE:FREQ=WEEKLY;BYDAY=TU;UNTIL=20261201T093000Z",
                "EXDATE;TZID=Europe/Prague:20261124T103000",
            ]
        );
        assert!(matches!(
            cut(&["RRULE:FREQ=MONTHLY;BYDAY=3MO"], third, &tuesday, &[]),
            Err(CutError::Unsupported(_))
        ));

        let all_day = EventTime::AllDay {
            start: date(2026, 11, 2),
            end: date(2026, 11, 3),
        };
        let lines = vec!["RRULE:FREQ=DAILY;COUNT=10".to_owned()];
        let fifth = EventTime::AllDay {
            start: date(2026, 11, 5),
            end: date(2026, 11, 6),
        };
        assert_eq!(
            cut_series(
                &lines,
                &all_day,
                OriginalStart::AllDay(date(2026, 11, 5)),
                &fifth,
                &[],
                &z
            ),
            Ok(Cut {
                master: vec!["RRULE:FREQ=DAILY;UNTIL=20261104".into()],
                following: vec!["RRULE:FREQ=DAILY;UNTIL=20261111".into()],
            })
        );
    }

    #[test]
    fn a_moved_series_keeps_its_deleted_instances_out_at_their_new_slots() {
        let z = prague();
        assert_eq!(
            exdates_moved(
                &[
                    OriginalStart::Timed(at(date(2026, 11, 18), 23, 0)),
                    OriginalStart::AllDay(date(2026, 11, 20)),
                ],
                WallShift {
                    days: 1,
                    minutes: 15
                },
                &z
            ),
            ["EXDATE:20261119T221500Z", "EXDATE;VALUE=DATE:20261121"]
        );
    }

    #[test]
    fn instances_changed_on_their_own_are_made_again_after_a_move() {
        let z = prague();
        let retitled = json!({"summary": "x", "location": "Room",
            "start": {"dateTime": "2026-11-23T16:00:00+01:00"},
            "end": {"dateTime": "2026-11-23T17:00:00+01:00"}});
        let moved = json!({"summary": "y",
            "start": {"dateTime": "2026-11-30T18:00:00+01:00"},
            "end": {"dateTime": "2026-11-30T19:00:00+01:00"}});
        let changed = vec![
            (
                OriginalStart::Timed(at(date(2026, 11, 23), 16, 0)),
                retitled,
            ),
            (
                OriginalStart::Timed(at(date(2026, 11, 30), 16, 0)),
                moved.clone(),
            ),
        ];
        let carry = carried(&changed, None, "s", WallShift::minutes(15), &z);
        assert_eq!(
            carry,
            vec![
                // It moves with the series; its own fields go with it.
                (
                    "s_20261123T151500Z".to_owned(),
                    json!({"summary": "x", "location": "Room"})
                ),
                // Moved on its own: its own time stays.
                (
                    "s_20261130T151500Z".to_owned(),
                    json!({"summary": "y", "start": moved["start"], "end": moved["end"]})
                ),
            ]
        );
        assert_eq!(
            carried(
                &changed,
                Some(OriginalStart::Timed(at(date(2026, 11, 24), 16, 0))),
                "n",
                WallShift::default(),
                &z
            )
            .len(),
            1,
            "only from the cut on"
        );
        assert_eq!(
            instance_id("s", OriginalStart::AllDay(date(2026, 11, 23))),
            "s_20261123"
        );
    }

    #[test]
    fn a_whole_series_moved_to_another_day_moves_its_rule() {
        let z = prague();
        let lines = vec![
            "RRULE:FREQ=WEEKLY;BYDAY=TU,TH;UNTIL=20261231T225959Z".to_owned(),
            "EXDATE:20261124T080000Z".to_owned(),
        ];
        assert_eq!(
            shift_recurrence(
                &lines,
                WallShift {
                    days: 1,
                    minutes: 60
                },
                1,
                false,
                &z
            ),
            Ok(vec![
                "RRULE:FREQ=WEEKLY;BYDAY=WE,FR;UNTIL=20270101T235959Z".to_owned(),
                "EXDATE:20261125T090000Z".to_owned(),
            ])
        );
        assert_eq!(
            shift_recurrence(&lines, WallShift::minutes(30), 0, false, &z).unwrap()[0],
            "RRULE:FREQ=WEEKLY;BYDAY=TU,TH;UNTIL=20261231T232959Z",
            "the same days, a later time"
        );
        assert!(
            shift_recurrence(
                &["RRULE:FREQ=MONTHLY;BYMONTHDAY=30".to_owned()],
                WallShift::days(1),
                1,
                false,
                &z
            )
            .is_err()
        );
        assert_eq!(
            shift_recurrence(
                &["RRULE:FREQ=MONTHLY;BYMONTHDAY=10".to_owned()],
                WallShift::days(-2),
                -2,
                false,
                &z
            ),
            Ok(vec!["RRULE:FREQ=MONTHLY;BYMONTHDAY=8".to_owned()])
        );
    }

    #[test]
    fn the_following_series_keeps_its_guests_and_the_masters_time_is_read() {
        let raw = json!({
            "id": "s", "summary": "Weekly", "attendees": [{"email": "a@x"}],
            "guestsCanModify": true, "conferenceData": {"x": 1},
            "recurrence": ["RRULE:FREQ=WEEKLY"],
            "start": {"dateTime": "2026-11-02T09:00:00+01:00", "timeZone": "Europe/Prague"},
            "end": {"dateTime": "2026-11-02T10:00:00+01:00", "timeZone": "Europe/Prague"},
        });
        let day = date(2026, 11, 16);
        let body = following_body(
            &raw,
            vec!["RRULE:FREQ=WEEKLY".into()],
            &timed(at(day, 11, 0), at(day, 12, 0)),
            None,
        );
        assert_eq!(body["attendees"], json!([{"email": "a@x"}]));
        assert_eq!(body["guestsCanModify"], json!(true));
        assert_eq!(body["recurrence"], json!(["RRULE:FREQ=WEEKLY"]));
        assert!(body.get("conferenceData").is_none() && body.get("id").is_none());
        assert_eq!(body["start"]["dateTime"], "2026-11-16T11:00:00+01:00");
        assert_eq!(
            time_of(&raw, None),
            Some(EventTime::Timed {
                start: at(date(2026, 11, 2), 9, 0),
                end: at(date(2026, 11, 2), 10, 0),
                start_zone: Some("Europe/Prague".into()),
                end_zone: Some("Europe/Prague".into()),
            })
        );
    }

    #[test]
    fn a_drag_moves_on_the_boundaries_and_edges_follow_the_mouse() {
        use super::super::create::Snap;
        let z = prague();
        let day = date(2026, 11, 17);
        let t = timed(at(day, 9, 10), at(day, 10, 10));
        let times = |t: Option<EventTime>| match t {
            Some(EventTime::Timed { start, end, .. }) => (
                start.to_zoned(prague()).strftime("%F %H:%M").to_string(),
                end.to_zoned(prague()).strftime("%H:%M").to_string(),
            ),
            other => panic!("{other:?}"),
        };
        // Grabbed at 09:40, let go at 11:02: 82 minutes later, from 09:10
        // to 10:32, on the nearest quarter: 10:30.
        assert_eq!(
            times(dragged(
                &t,
                Grip::Move,
                (day, 580.0),
                (day, 662.0),
                Snap::Quarter,
                &z
            )),
            ("2026-11-17 10:30".into(), "11:30".into())
        );
        // To the next day, an hour at a time.
        assert_eq!(
            times(dragged(
                &t,
                Grip::Move,
                (day, 580.0),
                (date(2026, 11, 18), 580.0),
                Snap::Hour,
                &z
            )),
            ("2026-11-18 09:00".into(), "10:00".into())
        );
        assert_eq!(
            times(dragged(
                &t,
                Grip::End,
                (day, 610.0),
                (day, 703.0),
                Snap::Quarter,
                &z
            )),
            ("2026-11-17 09:10".into(), "11:45".into())
        );
        assert_eq!(
            times(dragged(
                &t,
                Grip::End,
                (day, 610.0),
                (day, 500.0),
                Snap::Quarter,
                &z
            )),
            ("2026-11-17 09:10".into(), "09:25".into()),
            "one step long at least"
        );
        assert_eq!(
            times(dragged(
                &t,
                Grip::Start,
                (day, 550.0),
                (day, 512.0),
                Snap::Fine,
                &z
            )),
            ("2026-11-17 08:30".into(), "10:10".into())
        );
        let all_day = EventTime::AllDay {
            start: day,
            end: date(2026, 11, 18),
        };
        assert_eq!(
            dragged(
                &all_day,
                Grip::Move,
                (day, 0.0),
                (date(2026, 11, 20), 60.0),
                Snap::Quarter,
                &z
            ),
            Some(EventTime::AllDay {
                start: date(2026, 11, 20),
                end: date(2026, 11, 21)
            })
        );
        assert_eq!(
            dragged(
                &all_day,
                Grip::End,
                (day, 0.0),
                (day, 60.0),
                Snap::Quarter,
                &z
            ),
            None
        );
    }

    #[test]
    fn a_deleted_instance_names_its_series() {
        let mut t = target(
            &occurrence(
                1,
                EditFacts {
                    organizer_self: true,
                    ..EditFacts::default()
                },
            ),
            |_| true,
        )
        .unwrap();
        assert_eq!(gone(&t), json!({"id": "e1", "status": "cancelled"}));
        t.master_id = Some("s".into());
        t.original_start = Some(OriginalStart::Timed(at(date(2026, 11, 17), 9, 0)));
        assert_eq!(
            gone(&t),
            json!({"id": "e1", "status": "cancelled", "recurringEventId": "s",
                "originalStartTime": {"dateTime": "2026-11-17T08:00:00Z"}})
        );
    }

    #[test]
    fn a_duplicate_keeps_the_content_and_invites_nobody() {
        let raw = json!({
            "id": "x", "etag": "\"1\"", "iCalUID": "x@google.com", "summary": "Review",
            "description": "notes", "location": "Room 1", "colorId": "5",
            "attendees": [{"email": "a@x"}], "conferenceData": {"x": 1},
            "recurrence": ["RRULE:FREQ=DAILY"], "organizer": {"self": true},
            "eventType": "default", "reminders": {"useDefault": true},
        });
        let day = date(2026, 11, 18);
        let body = duplicate_body(&raw, &timed(at(day, 9, 0), at(day, 9, 30)), None);
        assert_eq!(
            body,
            json!({
                "summary": "Review", "description": "notes", "location": "Room 1",
                "colorId": "5", "eventType": "default", "reminders": {"useDefault": true},
                "start": {"dateTime": "2026-11-18T09:00:00+01:00", "timeZone": "Europe/Prague"},
                "end": {"dateTime": "2026-11-18T09:30:00+01:00", "timeZone": "Europe/Prague"},
            })
        );
        let ooo = duplicate_body(
            &json!({"summary": "Away", "eventType": "outOfOffice"}),
            &EventTime::AllDay {
                start: day,
                end: date(2026, 11, 19),
            },
            None,
        );
        assert_eq!(
            ooo,
            json!({"summary": "Away", "start": {"date": "2026-11-18"}, "end": {"date": "2026-11-19"}})
        );
    }
}
