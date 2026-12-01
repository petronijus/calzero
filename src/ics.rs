//! Events as an iCalendar file (RFC 5545), for "export": one `VEVENT` per
//! event from the JSON Google sent.
//!
//! A timed event keeps its zone (`DTSTART;TZID=Europe/Prague:…`, the
//! wall-clock time Google gives with its `timeZone`); an event with only
//! an offset is written in UTC. An all-day event is a `VALUE=DATE` with
//! Google's exclusive end, which is also iCalendar's. A series keeps its
//! `RRULE`/`EXDATE`/`RDATE` lines. Guests and the organiser are kept,
//! the video call goes into the description. No `VTIMEZONE` is written:
//! the zones are IANA names, which every calendar program knows.

use jiff::Timestamp;
use serde_json::Value;

/// The file for `events` (Google's JSON), stamped `now`.
pub fn calendar(events: &[Value], now: Timestamp) -> String {
    let mut out = String::new();
    line(&mut out, "BEGIN:VCALENDAR");
    line(&mut out, "VERSION:2.0");
    line(&mut out, "PRODID:-//calzero//calendar export//EN");
    line(&mut out, "CALSCALE:GREGORIAN");
    for e in events {
        event(&mut out, e, now);
    }
    line(&mut out, "END:VCALENDAR");
    out
}

fn event(out: &mut String, e: &Value, now: Timestamp) {
    let text = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or_default();
    line(out, "BEGIN:VEVENT");
    let uid = match text("iCalUID") {
        "" => format!("{}@calzero", text("id")),
        u => u.to_owned(),
    };
    line(out, &format!("UID:{}", escape(&uid)));
    line(out, &format!("DTSTAMP:{}", utc(now)));
    for (key, name) in [
        ("start", "DTSTART"),
        ("end", "DTEND"),
        // A changed occurrence of a series: which one it replaces, so an
        // import does not take it for the whole series.
        ("originalStartTime", "RECURRENCE-ID"),
    ] {
        if let Some(prop) = e.get(key).and_then(|t| time_prop(name, t)) {
            line(out, &prop);
        }
    }
    if let Some(rules) = e.get("recurrence").and_then(Value::as_array) {
        for r in rules.iter().filter_map(Value::as_str) {
            line(out, r);
        }
    }
    let summary = text("summary");
    if !summary.is_empty() {
        line(out, &format!("SUMMARY:{}", escape(summary)));
    }
    let location = text("location");
    if !location.is_empty() {
        line(out, &format!("LOCATION:{}", escape(location)));
    }
    let mut description = crate::view::description::to_text(text("description"));
    if let Some(call) = e.get("hangoutLink").and_then(Value::as_str) {
        if !description.is_empty() {
            description.push_str("\n\n");
        }
        description.push_str(&format!("Video call: {call}"));
    }
    if !description.is_empty() {
        line(out, &format!("DESCRIPTION:{}", escape(&description)));
    }
    if let Some(org) = e
        .get("organizer")
        .and_then(|o| o.get("email"))
        .and_then(Value::as_str)
    {
        line(out, &format!("ORGANIZER:mailto:{org}"));
    }
    if let Some(guests) = e.get("attendees").and_then(Value::as_array) {
        for g in guests {
            let Some(email) = g.get("email").and_then(Value::as_str) else {
                continue;
            };
            let status = match g.get("responseStatus").and_then(Value::as_str) {
                Some("accepted") => "ACCEPTED",
                Some("declined") => "DECLINED",
                Some("tentative") => "TENTATIVE",
                _ => "NEEDS-ACTION",
            };
            let role = if g.get("optional").and_then(Value::as_bool) == Some(true) {
                "OPT-PARTICIPANT"
            } else {
                "REQ-PARTICIPANT"
            };
            let name = g
                .get("displayName")
                .and_then(Value::as_str)
                .map(|n| {
                    let n: String = n.chars().filter(|c| !c.is_control()).collect();
                    format!(";CN=\"{}\"", n.replace('"', "'"))
                })
                .unwrap_or_default();
            line(
                out,
                &format!("ATTENDEE;ROLE={role};PARTSTAT={status}{name}:mailto:{email}"),
            );
        }
    }
    if text("status") == "tentative" {
        line(out, "STATUS:TENTATIVE");
    }
    if text("transparency") == "transparent" {
        line(out, "TRANSP:TRANSPARENT");
    }
    line(out, "END:VEVENT");
}

