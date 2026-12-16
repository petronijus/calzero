//! Creating an event, before it is sent: where a click or a drag on the
//! grid puts it, the default calendar it goes to, and the body Google gets.
//!
//! Times snap to [`SNAP_MINUTES`] on the wall clock of the view's zone. A
//! click makes a [`DEFAULT_MINUTES`] event from the slot clicked; a drag
//! follows the mouse to the nearest boundary ([`Snap`]), across days too;
//! a click in the all-day lane makes an all-day event. `C` makes one at the next free quarter hour
//! today, or at 09:00 on the period's first day when today is not shown.

use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use serde_json::{Value, json};

use super::calls::Calls;
use super::clock::{Typed, read};
use super::dates::Typing;
use super::goto;
use super::panel::{Repeat, Visibility, link_added, reminders_from};
use super::prefs::CallProvider;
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

/// How finely a drag follows the mouse: [`SNAP_MINUTES`] by default, an
/// hour with `Alt`, five minutes with `Ctrl+Alt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Snap {
    Fine,
    Quarter,
    Hour,
}

impl Snap {
    pub fn from_modifiers(alt: bool, control: bool) -> Self {
        match (alt, control) {
            (true, true) => Snap::Fine,
            (true, false) => Snap::Hour,
            _ => Snap::Quarter,
        }
    }

    pub fn minutes(self) -> i64 {
        match self {
            Snap::Fine => 5,
            Snap::Quarter => SNAP_MINUTES,
            Snap::Hour => 60,
        }
    }
}

/// The wall-clock minute of the day at `y_px` from the top of a day
/// column, unsnapped (0 to 1440).
pub fn exact_minute_at(y_px: f32, hour_px: f32) -> f64 {
    if !hour_px.is_finite() || hour_px <= 0.0 || !y_px.is_finite() {
        return 0.0;
    }
    (f64::from(y_px) / f64::from(hour_px) * 60.0).clamp(0.0, DAY_MINUTES as f64)
}

/// A click on `day` at the exact `minute`: the slot it falls in, a
/// [`DEFAULT_MINUTES`] event; with [`Snap::Hour`] the hour, an hour long.
pub fn at_click_snapped(day: Date, minute: f64, snap: Snap, zone: &TimeZone) -> Option<DraftTime> {
    if snap != Snap::Hour {
        let slot = (minute.floor() as i64).div_euclid(SNAP_MINUTES) * SNAP_MINUTES;
        return at_click(day, slot, zone);
    }
    let hour = ((minute.floor() as i64) / 60 * 60).clamp(0, DAY_MINUTES - 60);
    let start = wall(day, hour, zone)?;
    let end = start.checked_add(1.hour()).ok()?;
    Some(DraftTime::Timed { start, end })
}

/// `time` lasting `minutes` from its start (a timed draft; an all-day
/// one is as it is).
pub fn lasting(time: DraftTime, minutes: i64) -> DraftTime {
    match time {
        DraftTime::Timed { start, end } => {
            let end = start
                .checked_add(minutes.clamp(SNAP_MINUTES, DAY_MINUTES).minutes())
                .unwrap_or(end);
            DraftTime::Timed { start, end }
        }
        all_day => all_day,
    }
}

/// A meeting's time as the settings trim it: starting `late` minutes
/// after its slot and ending `early` minutes before it (speedy meetings,
/// room to get from one call to the next). A meeting that would be left
/// shorter than [`SHORTEST_TRIMMED`] minutes, and an all-day one, stay as
/// they are.
pub fn trimmed(time: DraftTime, late: i64, early: i64) -> DraftTime {
    match time {
        DraftTime::Timed { start, end } => {
            let (Ok(s), Ok(e)) = (
                start.checked_add(late.minutes()),
                end.checked_sub(early.minutes()),
            ) else {
                return DraftTime::Timed { start, end };
            };
            let left = (e.timestamp().as_second() - s.timestamp().as_second()) / 60;
            if left < SHORTEST_TRIMMED {
                DraftTime::Timed { start, end }
            } else {
                DraftTime::Timed { start: s, end: e }
            }
        }
        all_day => all_day,
    }
}

/// The shortest a trimmed meeting may get, in minutes.
pub const SHORTEST_TRIMMED: i64 = 10;

