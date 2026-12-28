//! What is coming up, for the desktop around calzero: the next meetings
//! (the bar's line and its list, `calzero --next`), the one to join
//! (`calzero --join`), and when reminders are due.
//!
//! A meeting here is a timed event the user has not declined; all-day
//! events are not meetings. One that is on now comes first.

use jiff::tz::TimeZone;
use jiff::{SignedDuration, Span, Timestamp};
use serde_json::{Value, json};

use crate::event::EventTime;
use crate::view::clock::Clock;
use crate::view::dates::DateFormat;
use crate::view::occurrence::Occurrence;

/// What was worked out from the store, kept until the store changes or it
/// grows old: what is ahead changes mostly with the clock alone.
#[derive(Debug, Clone)]
pub struct Kept<T> {
    value: Option<(Timestamp, T)>,
    changes: u64,
}

impl<T> Default for Kept<T> {
    fn default() -> Self {
        Self {
            value: None,
            changes: 0,
        }
    }
}

impl<T> Kept<T> {
    /// The store changed: to be read again.
    pub fn changed(&mut self) {
        self.value = None;
        self.changes += 1;
    }

    /// What was read at most `keeps` before `now`. One from after `now`
    /// (the clock was put back) is not fresh.
    pub fn fresh(&self, now: Timestamp, keeps: SignedDuration) -> Option<&T> {
        let (at, value) = self.value.as_ref()?;
        let age = now.duration_since(*at);
        (!age.is_negative() && age < keeps).then_some(value)
    }

    /// To be handed to [`Kept::keep`] with what a read starting now finds.
    pub fn reading(&self) -> u64 {
        self.changes
    }

    /// Keeps `value`, read as of `at`; not when the store changed since
    /// the read began (`reading`).
    pub fn keep(&mut self, at: Timestamp, value: T, reading: u64) {
        if reading == self.changes {
            self.value = Some((at, value));
        }
    }
}

/// A meeting for the bar: an occurrence with what its JSON adds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meeting {
    pub occurrence: Occurrence,
    pub start: Timestamp,
    pub end: Timestamp,
    /// The call to join (`calzero::view::panel::Details::join`).
    pub join: Option<String>,
    pub calendar: String,
}

/// The indices of `items` that are meetings ending after `now` and
/// starting before `now + ahead`, on now first, then soonest first.
pub fn next(items: &[Occurrence], now: Timestamp, ahead: Span) -> Vec<usize> {
    let until = now.checked_add(ahead).unwrap_or(now);
    let mut list: Vec<(Timestamp, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, o)| match &o.time {
            EventTime::Timed { start, end, .. }
                if !o.declined && *end > now && *start < until && start < end =>
            {
                Some((*start, i))
            }
            _ => None,
        })
        .collect();
    list.sort();
    list.into_iter().map(|(_, i)| i).collect()
}

/// The meeting `calzero --join` opens: the one on now with a call (the
/// latest started), else the next one with a call starting within
/// `soon`.
pub fn to_join(meetings: &[Meeting], now: Timestamp, soon: Span) -> Option<&Meeting> {
    let until = now.checked_add(soon).unwrap_or(now);
    meetings
        .iter()
        .filter(|m| m.join.is_some() && m.start <= now && now < m.end)
        .max_by_key(|m| m.start)
        .or_else(|| {
            meetings
                .iter()
                .filter(|m| m.join.is_some() && m.start > now && m.start <= until)
                .min_by_key(|m| m.start)
        })
}