/// `name` for one of Google's times: a date, a wall-clock time with its
/// zone, or an instant in UTC.
fn time_prop(name: &str, t: &Value) -> Option<String> {
    if let Some(d) = t.get("date").and_then(Value::as_str) {
        return Some(format!("{name};VALUE=DATE:{}", d.replace('-', "")));
    }
    let dt = t.get("dateTime").and_then(Value::as_str)?;
    let zone = t.get("timeZone").and_then(Value::as_str);
    match (zone, dt.parse::<Timestamp>()) {
        (Some(zone), Ok(instant)) => match jiff::tz::TimeZone::get(zone) {
            Ok(z) => Some(format!(
                "{name};TZID={zone}:{}",
                instant.to_zoned(z).datetime().strftime("%Y%m%dT%H%M%S")
            )),
            Err(_) => Some(format!("{name}:{}", utc(instant))),
        },
        (None, Ok(instant)) => Some(format!("{name}:{}", utc(instant))),
        // A wall-clock time with a zone and no offset.
        (Some(zone), Err(_)) => {
            let wall: String = dt.chars().filter(char::is_ascii_digit).collect();
            (wall.len() >= 14)
                .then(|| format!("{name};TZID={zone}:{}T{}", &wall[..8], &wall[8..14]))
        }
        (None, Err(_)) => None,
    }
}

fn utc(t: Timestamp) -> String {
    t.strftime("%Y%m%dT%H%M%SZ").to_string()
}

/// Text escaped as RFC 5545 §3.3.11 asks.
fn escape(s: &str) -> String {
    let s: String = s
        .replace("\r\n", "\n")
        .chars()
        .filter(|c| *c == '\n' || !c.is_control())
        .collect();
    s.replace('\\', "\\\\")
        .replace(';', "\\;")
        .replace(',', "\\,")
        .replace('\n', "\\n")
}

/// One content line, folded at 75 octets (never inside a character),
/// ended with CRLF.
fn line(out: &mut String, content: &str) {
    let mut width = 0;
    for c in content.chars() {
        let n = c.len_utf8();
        if width + n > 75 {
            out.push_str("\r\n ");
            width = 1;
        }
        out.push(c);
        width += n;
    }
    out.push_str("\r\n");
}