/// A drag from the exact point pressed to the exact point the mouse is
/// at (either direction, across days). The pressed slot's edge stays put
/// (its start dragging down, its end dragging up) and the other edge goes
/// to the `snap` boundary nearest the mouse, so every step of the mouse
/// past a boundary shows; the event is one step long at least.
pub fn drag_range(
    press: (Date, f64),
    mouse: (Date, f64),
    snap: Snap,
    zone: &TimeZone,
) -> Option<DraftTime> {
    let step = snap.minutes();
    let days = press.0.until(mouse.0).ok()?.get_days();
    let p = press.1;
    let q = f64::from(days) * DAY_MINUTES as f64 + mouse.1;
    let floor = |m: f64| (m / step as f64).floor() as i64 * step;
    let ceil = |m: f64| (m / step as f64).ceil() as i64 * step;
    let round = |m: f64| (m / step as f64).round() as i64 * step;
    let (start, end) = if q >= p {
        let start = floor(p);
        (start, round(q).max(start + step))
    } else {
        let end = ceil(p).max(floor(p) + step);
        (round(q).min(end - step), end)
    };
    let at = |m: i64| {
        wall(
            press.0.checked_add(m.div_euclid(DAY_MINUTES).days()).ok()?,
            m.rem_euclid(DAY_MINUTES),
            zone,
        )
    };
    let (start, end) = (at(start)?, at(end)?);
    // Across a fall-back hour the end can come out earlier.
    let end = if end <= start {
        start.checked_add(step.minutes()).ok()?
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

/// `body` with `guests` invited (`(e-mail, name)`) and, when
/// `call_request` names a request, a Google Meet call set up for it. The
/// organiser (`organizer`, the event's calendar) goes on the list too,
/// as having accepted, the way Google's own clients make a meeting.
pub fn with_guests(
    body: &mut Value,
    organizer: &str,
    guests: &[(String, Option<String>)],
    call_request: Option<&str>,
) {
    let mut list = Vec::new();
    if crate::people::is_email(organizer) {
        list.push(json!({"email": organizer, "organizer": true, "responseStatus": "accepted"}));
    }
    for (email, name) in guests {
        if email.eq_ignore_ascii_case(organizer)
            || list.iter().any(|g| {
                g["email"]
                    .as_str()
                    .is_some_and(|e| e.eq_ignore_ascii_case(email))
            })
        {
            continue;
        }
        let mut g = json!({"email": email});
        if let Some(n) = name {
            g["displayName"] = json!(n);
        }
        list.push(g);
    }
    body["attendees"] = Value::Array(list);
    if let Some(id) = call_request {
        body["conferenceData"] = json!({"createRequest": {
            "requestId": id,
            "conferenceSolutionKey": {"type": "hangoutsMeet"},
        }});
    }
}

/// Which of the form's time fields was typed in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeField {
    Day,
    Start,
    End,
    LastDay,
}

/// What the form's time fields show for `time` in `zone`: the day, the
/// start, the end and the day it ends on. An all-day draft has no times,
/// and its last day is the last one it covers.
pub fn time_texts(time: &DraftTime, zone: &TimeZone, typing: Typing) -> [String; 4] {
    let Typing { clock, dates, .. } = typing;
    match time {
        DraftTime::Timed { start, end } => {
            let (s, e) = (
                start.with_time_zone(zone.clone()),
                end.with_time_zone(zone.clone()),
            );
            [
                dates.write(s.date()),
                clock.of(&s),
                clock.of(&e),
                dates.write(e.date()),
            ]
        }
        DraftTime::AllDay { start, end } => [
            dates.write(*start),
            String::new(),
            String::new(),
            dates.write(end.yesterday().unwrap_or(*start)),
        ],
    }
}

/// `time` with `text` typed in `field`, on the wall clock of `zone`. A new
/// day or start moves the draft, its length on the wall clock kept (in days
/// for an all-day one); a new end or last day stretches it. An end not
/// after the start, on the day it starts, is on the next day. `None` when
/// the text does not read or would end it before it starts. `last_day_set`:
/// the user chose the day it ends on, so a new end stays on that day.
pub fn typed(
    time: &DraftTime,
    field: TimeField,
    text: &str,
    zone: &TimeZone,
    typing: Typing,
    last_day_set: bool,
) -> Option<DraftTime> {
    let Typing {
        clock,
        dates,
        today,
    } = typing;
    let last_day = |first: Date| goto::last_day(text, first, today, dates);
    let at = |d: Date, t: Time| d.to_datetime(t).to_zoned(zone.clone()).ok();
    match time {
        DraftTime::Timed { start, end } => {
            let s = start.with_time_zone(zone.clone());
            let e = end.with_time_zone(zone.clone());
            let moved = |to: Zoned| {
                let length = s.datetime().until(e.datetime()).ok()?;
                let end = to
                    .datetime()
                    .checked_add(length)
                    .ok()?
                    .to_zoned(zone.clone())
                    .ok()?;
                (end > to).then_some(DraftTime::Timed { start: to, end })
            };
            match field {
                TimeField::Day => {
                    moved(at(goto::nearest(text, today, s.date(), dates)?, s.time())?)
                }
                TimeField::Start => {
                    let to = match read(text, clock)? {
                        Typed::Exact(t) => t,
                        Typed::Either { am, pm } => {
                            if s.hour() >= 12 {
                                pm
                            } else {
                                am
                            }
                        }
                    };
                    moved(at(s.date(), to)?)
                }
                TimeField::End => {
                    // It only ran past midnight: a new end may be back on
                    // the day it starts.
                    let overnight = !last_day_set
                        && e.date() == s.date().tomorrow().ok()?
                        && e.datetime().duration_since(s.datetime()).as_hours() < 24;
                    let several_days = e.date() > s.date() && !overnight;
                    let to = match read(text, clock)? {
                        Typed::Exact(t) => t,
                        Typed::Either { am, pm } if several_days => {
                            if e.hour() >= 12 {
                                pm
                            } else {
                                am
                            }
                        }
                        Typed::Either { am, pm } => {
                            if am > s.time() || pm <= s.time() {
                                am
                            } else {
                                pm
                            }
                        }
                    };
                    let mut end = at(e.date(), to)?;
                    if end <= s {
                        end = at(e.date().tomorrow().ok()?, to)?;
                    } else if overnight && to > s.time() {
                        end = at(s.date(), to)?;
                    }
                    (end > s).then_some(DraftTime::Timed { start: s, end })
                }
                TimeField::LastDay => {
                    let end = at(last_day(s.date())?, e.time())?;
                    (end > s).then_some(DraftTime::Timed { start: s, end })
                }
            }
        }
        DraftTime::AllDay { start, end } => match field {
            TimeField::Day => {
                let day = goto::nearest(text, today, *start, dates)?;
                let days = start.until(*end).ok()?.get_days().max(1);
                Some(DraftTime::AllDay {
                    start: day,
                    end: day.checked_add(i64::from(days).days()).ok()?,
                })
            }
            TimeField::LastDay => {
                let day = last_day(*start)?;
                (day >= *start).then_some(DraftTime::AllDay {
                    start: *start,
                    end: day.tomorrow().ok()?,
                })
            }
            _ => None,
        },
    }
}

/// What a new event has beyond its time, title and guests; a field at its
/// default says nothing to Google.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Extras {
    pub location: String,
    pub description: String,
    /// As typed: `default`, `none`, `10m, 1h email`.
    pub reminders: String,
    pub repeat: Repeat,
    pub busy: bool,
    pub visibility: Visibility,
    /// A colour id; `None` is the calendar's own.
    pub color: Option<String>,
    /// Google Drive files to attach.
    pub links: Vec<String>,
}