/// The bar's view of `meetings` (sorted as [`next`] sorts them) as JSON:
/// `text` for the bar ("in 12 min · Sync", "Sync · until 10:30",
/// empty with nothing ahead, or when the next one starts further off than
/// `within` minutes — `None`: however far), `tooltip`, `class` (`now`,
/// `soon` within 15 minutes, `later`, `none` with no text), `join` (the
/// call of [`to_join`]), and `meetings`, each with its title, time,
/// calendar, call, whether it waits for an answer, and the keys to answer
/// it with; the tooltip and the list hold every meeting ahead regardless.
pub fn bar_json(
    meetings: &[Meeting],
    now: Timestamp,
    zone: &TimeZone,
    clock: Clock,
    dates: DateFormat,
    within: Option<i64>,
) -> Value {
    let at = |t: Timestamp| clock.of(&t.to_zoned(zone.clone()));
    let minutes = |a: Timestamp, b: Timestamp| (b.as_second() - a.as_second()).div_euclid(60);
    let first = meetings
        .first()
        .filter(|m| within.is_none_or(|w| minutes(now, m.start) < w));
    let (text, class) = match first {
        None => (String::new(), "none"),
        Some(m) if m.start <= now => (format!("{} · until {}", title(m), at(m.end)), "now"),
        Some(m) => {
            let left = minutes(now, m.start);
            // How long until it is comes first: the bar cuts a long title.
            let when = match (left / 60, left % 60) {
                (0, min) => format!("in {} min", min.max(1)),
                (h, 0) if h < 24 => format!("in {h} h"),
                (h, min) if h < 24 => format!("in {h} h {min} min"),
                _ => format!(
                    "{} {}",
                    m.start.to_zoned(zone.clone()).strftime("%a"),
                    at(m.start)
                ),
            };
            (
                format!("{when} · {}", title(m)),
                if left <= 15 { "soon" } else { "later" },
            )
        }
    };
    let tooltip = meetings
        .iter()
        .take(5)
        .map(|m| format!("{}–{} {}", at(m.start), at(m.end), title(m)))
        .collect::<Vec<_>>()
        .join("\n");
    let list: Vec<Value> = meetings
        .iter()
        .map(|m| {
            json!({
                "title": title(m),
                "start": m.start.to_string(),
                "end": m.end.to_string(),
                "when": format!("{}–{}", at(m.start), at(m.end)),
                "day": dates.short(m.start.to_zoned(zone.clone()).date()),
                "calendar": m.calendar,
                "join": m.join,
                "unanswered": m.occurrence.unanswered,
                "repeats": m.occurrence.master_id.is_some(),
                "cal": m.occurrence.cal.number(),
                "id": m.occurrence.id,
            })
        })
        .collect();
    json!({
        "text": text,
        "tooltip": tooltip,
        "class": class,
        "join": to_join(meetings, now, Span::new().minutes(15)).and_then(|m| m.join.clone()),
        "meetings": list,
    })
}

/// Whether an event (Google's JSON) is something to be at: not shown as
/// free time (`transparency: transparent`) and not one of the kinds that
/// only mark a state (out of office, working location, focus time).
pub fn is_meeting(raw: &Value) -> bool {
    raw.get("transparency").and_then(Value::as_str) != Some("transparent")
        && !matches!(
            raw.get("eventType").and_then(Value::as_str),
            Some("outOfOffice" | "workingLocation" | "focusTime")
        )
}

/// Whether a reminder due at `at` pops up now: it came due since the last
/// look (`last`), and not so long ago that it would only be noise (a
/// machine waking up after the meeting does not remind of it).
pub fn fires(at: Timestamp, last: Timestamp, now: Timestamp) -> bool {
    let late = Span::new().minutes(10);
    last < at && at <= now && now.checked_sub(late).is_ok_and(|t| at > t)
}

/// A meeting's title for the bar: trimmed, at most [`TITLE_CHARS`]
/// characters (anyone can name an event; the bar has a line).
fn title(m: &Meeting) -> String {
    let t = m
        .occurrence
        .summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("(no title)");
    if t.chars().count() > TITLE_CHARS {
        let cut: String = t.chars().take(TITLE_CHARS - 1).collect();
        format!("{}…", cut.trim_end())
    } else {
        t.to_owned()
    }
}

/// The longest title the bar gets.
pub const TITLE_CHARS: usize = 60;