/// A file name for an export of `title`: its letters and digits, safe on
/// any file system.
pub fn file_name(title: &str) -> String {
    let base: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let base: String = base.chars().take(60).collect();
    if base.is_empty() {
        "events.ics".into()
    } else {
        format!("{base}.ics")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn now() -> Timestamp {
        "2026-11-17T14:00:00Z".parse().unwrap()
    }

    #[test]
    fn a_timed_meeting_keeps_its_zone_guests_and_call() {
        let e = json!({
            "id": "abc", "iCalUID": "abc@google.com", "summary": "Sync, weekly; planning",
            "start": {"dateTime": "2026-11-18T09:00:00+01:00", "timeZone": "Europe/Prague"},
            "end": {"dateTime": "2026-11-18T09:30:00+01:00", "timeZone": "Europe/Prague"},
            "recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=WE"],
            "description": "Line one\nLine two",
            "hangoutLink": "https://meet.google.com/abc",
            "organizer": {"email": "me@x.cz"},
            "attendees": [
                {"email": "me@x.cz", "responseStatus": "accepted"},
                {"email": "a@x.cz", "displayName": "Anna \"A\"", "optional": true},
            ],
        });
        let ics = calendar(&[e], now()).replace("\r\n ", "");
        assert!(ics.starts_with("BEGIN:VCALENDAR\r\nVERSION:2.0\r\n"));
        assert!(ics.contains("UID:abc@google.com\r\n"));
        assert!(ics.contains("DTSTAMP:20261117T140000Z\r\n"));
        assert!(ics.contains("DTSTART;TZID=Europe/Prague:20261118T090000\r\n"));
        assert!(ics.contains("DTEND;TZID=Europe/Prague:20261118T093000\r\n"));
        assert!(ics.contains("RRULE:FREQ=WEEKLY;BYDAY=WE\r\n"));
        assert!(ics.contains("SUMMARY:Sync\\, weekly\\; planning\r\n"));
        assert!(ics.contains(
            "DESCRIPTION:Line one\\nLine two\\n\\nVideo call: https://meet.google.com/abc"
        ));
        assert!(ics.contains("ORGANIZER:mailto:me@x.cz\r\n"));
        assert!(ics.contains(
            "ATTENDEE;ROLE=OPT-PARTICIPANT;PARTSTAT=NEEDS-ACTION;CN=\"Anna 'A'\":mailto:a@x.cz"
        ));
        assert!(ics.ends_with("END:VEVENT\r\nEND:VCALENDAR\r\n"));
    }

    #[test]
    fn all_day_and_offset_only_events() {
        let all_day = json!({"id": "d", "summary": "Holiday",
            "start": {"date": "2026-12-24"}, "end": {"date": "2026-12-27"}});
        let offset = json!({"id": "o", "summary": "Call",
            "start": {"dateTime": "2026-11-18T09:00:00+01:00"},
            "end": {"dateTime": "2026-11-18T10:00:00+01:00"}});
        let ics = calendar(&[all_day, offset], now());
        assert!(ics.contains("UID:d@calzero\r\n"));
        assert!(ics.contains("DTSTART;VALUE=DATE:20261224\r\nDTEND;VALUE=DATE:20261227\r\n"));
        assert!(ics.contains("DTSTART:20261118T080000Z\r\nDTEND:20261118T090000Z\r\n"));
    }

    #[test]
    fn long_lines_fold_without_splitting_a_character() {
        let e = json!({"id": "l", "summary": "č".repeat(60),
            "start": {"date": "2026-12-24"}, "end": {"date": "2026-12-25"}});
        let ics = calendar(&[e], now());
        for l in ics.split("\r\n") {
            assert!(l.len() <= 75, "{l}");
        }
        let unfolded = ics.replace("\r\n ", "");
        assert!(unfolded.contains(&format!("SUMMARY:{}", "č".repeat(60))));
    }

    #[test]
    fn file_names_are_safe() {
        assert_eq!(file_name("Sync / planning: Q4?"), "Sync planning Q4.ics");
        assert_eq!(file_name("   "), "events.ics");
    }

    #[test]
    fn a_changed_occurrence_names_the_one_it_replaces() {
        let e = json!({"id": "s_20261118T080000Z", "iCalUID": "s@google.com",
            "recurringEventId": "s", "summary": "Sync\r\nmoved\u{7}",
            "originalStartTime": {"dateTime": "2026-11-18T09:00:00+01:00", "timeZone": "Europe/Prague"},
            "start": {"dateTime": "2026-11-18T11:00:00+01:00", "timeZone": "Europe/Prague"},
            "end": {"dateTime": "2026-11-18T12:00:00+01:00", "timeZone": "Europe/Prague"}});
        let ics = calendar(&[e], now());
        assert!(ics.contains("UID:s@google.com\r\n"));
        assert!(ics.contains("RECURRENCE-ID;TZID=Europe/Prague:20261118T090000\r\n"));
        assert!(ics.contains("DTSTART;TZID=Europe/Prague:20261118T110000\r\n"));
        assert!(ics.contains("SUMMARY:Sync\\nmoved\r\n"), "{ics}");
    }
}