/// The call a new event gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    None,
    Meet,
    Teams,
    /// A link of the user's own.
    Link(u32),
}

impl From<CallProvider> for Call {
    fn from(p: CallProvider) -> Self {
        match p {
            CallProvider::Meet => Call::Meet,
            CallProvider::Teams => Call::Teams,
            CallProvider::Link(id) => Call::Link(id),
        }
    }
}

impl Call {
    /// The next one by key: the preferred call, the others, none, and
    /// round; only those that can be had.
    pub fn next(self, calls: &Calls, preferred: CallProvider, meet: bool, teams: bool) -> Call {
        let mut providers = calls.providers();
        providers.sort_by_key(|p| *p != preferred);
        let order: Vec<Call> = std::iter::once(Call::None)
            .chain(providers.into_iter().map(Call::from))
            .collect();
        let can = |c: &Call| match c {
            Call::None | Call::Link(_) => true,
            Call::Meet => meet,
            Call::Teams => teams,
        };
        let at = order.iter().position(|c| *c == self).unwrap_or(0);
        (1..=order.len())
            .map(|i| order[(at + i) % order.len()])
            .find(can)
            .unwrap_or(Call::None)
    }
}

/// `body` with a call's link (Teams, the user's own): in its location when that is empty,
/// else on a line of its own after the description (a `<br>` before it in
/// one with marks). Nothing that was typed is replaced.
pub fn with_call_link(body: &mut Value, join: &str) {
    let text = |name: &str| body[name].as_str().unwrap_or_default().trim().to_owned();
    if text("location").is_empty() {
        body["location"] = json!(join);
        return;
    }
    let description = text("description");
    body["description"] = if description.is_empty() {
        json!(join)
    } else if super::description::is_html(&description) {
        json!(format!("{description}<br>{}", join.replace('&', "&amp;")))
    } else {
        json!(format!("{description}\n{join}"))
    };
}

impl Default for Extras {
    fn default() -> Self {
        Self {
            location: String::new(),
            description: String::new(),
            reminders: String::new(),
            repeat: Repeat::Never,
            busy: true,
            visibility: Visibility::Default,
            color: None,
            links: Vec::new(),
        }
    }
}