/// When the reminders of an event starting at `start` pop up: its own
/// (`reminders.overrides`) or, with `useDefault`, its calendar's
/// (`defaults`, the calendar list entry's `defaultReminders`); only the
/// `popup` ones (an e-mail reminder is Google's to send).
pub fn reminders(raw: &Value, defaults: &Value, start: Timestamp) -> Vec<Timestamp> {
    let own = raw.get("reminders");
    let list = match own {
        Some(r) if r.get("useDefault").and_then(Value::as_bool) == Some(false) => {
            r.get("overrides").cloned().unwrap_or(Value::Null)
        }
        _ => defaults.clone(),
    };
    let mut out: Vec<Timestamp> = list
        .as_array()
        .map(|l| {
            l.iter()
                .filter(|r| r.get("method").and_then(Value::as_str) == Some("popup"))
                .filter_map(|r| r.get("minutes")?.as_i64())
                .filter(|m| (0..=40320).contains(m))
                .filter_map(|m| start.checked_sub(Span::new().minutes(m)).ok())
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out.dedup();
    out
}

/// Which desktop notifications the settings ask for (Settings ›
/// Notifications).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Alerts {
    /// The events' own (or their calendars' default) popup reminders.
    pub reminders: bool,
    /// A meeting with a call: this many minutes before it starts.
    pub meeting_before: Option<i64>,
}

/// What pops up for an event: an ordinary reminder, or the meeting alert
/// (with Join, and the sound when it is on).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pops {
    Reminder,
    Meeting,
}