/// `body` with `extras`. `calendar_zone` names the zone of a repeating
/// event whose own has no name (Google needs one to repeat it). `false`
/// when the reminders do not read: `body` is then unchanged.
pub fn with_extras(
    body: &mut Value,
    time: &DraftTime,
    extras: &Extras,
    calendar_zone: Option<&str>,
) -> bool {
    let Some(reminders) = reminders_from(&extras.reminders) else {
        return false;
    };
    if reminders["reminders"]["useDefault"] != true {
        body["reminders"] = reminders["reminders"].clone();
    }
    for (name, text) in [
        ("location", &extras.location),
        ("description", &extras.description),
    ] {
        let text = text.trim();
        if !text.is_empty() {
            body[name] = json!(text);
        }
    }
    // Where Google repeats it: in its own zone, or its calendar's.
    let first = match time {
        DraftTime::Timed { start, .. } => calendar_zone
            .filter(|_| start.time_zone().iana_name().is_none())
            .and_then(|z| TimeZone::get(z).ok())
            .map_or(start.date(), |z| start.with_time_zone(z).date()),
        DraftTime::AllDay { start, .. } => *start,
    };
    let rule = extras.repeat.lines(first);
    if !rule.is_empty() {
        body["recurrence"] = json!(rule);
        if let (DraftTime::Timed { .. }, Some(zone)) = (time, calendar_zone) {
            for point in ["start", "end"] {
                if body[point].get("timeZone").is_none() {
                    body[point]["timeZone"] = json!(zone);
                }
            }
        }
    }
    if !extras.busy {
        body["transparency"] = json!("transparent");
    }
    if extras.visibility != Visibility::Default {
        body["visibility"] = json!(extras.visibility.as_str());
    }
    if let Some(color) = &extras.color {
        body["colorId"] = json!(color);
    }
    for url in &extras.links {
        if let Some(added) = link_added(body, url) {
            body["attachments"] = added["attachments"].clone();
        }
    }
    true
}

/// The draft moved later (`minutes` < 0: earlier), keeping its length;
/// an all-day draft moves by whole days (`minutes` / 1440).
pub fn shift(time: &DraftTime, minutes: i64) -> Option<DraftTime> {
    match time {
        DraftTime::Timed { start, end } => Some(DraftTime::Timed {
            start: start.checked_add(minutes.minutes()).ok()?,
            end: end.checked_add(minutes.minutes()).ok()?,
        }),
        DraftTime::AllDay { start, end } => {
            let days = minutes / DAY_MINUTES;
            Some(DraftTime::AllDay {
                start: start.checked_add(days.days()).ok()?,
                end: end.checked_add(days.days()).ok()?,
            })
        }
    }
}

/// The draft's end moved by `minutes` (a day at a time for all-day),
/// never shorter than one slot (one day).
pub fn stretch(time: &DraftTime, minutes: i64) -> Option<DraftTime> {
    match time {
        DraftTime::Timed { start, end } => {
            let end = end.checked_add(minutes.minutes()).ok()?;
            let shortest = start.checked_add(SNAP_MINUTES.minutes()).ok()?;
            Some(DraftTime::Timed {
                start: start.clone(),
                end: if end < shortest { shortest } else { end },
            })
        }
        DraftTime::AllDay { start, end } => {
            let end = end.checked_add((minutes / DAY_MINUTES).days()).ok()?;
            Some(DraftTime::AllDay {
                start: *start,
                end: end.max(start.tomorrow().ok()?),
            })
        }
    }
}

/// Timed ↔ all-day: a timed draft becomes all-day on the days it covers
/// in `zone`; an all-day one becomes [`DEFAULT_MINUTES`] at 09:00 on its
/// first day.
pub fn toggle_all_day(time: &DraftTime, zone: &TimeZone) -> Option<DraftTime> {
    match time {
        DraftTime::Timed { start, end } => {
            let first = start.with_time_zone(zone.clone()).date();
            let end = end.with_time_zone(zone.clone());
            // An end at midnight does not cover the day it lands on.
            let last = if end.time() == Time::midnight() && end.date() > first {
                end.date().yesterday().ok()?
            } else {
                end.date()
            };
            all_day(first, last)
        }
        DraftTime::AllDay { start, .. } => at_click(*start, MORNING_MINUTE, zone),
    }
}

/// The wall-clock minutes `[start, end)` that `time` covers on `day` in
/// `zone`, clipped to the day: where a timed draft is drawn in that day's
/// column. `None` when it is all-day or not on that day.
pub fn minutes_on(time: &DraftTime, day: Date, zone: &TimeZone) -> Option<(i64, i64)> {
    let DraftTime::Timed { start, end } = time else {
        return None;
    };
    let (start, end) = (
        start.with_time_zone(zone.clone()),
        end.with_time_zone(zone.clone()),
    );
    let minute = |z: &Zoned| i64::from(z.hour()) * 60 + i64::from(z.minute());
    let from = match start.date().cmp(&day) {
        std::cmp::Ordering::Greater => return None,
        std::cmp::Ordering::Equal => minute(&start),
        std::cmp::Ordering::Less => 0,
    };
    let to = match end.date().cmp(&day) {
        std::cmp::Ordering::Less => return None,
        std::cmp::Ordering::Equal => minute(&end),
        std::cmp::Ordering::Greater => DAY_MINUTES,
    };
    (to > from).then_some((from, to))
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

    use super::super::clock::Clock;
    use super::super::dates::DateFormat;
    use super::*;

    /// Typed on Tuesday 2026-11-17, dates as `2026-11-17`.
    fn typing(clock: Clock) -> Typing {
        Typing {
            clock,
            dates: DateFormat::Iso,
            today: date(2026, 11, 17),
        }
    }

    fn prague() -> TimeZone {
        TimeZone::get("Europe/Prague").unwrap()
    }

    #[test]
    fn a_meeting_is_trimmed_unless_too_little_is_left() {
        let at = |h: i8, m: i8| {
            date(2026, 11, 18)
                .at(h, m, 0, 0)
                .to_zoned(prague())
                .unwrap()
        };
        let half = DraftTime::Timed {
            start: at(10, 0),
            end: at(10, 30),
        };
        assert_eq!(
            trimmed(half.clone(), 5, 5),
            DraftTime::Timed {
                start: at(10, 5),
                end: at(10, 25)
            }
        );
        assert_eq!(trimmed(half.clone(), 0, 0), half);
        let quarter = DraftTime::Timed {
            start: at(10, 0),
            end: at(10, 15),
        };
        assert_eq!(
            trimmed(quarter.clone(), 5, 5),
            quarter,
            "5 minutes would be left"
        );
        let day = DraftTime::AllDay {
            start: date(2026, 11, 18),
            end: date(2026, 11, 19),
        };
        assert_eq!(trimmed(day.clone(), 5, 5), day);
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
    fn a_drag_follows_the_mouse_to_the_nearest_boundary() {
        let z = prague();
        let day = date(2026, 11, 17);
        let q = Snap::Quarter;
        let drag = |from: f64, to: (Date, f64), snap| {
            times(&drag_range((day, from), to, snap, &z).unwrap())
        };
        // Down from 10:05: the pressed slot's start stays, the end follows.
        assert_eq!(
            drag(605.0, (day, 612.0), q),
            ("2026-11-17 10:00".into(), "2026-11-17 10:15".into()),
            "one step at least"
        );
        assert_eq!(
            drag(605.0, (day, 638.0), q),
            ("2026-11-17 10:00".into(), "2026-11-17 10:45".into())
        );
        // Up from 10:05: the pressed slot's end stays.
        assert_eq!(
            drag(605.0, (day, 548.0), q),
            ("2026-11-17 09:15".into(), "2026-11-17 10:15".into())
        );
        // Across midnight.
        assert_eq!(
            drag(1320.0, (date(2026, 11, 18), 62.0), q),
            ("2026-11-17 22:00".into(), "2026-11-18 01:00".into())
        );
        // Up into the day before.
        assert_eq!(
            drag(60.0, (date(2026, 11, 16), 1380.0), q),
            ("2026-11-16 23:00".into(), "2026-11-17 01:15".into())
        );
        // To the bottom of the day: midnight.
        assert_eq!(drag(1400.0, (day, 1440.0), q).1, "2026-11-18 00:00");
        // Alt: hours; Ctrl+Alt: five minutes.
        assert_eq!(
            drag(605.0, (day, 700.0), Snap::Hour),
            ("2026-11-17 10:00".into(), "2026-11-17 12:00".into())
        );
        assert_eq!(
            drag(605.0, (day, 627.0), Snap::Fine),
            ("2026-11-17 10:05".into(), "2026-11-17 10:25".into())
        );
        assert_eq!(Snap::from_modifiers(true, true), Snap::Fine);
        assert_eq!(Snap::from_modifiers(true, false), Snap::Hour);
        assert_eq!(Snap::from_modifiers(false, true), Snap::Quarter);
    }

    #[test]
    fn a_click_takes_its_slot_or_with_alt_its_hour() {
        let z = prague();
        let day = date(2026, 11, 17);
        let d = at_click_snapped(day, 607.5, Snap::Quarter, &z).unwrap();
        assert_eq!(
            times(&d),
            ("2026-11-17 10:00".into(), "2026-11-17 10:30".into())
        );
        let d = at_click_snapped(day, 637.0, Snap::Hour, &z).unwrap();
        assert_eq!(
            times(&d),
            ("2026-11-17 10:00".into(), "2026-11-17 11:00".into())
        );
        assert_eq!(exact_minute_at(48.0 * 9.5, 48.0), 570.0);
        assert_eq!(exact_minute_at(-5.0, 48.0), 0.0);
        assert_eq!(exact_minute_at(1e9, 48.0), 1440.0);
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
    fn a_draft_is_drawn_on_each_day_it_covers() {
        let z = prague();
        let d = drag_range(
            (date(2026, 11, 17), 1320.0),
            (date(2026, 11, 18), 75.0),
            Snap::Quarter,
            &z,
        )
        .unwrap();
        assert_eq!(
            minutes_on(&d, date(2026, 11, 17), &z),
            Some((22 * 60, DAY_MINUTES))
        );
        assert_eq!(minutes_on(&d, date(2026, 11, 18), &z), Some((0, 75)));
        assert_eq!(minutes_on(&d, date(2026, 11, 19), &z), None);
        let midnight = at_click(date(2026, 11, 17), 23 * 60 + 30, &z).unwrap();
        assert_eq!(
            minutes_on(&midnight, date(2026, 11, 18), &z),
            None,
            "ends at midnight"
        );
        assert_eq!(
            minutes_on(
                &all_day(date(2026, 11, 17), date(2026, 11, 17)).unwrap(),
                date(2026, 11, 17),
                &z
            ),
            None
        );
    }

    #[test]
    fn a_draft_moves_stretches_and_turns_all_day_by_keys() {
        let z = prague();
        let d = at_click(date(2026, 11, 17), 9 * 60, &z).unwrap();
        let later = shift(&d, 15).unwrap();
        assert_eq!(
            times(&later),
            ("2026-11-17 09:15".into(), "2026-11-17 09:45".into())
        );
        let next_day = shift(&d, DAY_MINUTES).unwrap();
        assert_eq!(times(&next_day).0, "2026-11-18 09:00");
        let longer = stretch(&d, 30).unwrap();
        assert_eq!(times(&longer).1, "2026-11-17 10:00");
        let shortest = stretch(&d, -120).unwrap();
        assert_eq!(times(&shortest).1, "2026-11-17 09:15", "one slot at least");

        let day = toggle_all_day(&d, &z).unwrap();
        assert_eq!(times(&day), ("2026-11-17".into(), "2026-11-18".into()));
        let two = stretch(&day, DAY_MINUTES).unwrap();
        assert_eq!(times(&two).1, "2026-11-19");
        assert_eq!(
            times(&stretch(&two, -3 * DAY_MINUTES).unwrap()).1,
            "2026-11-18"
        );
        assert_eq!(times(&shift(&two, -DAY_MINUTES).unwrap()).0, "2026-11-16");
        let back = toggle_all_day(&day, &z).unwrap();
        assert_eq!(
            times(&back),
            ("2026-11-17 09:00".into(), "2026-11-17 09:30".into())
        );

        // A timed draft ending at midnight is one day, not two.
        let late = at_click(date(2026, 11, 17), 23 * 60 + 30, &z).unwrap();
        assert_eq!(
            times(&toggle_all_day(&late, &z).unwrap()),
            ("2026-11-17".into(), "2026-11-18".into())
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

    #[test]
    fn a_meeting_lists_the_organiser_and_each_guest_once() {
        let mut body = json!({"summary": "Sync"});
        with_guests(
            &mut body,
            "me@x.cz",
            &[
                ("a@x.cz".into(), Some("Anna".into())),
                ("A@x.cz".into(), None),
                ("ME@x.cz".into(), None),
            ],
            Some("req1"),
        );
        assert_eq!(
            body["attendees"],
            json!([
                {"email": "me@x.cz", "organizer": true, "responseStatus": "accepted"},
                {"email": "a@x.cz", "displayName": "Anna"},
            ])
        );
        assert_eq!(body["conferenceData"]["createRequest"]["requestId"], "req1");
        let mut plain = json!({});
        with_guests(
            &mut plain,
            "c_group@group.calendar.google.com",
            &[("b@x.cz".into(), None)],
            None,
        );
        assert_eq!(
            plain["attendees"][0]["email"],
            "c_group@group.calendar.google.com"
        );
        assert!(plain.get("conferenceData").is_none());
    }

    #[test]
    fn typed_times_move_and_stretch_the_draft() {
        let zone = TimeZone::get("Europe/Prague").unwrap();
        let z = |d: Date, h: i8, m: i8| d.at(h, m, 0, 0).to_zoned(zone.clone()).unwrap();
        let day = jiff::civil::date(2026, 11, 18);
        let t = DraftTime::Timed {
            start: z(day, 11, 0),
            end: z(day, 11, 45),
        };
        let texts = |t: &DraftTime| time_texts(t, &zone, typing(Clock::H24)).join(" ");
        let go = |t: &DraftTime, f, s: &str| typed(t, f, s, &zone, typing(Clock::H24), false);
        assert_eq!(texts(&t), "2026-11-18 11:00 11:45 2026-11-18");
        let moved = go(&t, TimeField::Start, "14:30").unwrap();
        assert_eq!(texts(&moved), "2026-11-18 14:30 15:15 2026-11-18");
        let moved = go(&moved, TimeField::Day, "2026-11-20").unwrap();
        assert_eq!(texts(&moved), "2026-11-20 14:30 15:15 2026-11-20");
        let longer = go(&t, TimeField::End, "13").unwrap();
        assert_eq!(texts(&longer), "2026-11-18 11:00 13:00 2026-11-18");
        // Past midnight and back again.
        let night = go(&t, TimeField::End, "1:00").unwrap();
        assert_eq!(texts(&night), "2026-11-18 11:00 01:00 2026-11-19");
        let back = go(&night, TimeField::End, "12:00").unwrap();
        assert_eq!(texts(&back), "2026-11-18 11:00 12:00 2026-11-18");
        // Over several days, the day it ends on stays.
        let days = go(&t, TimeField::LastDay, "2026-11-20").unwrap();
        assert_eq!(texts(&days), "2026-11-18 11:00 11:45 2026-11-20");
        let days = go(&days, TimeField::End, "9:00").unwrap();
        assert_eq!(texts(&days), "2026-11-18 11:00 09:00 2026-11-20");
        assert!(go(&t, TimeField::LastDay, "2026-11-17").is_none());
        assert!(go(&t, TimeField::Start, "soon").is_none());
        // The day it ends on was chosen: a new end stays there.
        let two = DraftTime::Timed {
            start: z(day, 9, 0),
            end: z(day.tomorrow().unwrap(), 8, 0),
        };
        let end = |set, clock, s: &str| {
            texts(&typed(&two, TimeField::End, s, &zone, typing(clock), set).unwrap())
        };
        assert_eq!(
            end(true, Clock::H24, "17:00"),
            "2026-11-18 09:00 17:00 2026-11-19"
        );
        assert_eq!(
            end(false, Clock::H24, "17:00"),
            "2026-11-18 09:00 17:00 2026-11-18"
        );
        // Overnight, a bare "11" on the 12-hour clock is 11 pm.
        let night = DraftTime::Timed {
            start: z(day, 22, 0),
            end: z(day.tomorrow().unwrap(), 1, 0),
        };
        let t11 = typed(
            &night,
            TimeField::End,
            "11",
            &zone,
            typing(Clock::H12),
            false,
        )
        .unwrap();
        assert_eq!(texts(&t11), "2026-11-18 22:00 23:00 2026-11-18");
        // Across the change to winter time the wall clock holds.
        let autumn = jiff::civil::date(2026, 10, 24);
        let t = DraftTime::Timed {
            start: z(autumn, 22, 0),
            end: z(autumn.tomorrow().unwrap(), 6, 0),
        };
        let t = go(&t, TimeField::Start, "23:00").unwrap();
        assert_eq!(texts(&t), "2026-10-24 23:00 07:00 2026-10-25");
        // On the 12-hour clock a bare end is the first one after the start.
        let pm = typed(
            &DraftTime::Timed {
                start: z(day, 13, 0),
                end: z(day, 14, 0),
            },
            TimeField::End,
            "5",
            &zone,
            typing(Clock::H12),
            false,
        )
        .unwrap();
        assert_eq!(texts(&pm), "2026-11-18 13:00 17:00 2026-11-18");
    }

    #[test]
    fn typed_days_move_and_stretch_an_all_day_draft() {
        let zone = TimeZone::UTC;
        let day = |d| jiff::civil::date(2026, 11, d);
        let t = all_day(day(18), day(19)).unwrap();
        let go = |f, s: &str| typed(&t, f, s, &zone, typing(Clock::H24), false);
        assert_eq!(
            time_texts(&t, &zone, typing(Clock::H24)),
            ["2026-11-18", "", "", "2026-11-19"]
        );
        assert_eq!(
            go(TimeField::Day, "2026-11-23"),
            all_day(day(23), day(24)),
            "its length kept"
        );
        assert_eq!(
            go(TimeField::LastDay, "2026-11-18"),
            all_day(day(18), day(18))
        );
        assert_eq!(go(TimeField::LastDay, "2026-11-17"), None);
    }

    #[test]
    fn extras_go_into_the_body_and_defaults_say_nothing() {
        let day = jiff::civil::date(2026, 11, 18);
        let t = all_day(day, day).unwrap();
        let plain = to_google(&t, "X");
        let mut body = plain.clone();
        assert!(with_extras(&mut body, &t, &Extras::default(), None));
        assert_eq!(body, plain);
        let x = Extras {
            location: " Rudolfinum ".into(),
            description: "Agenda".into(),
            reminders: "10m".into(),
            repeat: Repeat::Weekly,
            busy: false,
            visibility: Visibility::Private,
            color: Some("5".into()),
            links: vec![
                "https://docs.google.com/document/d/1".into(),
                "https://docs.google.com/document/d/1".into(),
                "https://example.com/".into(),
            ],
        };
        assert!(with_extras(&mut body, &t, &x, Some("Europe/Prague")));
        assert_eq!(body["location"], "Rudolfinum");
        assert_eq!(body["description"], "Agenda");
        assert_eq!(body["reminders"]["overrides"][0]["minutes"], 10);
        assert_eq!(body["recurrence"], json!(["RRULE:FREQ=WEEKLY;BYDAY=WE"]));
        assert!(body["start"].get("timeZone").is_none(), "a day has no zone");
        assert_eq!(body["transparency"], "transparent");
        assert_eq!(body["visibility"], "private");
        assert_eq!(body["colorId"], "5");
        let link = "https://docs.google.com/document/d/1";
        assert_eq!(
            body["attachments"],
            json!([{"fileUrl": link, "title": link}]),
            "once, and only Drive's"
        );
        let bad = Extras {
            reminders: "soonish".into(),
            ..x
        };
        let mut body = plain.clone();
        assert!(!with_extras(&mut body, &t, &bad, None));
        assert_eq!(body, plain);

        // A repeating event in a zone without a name takes its calendar's.
        let fixed = TimeZone::fixed(jiff::tz::offset(1));
        let t = at_click(day, 600, &fixed).unwrap();
        let mut body = to_google(&t, "X");
        let daily = Extras {
            repeat: Repeat::Daily,
            ..Extras::default()
        };
        assert!(with_extras(&mut body, &t, &daily, Some("Europe/Prague")));
        assert_eq!(body["start"]["timeZone"], "Europe/Prague");
    }

    #[test]
    fn the_call_goes_round_through_those_that_can_be_had() {
        use CallProvider as P;
        let round = |p, meet, teams| {
            let mut c = Call::None;
            [(); 3].map(|()| {
                c = c.next(&Calls::default(), p, meet, teams);
                c
            })
        };
        use Call::*;
        assert_eq!(round(P::Meet, true, true), [Meet, Teams, None]);
        assert_eq!(round(P::Teams, true, true), [Teams, Meet, None]);
        assert_eq!(round(P::Teams, true, false), [Meet, None, Meet]);
        assert_eq!(round(P::Meet, false, true), [Teams, None, Teams]);
        assert_eq!(round(P::Meet, false, false), [None, None, None]);
        // One that cannot be had any more still leads on.
        assert_eq!(Teams.next(&Calls::default(), P::Teams, false, false), None);
        // The user's own links too, the preferred one first.
        let mut calls = Calls::default();
        calls
            .put_link(Option::None, "Room", "https://a.example/1")
            .unwrap();
        let id = calls.links[0].id;
        assert_eq!(None.next(&calls, P::Link(id), true, false), Link(id));
        assert_eq!(Link(id).next(&calls, P::Link(id), true, false), Meet);
        assert_eq!(Meet.next(&calls, P::Meet, true, false), Link(id));
    }

    #[test]
    fn a_teams_link_never_replaces_a_place() {
        let join = "https://teams.microsoft.com/l/meetup-join/abc";
        let mut body = json!({"summary": "X"});
        with_call_link(&mut body, join);
        assert_eq!(body, json!({"summary": "X", "location": join}));
        let mut body = json!({"location": "Rudolfinum", "description": "Agenda"});
        with_call_link(&mut body, join);
        assert_eq!(body["location"], "Rudolfinum");
        assert_eq!(body["description"], format!("Agenda\n{join}"));
        // Nor any call link that was typed.
        let old = "https://teams.microsoft.com/l/meetup-join/old";
        let mut body = json!({"location": "https://zoom.us/j/9", "description": old});
        with_call_link(&mut body, join);
        assert_eq!(body["location"], "https://zoom.us/j/9");
        assert_eq!(body["description"], format!("{old}\n{join}"));
    }
}