/// When an event starting at `start` pops up, by `alerts`: its reminders
/// (see [`reminders`]) and, for a timed meeting with a call, the meeting
/// alert; one at the same moment as a reminder replaces it.
pub fn plan(
    raw: &Value,
    defaults: &Value,
    start: Timestamp,
    timed_call: bool,
    alerts: Alerts,
) -> Vec<(Timestamp, Pops)> {
    let mut out: Vec<(Timestamp, Pops)> = if alerts.reminders {
        reminders(raw, defaults, start)
            .into_iter()
            .map(|at| (at, Pops::Reminder))
            .collect()
    } else {
        Vec::new()
    };
    if timed_call
        && let Some(minutes) = alerts.meeting_before
        && let Ok(at) = start.checked_sub(Span::new().minutes(minutes))
    {
        out.retain(|(t, _)| *t != at);
        out.push((at, Pops::Meeting));
        out.sort_by_key(|(t, _)| *t);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn meeting(id: &str, start: &str, end: &str, join: Option<&str>) -> Meeting {
        let mut o = Occurrence::for_test(id);
        o.summary = Some(id.into());
        o.time = EventTime::Timed {
            start: ts(start),
            end: ts(end),
            start_zone: None,
            end_zone: None,
        };
        Meeting {
            occurrence: o,
            start: ts(start),
            end: ts(end),
            join: join.map(str::to_owned),
            calendar: "Work".into(),
        }
    }

    #[test]
    fn kept_until_something_changes_or_it_grows_old() {
        let hour = SignedDuration::from_hours(1);
        let (at, soon) = (ts("2026-11-17T09:00:00Z"), ts("2026-11-17T09:59:59Z"));
        let mut kept = Kept::default();
        assert_eq!(kept.fresh(at, hour), None);
        kept.keep(at, 1, kept.reading());
        assert_eq!(kept.fresh(at, hour), Some(&1));
        assert_eq!(kept.fresh(soon, hour), Some(&1));
        assert_eq!(kept.fresh(ts("2026-11-17T10:00:00Z"), hour), None, "old");
        assert_eq!(
            kept.fresh(ts("2026-11-17T08:59:59Z"), hour),
            None,
            "clock back"
        );
        // A read that began before a change is not kept.
        let reading = kept.reading();
        kept.changed();
        assert_eq!(kept.fresh(soon, hour), None);
        kept.keep(soon, 2, reading);
        assert_eq!(kept.fresh(soon, hour), None);
        kept.keep(soon, 3, kept.reading());
        assert_eq!(kept.fresh(soon, hour), Some(&3));
    }

    #[test]
    fn meetings_on_now_first_and_no_all_day_or_declined() {
        let m = |id, s, e| meeting(id, s, e, None).occurrence;
        let mut declined = m("no", "2026-11-17T15:00:00Z", "2026-11-17T16:00:00Z");
        declined.declined = true;
        let mut all_day = Occurrence::for_test("day");
        all_day.time = EventTime::AllDay {
            start: jiff::civil::date(2026, 11, 17),
            end: jiff::civil::date(2026, 11, 18),
        };
        let items = vec![
            m("later", "2026-11-17T16:00:00Z", "2026-11-17T17:00:00Z"),
            m("now", "2026-11-17T14:30:00Z", "2026-11-17T15:30:00Z"),
            m("over", "2026-11-17T13:00:00Z", "2026-11-17T14:00:00Z"),
            m("tomorrow", "2026-11-18T16:00:00Z", "2026-11-18T17:00:00Z"),
            declined,
            all_day,
        ];
        let ids: Vec<&str> = next(&items, ts("2026-11-17T15:00:00Z"), Span::new().hours(12))
            .into_iter()
            .map(|i| items[i].id.as_str())
            .collect();
        assert_eq!(ids, ["now", "later"]);
    }

    #[test]
    fn the_bar_says_what_is_on_and_what_comes() {
        let zone = TimeZone::get("Europe/Prague").unwrap();
        let soon = meeting(
            "Sync",
            "2026-11-17T15:10:00Z",
            "2026-11-17T15:40:00Z",
            Some("https://meet.google.com/abc"),
        );
        let now = ts("2026-11-17T15:00:00Z");
        let v = bar_json(
            std::slice::from_ref(&soon),
            now,
            &zone,
            Clock::H24,
            DateFormat::Named,
            Some(120),
        );
        assert_eq!(v["text"], "in 10 min · Sync");
        assert_eq!(v["class"], "soon");
        assert_eq!(v["join"], "https://meet.google.com/abc");
        assert_eq!(v["meetings"][0]["when"], "16:10–16:40");

        let on = meeting(
            "Review",
            "2026-11-17T14:30:00Z",
            "2026-11-17T15:30:00Z",
            None,
        );
        let v = bar_json(
            &[on, soon.clone()],
            now,
            &zone,
            Clock::H12,
            DateFormat::Named,
            Some(120),
        );
        assert_eq!(v["text"], "Review · until 4:30 pm");
        assert_eq!(v["class"], "now");
        // The on-now one has no call: the next one within 15 minutes does.
        assert_eq!(v["join"], "https://meet.google.com/abc");

        let v = bar_json(&[], now, &zone, Clock::H24, DateFormat::Named, None);
        assert_eq!(
            (v["text"].as_str(), v["class"].as_str()),
            (Some(""), Some("none"))
        );

        // Tomorrow morning's meeting at night: the bar says nothing until
        // it is within the window, the panel still lists it.
        let tomorrow = meeting(
            "Standup",
            "2026-11-18T08:00:00Z",
            "2026-11-18T08:15:00Z",
            None,
        );
        let night = ts("2026-11-17T23:55:00Z");
        let v = bar_json(
            std::slice::from_ref(&tomorrow),
            night,
            &zone,
            Clock::H24,
            DateFormat::Named,
            Some(120),
        );
        assert_eq!(
            (v["text"].as_str(), v["class"].as_str()),
            (Some(""), Some("none"))
        );
        assert_eq!(v["meetings"][0]["title"], "Standup");
        assert_eq!(v["tooltip"], "09:00–09:15 Standup");
        let v = bar_json(
            std::slice::from_ref(&tomorrow),
            night,
            &zone,
            Clock::H24,
            DateFormat::Named,
            None,
        );
        assert_eq!(v["text"], "in 8 h 5 min · Standup");
        // Two hours ahead is out, a minute less is in.
        let v = bar_json(
            std::slice::from_ref(&soon),
            ts("2026-11-17T13:10:00Z"),
            &zone,
            Clock::H24,
            DateFormat::Named,
            Some(120),
        );
        assert_eq!(v["text"], "");
        let v = bar_json(
            &[soon],
            ts("2026-11-17T13:11:00Z"),
            &zone,
            Clock::H24,
            DateFormat::Named,
            Some(120),
        );
        assert_eq!(v["text"], "in 1 h 59 min · Sync");
        // A whole hour, less than a minute, and a day or more ahead.
        for (now, text) in [
            ("2026-11-18T07:00:00Z", "in 1 h · Standup"),
            ("2026-11-18T07:59:40Z", "in 1 min · Standup"),
            ("2026-11-17T08:00:01Z", "in 23 h 59 min · Standup"),
            ("2026-11-17T08:00:00Z", "Wed 09:00 · Standup"),
        ] {
            let m = std::slice::from_ref(&tomorrow);
            let v = bar_json(m, ts(now), &zone, Clock::H24, DateFormat::Named, None);
            assert_eq!(v["text"], text);
        }
        // One on now always shows, whatever the window.
        let v = bar_json(
            &[on_again()],
            now,
            &zone,
            Clock::H24,
            DateFormat::Named,
            Some(30),
        );
        assert_eq!(v["class"], "now");
    }

    fn on_again() -> Meeting {
        meeting(
            "Review",
            "2026-11-17T14:30:00Z",
            "2026-11-17T15:30:00Z",
            None,
        )
    }

    #[test]
    fn a_reminder_fires_once_and_not_long_after() {
        let at = ts("2026-11-17T14:50:00Z");
        assert!(fires(
            at,
            ts("2026-11-17T14:49:30Z"),
            ts("2026-11-17T14:50:00Z")
        ));
        assert!(
            !fires(at, ts("2026-11-17T14:50:00Z"), ts("2026-11-17T14:50:30Z")),
            "once"
        );
        assert!(
            !fires(at, ts("2026-11-17T14:00:00Z"), ts("2026-11-17T15:30:00Z")),
            "too late"
        );
        assert!(
            !fires(at, ts("2026-11-17T14:40:00Z"), ts("2026-11-17T14:45:00Z")),
            "not yet"
        );
    }

    #[test]
    fn free_time_and_states_are_no_meetings() {
        assert!(is_meeting(&json!({"summary": "Sync"})));
        assert!(!is_meeting(&json!({"transparency": "transparent"})));
        assert!(!is_meeting(&json!({"eventType": "outOfOffice"})));
        assert!(!is_meeting(&json!({"eventType": "workingLocation"})));
        assert!(is_meeting(
            &json!({"eventType": "default", "transparency": "opaque"})
        ));
    }

    #[test]
    fn reminders_are_the_events_own_or_the_calendars_popups() {
        let start = ts("2026-11-17T15:00:00Z");
        let defaults =
            json!([{"method": "popup", "minutes": 10}, {"method": "email", "minutes": 60}]);
        assert_eq!(
            reminders(
                &json!({"reminders": {"useDefault": true}}),
                &defaults,
                start
            ),
            vec![ts("2026-11-17T14:50:00Z")]
        );
        let own = json!({"reminders": {"useDefault": false, "overrides": [
            {"method": "popup", "minutes": 0}, {"method": "popup", "minutes": 30}]}});
        assert_eq!(
            reminders(&own, &defaults, start),
            vec![ts("2026-11-17T14:30:00Z"), start]
        );
        let none = json!({"reminders": {"useDefault": false}});
        assert!(reminders(&none, &defaults, start).is_empty());
    }

    #[test]
    fn the_settings_decide_what_pops_up() {
        let start = ts("2026-11-21T19:00:00Z");
        let raw = serde_json::json!({"reminders": {"useDefault": false, "overrides": [
            {"method": "popup", "minutes": 10}, {"method": "popup", "minutes": 1}
        ]}});
        let all = Alerts {
            reminders: true,
            meeting_before: Some(1),
        };
        assert_eq!(
            plan(&raw, &Value::Null, start, true, all),
            vec![
                (ts("2026-11-21T18:50:00Z"), Pops::Reminder),
                (ts("2026-11-21T18:59:00Z"), Pops::Meeting),
            ],
            "the meeting alert takes the reminder's moment"
        );
        assert_eq!(
            plan(&raw, &Value::Null, start, false, all).len(),
            2,
            "no call: reminders only"
        );
        let quiet = Alerts {
            reminders: false,
            meeting_before: Some(0),
        };
        assert_eq!(
            plan(&raw, &Value::Null, start, true, quiet),
            vec![(start, Pops::Meeting)]
        );
        let none = Alerts {
            reminders: false,
            meeting_before: None,
        };
        assert!(plan(&raw, &Value::Null, start, true, none).is_empty());
    }
}
