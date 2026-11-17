//! People, for guests: whom a typed text may mean (the guest field's
//! suggestions), when people are busy, and the times a group of them is
//! free (Meet with).
//!
//! Suggestions come from several sources: people the user's events
//! already had as guests ([`Source::Recent`], from the local store, so
//! they show as the user types), the account's contacts, its "other
//! contacts" (everyone it has e-mailed) and a Workspace account's
//! directory (from the People API, a moment later). [`Suggestions`] merges
//! them by address and ranks them: a name or address that starts with the
//! text before one that merely contains it, then the people met most
//! often and most lately, then the source.

use std::collections::HashMap;

use jiff::{Span, Timestamp, Zoned, civil, tz::TimeZone};
use serde_json::Value;

/// Where a suggestion came from, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    /// A guest of the user's own events.
    Recent,
    /// The account's contacts.
    Contacts,
    /// The organisation's directory (Workspace accounts).
    Directory,
    /// Everyone the account has e-mailed.
    OtherContacts,
}

impl Source {
    /// The People API sources, searched for each typed text.
    pub const REMOTE: [Source; 3] = [Source::Contacts, Source::Directory, Source::OtherContacts];
}

/// One person a source knows, by one of their addresses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub email: String,
    pub name: Option<String>,
    pub source: Source,
    /// How often they were a guest of the user's events ([`Source::Recent`]).
    pub met: u32,
    /// When they last were.
    pub last_met: Option<Timestamp>,
}

impl Found {
    pub fn new(email: &str, name: Option<&str>, source: Source) -> Self {
        Self {
            email: email.trim().to_owned(),
            name: name
                .map(str::trim)
                .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(email.trim()))
                .map(str::to_owned),
            source,
            met: 0,
            last_met: None,
        }
    }

    /// `Name <address>`, or the address.
    pub fn label(&self) -> String {
        match &self.name {
            Some(n) => format!("{n} <{}>", self.email),
            None => self.email.clone(),
        }
    }
}

/// The people in a People API answer: `results[].person` (contacts and
/// other contacts) or `people[]` (the directory), one entry per address.
/// A person without an address cannot be invited and is left out.
pub fn found_in(body: &Value, source: Source) -> Vec<Found> {
    let people: Vec<&Value> = match body.get("results").and_then(Value::as_array) {
        Some(results) => results.iter().filter_map(|r| r.get("person")).collect(),
        None => body
            .get("people")
            .and_then(Value::as_array)
            .map(|p| p.iter().collect())
            .unwrap_or_default(),
    };
    let mut out = Vec::new();
    for person in people {
        let name = person
            .get("names")
            .and_then(Value::as_array)
            .and_then(|n| n.first())
            .and_then(|n| n.get("displayName"))
            .and_then(Value::as_str);
        let Some(addresses) = person.get("emailAddresses").and_then(Value::as_array) else {
            continue;
        };
        for a in addresses {
            if let Some(email) = a.get("value").and_then(Value::as_str)
                && is_email(email)
            {
                out.push(Found::new(email, name, source));
            }
        }
    }
    out
}

/// Who someone is, as a People source knows them: for the avatars and
/// names of an event's guests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Person {
    pub email: String,
    pub name: Option<String>,
    /// Their own photo's address (Google's generic silhouette is left
    /// out); [`crate::avatars::fetch`] checks it before fetching.
    pub photo: Option<String>,
}

/// The person of a People answer whose addresses include `email`
/// exactly (case aside); `None` when nobody's do. Contacts answer with
/// `results[].person`, the directory with `people[]`.
pub fn identity_in(body: &Value, email: &str) -> Option<Person> {
    let people: Vec<&Value> = match body.get("results").and_then(Value::as_array) {
        Some(results) => results.iter().filter_map(|r| r.get("person")).collect(),
        None => body
            .get("people")
            .and_then(Value::as_array)
            .map(|p| p.iter().collect())
            .unwrap_or_default(),
    };
    let person = people.into_iter().find(|p| {
        p.get("emailAddresses")
            .and_then(Value::as_array)
            .is_some_and(|a| {
                a.iter()
                    .filter_map(|e| e.get("value").and_then(Value::as_str))
                    .any(|v| v.trim().eq_ignore_ascii_case(email.trim()))
            })
    })?;
    let name = person
        .get("names")
        .and_then(Value::as_array)
        .and_then(|n| n.first())
        .and_then(|n| n.get("displayName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|n| !n.is_empty() && !n.eq_ignore_ascii_case(email.trim()))
        .map(str::to_owned);
    let photo = person
        .get("photos")
        .and_then(Value::as_array)
        .and_then(|p| {
            p.iter()
                .find(|x| x.get("default").and_then(Value::as_bool) != Some(true))
        })
        .and_then(|x| x.get("url"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    Some(Person {
        email: email.trim().to_ascii_lowercase(),
        name,
        photo,
    })
}

/// Whether `text` looks like one e-mail address.
pub fn is_email(text: &str) -> bool {
    let text = text.trim();
    text.split_once('@').is_some_and(|(user, host)| {
        !user.is_empty()
            && host.contains('.')
            && !host.starts_with('.')
            && !host.ends_with('.')
            && !text.contains(char::is_whitespace)
            && !host.contains('@')
    })
}

/// The suggestions for one typed text, merged from every source that has
/// answered so far.
#[derive(Debug, Clone, Default)]
pub struct Suggestions {
    pub query: String,
    by_email: HashMap<String, Found>,
}

impl Suggestions {
    pub fn new(query: &str) -> Self {
        Self {
            query: query.trim().to_owned(),
            by_email: HashMap::new(),
        }
    }

    /// Adds what a source found. An address already known keeps the best
    /// source, the name from whichever source has one, and its meetings.
    pub fn add(&mut self, found: impl IntoIterator<Item = Found>) {
        for f in found {
            if !matches(&f, &self.query) {
                continue;
            }
            let key = f.email.to_lowercase();
            match self.by_email.get_mut(&key) {
                Some(have) => {
                    if f.source < have.source {
                        have.source = f.source;
                    }
                    if have.name.is_none() {
                        have.name = f.name;
                    }
                    have.met = have.met.max(f.met);
                    have.last_met = have.last_met.max(f.last_met);
                }
                None => {
                    self.by_email.insert(key, f);
                }
            }
        }
    }

    /// The best `limit`, without `except` (the event's guests already).
    pub fn ranked(&self, except: &[String], limit: usize) -> Vec<Found> {
        let q = self.query.to_lowercase();
        let mut list: Vec<&Found> = self
            .by_email
            .values()
            .filter(|f| !except.iter().any(|e| e.eq_ignore_ascii_case(&f.email)))
            .collect();
        list.sort_by(|a, b| {
            let starts = |f: &Found| !starts_with_word(f, &q);
            starts(a)
                .cmp(&starts(b))
                .then(b.met.cmp(&a.met))
                .then(b.last_met.cmp(&a.last_met))
                .then(a.source.cmp(&b.source))
                .then(a.email.cmp(&b.email))
        });
        list.into_iter().take(limit).cloned().collect()
    }
}

/// Whether every word of `query` is in the person's name or address.
fn matches(f: &Found, query: &str) -> bool {
    let hay = format!(
        "{} {}",
        f.name.as_deref().unwrap_or_default().to_lowercase(),
        f.email.to_lowercase()
    );
    query
        .to_lowercase()
        .split_whitespace()
        .all(|w| hay.contains(w))
}

/// Whether a word of the name, or the address, starts with `q`.
fn starts_with_word(f: &Found, q: &str) -> bool {
    let q = q.split_whitespace().next().unwrap_or_default();
    f.email.to_lowercase().starts_with(q)
        || f.name.as_deref().is_some_and(|n| {
            n.to_lowercase()
                .split(|c: char| !c.is_alphanumeric())
                .any(|w| w.starts_with(q))
        })
}

/// One calendar's busy times, as `freeBusy` answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Busy {
    pub email: String,
    pub busy: Vec<(Timestamp, Timestamp)>,
    /// Google told about this calendar; `false`: not shared with the
    /// account, or no such calendar, so its free times mean nothing.
    pub known: bool,
}

/// One calendar's entry of a `freeBusy` answer.
pub fn busy_of(email: &str, calendar: &Value) -> Busy {
    let known = calendar
        .get("errors")
        .and_then(Value::as_array)
        .is_none_or(Vec::is_empty);
    let busy = calendar
        .get("busy")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|b| {
                    let start = b.get("start")?.as_str()?.parse::<Timestamp>().ok()?;
                    let end = b.get("end")?.as_str()?.parse::<Timestamp>().ok()?;
                    (start < end).then_some((start, end))
                })
                .collect()
        })
        .unwrap_or_default();
    Busy {
        email: email.to_owned(),
        busy,
        known,
    }
}

/// A time to meet, for [`suggest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub start: Timestamp,
    pub end: Timestamp,
    /// Who is busy then (empty: everyone is free).
    pub busy: Vec<String>,
    /// Whose calendar Google would not tell about.
    pub unknown: Vec<String>,
}

/// What [`suggest`] looks for.
#[derive(Debug, Clone)]
pub struct Want {
    /// The first moment a slot may start (now, rounded up to `step`).
    pub from: Timestamp,
    /// The first day not searched.
    pub until: civil::Date,
    pub minutes: i64,
    /// Working hours on the wall clock of `zone`, as minutes of the day.
    pub day_start: i64,
    pub day_end: i64,
    /// Starts fall on multiples of this many minutes.
    pub step: i64,
    pub zone: TimeZone,
    /// Days of the week that are searched (Monday = index 0).
    pub weekdays: [bool; 7],
}

/// Times in working hours when everyone in `busy` is free, earliest
/// first, at most `limit`; when there are fewer, the times with the fewest
/// people busy follow. Slots of one day do not overlap each other.
pub fn suggest(busy: &[Busy], want: &Want, limit: usize) -> Vec<Slot> {
    let mut free = Vec::new();
    let mut partly = Vec::new();
    let unknown: Vec<String> = busy
        .iter()
        .filter(|b| !b.known)
        .map(|b| b.email.clone())
        .collect();
    let step = want.step.max(5);
    let mut day = want.from.to_zoned(want.zone.clone()).date();
    while day < want.until && free.len() < limit {
        let weekday = day.weekday().to_monday_zero_offset() as usize;
        if want.weekdays[weekday] {
            let mut minute = want.day_start.div_euclid(step) * step;
            if minute < want.day_start {
                minute += step;
            }
            let mut taken_until: Option<Timestamp> = None;
            while minute + want.minutes <= want.day_end {
                let Some(start) = at(day, minute, &want.zone) else {
                    minute += step;
                    continue;
                };
                let Some(end) = start.checked_add(Span::new().minutes(want.minutes)).ok() else {
                    break;
                };
                minute += step;
                if start < want.from || taken_until.is_some_and(|t| start < t) {
                    continue;
                }
                let who: Vec<String> = busy
                    .iter()
                    .filter(|b| b.known && b.busy.iter().any(|(s, e)| *s < end && start < *e))
                    .map(|b| b.email.clone())
                    .collect();
                let slot = Slot {
                    start,
                    end,
                    busy: who,
                    unknown: unknown.clone(),
                };
                if slot.busy.is_empty() {
                    taken_until = Some(end);
                    free.push(slot);
                    if free.len() >= limit {
                        break;
                    }
                } else {
                    partly.push(slot);
                }
            }
        }
        let Some(next) = day.tomorrow().ok() else {
            break;
        };
        day = next;
    }
    if free.len() < limit {
        partly.sort_by(|a, b| a.busy.len().cmp(&b.busy.len()).then(a.start.cmp(&b.start)));
        let mut kept: Vec<Slot> = Vec::new();
        for s in partly {
            if free.len() + kept.len() >= limit {
                break;
            }
            if !kept
                .iter()
                .chain(&free)
                .any(|k| k.start < s.end && s.start < k.end)
            {
                kept.push(s);
            }
        }
        free.extend(kept);
    }
    free
}

/// The parts of `spans` on `day` in `zone`, as minutes past midnight on
/// the wall clock (`0..=1440`), with each span's index; a span over
/// midnight is cut there.
pub fn on_day(
    spans: &[(Timestamp, Timestamp)],
    day: civil::Date,
    zone: &TimeZone,
) -> Vec<(i64, i64, usize)> {
    let Ok(start) = day.to_zoned(zone.clone()) else {
        return Vec::new();
    };
    let Ok(end) = day
        .tomorrow()
        .ok()
        .and_then(|d| d.to_zoned(zone.clone()).ok())
        .ok_or(())
    else {
        return Vec::new();
    };
    let (from, to) = (start.timestamp(), end.timestamp());
    let minute = |t: Timestamp| -> i64 {
        if t <= from {
            0
        } else if t >= to {
            24 * 60
        } else {
            let z = t.to_zoned(zone.clone());
            i64::from(z.hour()) * 60 + i64::from(z.minute())
        }
    };
    spans
        .iter()
        .enumerate()
        .filter(|(_, (s, e))| *s < to && from < *e)
        .map(|(i, (s, e))| (minute(*s), minute(*e), i))
        .filter(|(s, e, _)| s < e)
        .collect()
}

/// The instant of `minute` past midnight of `day` on the wall clock of
/// `zone`; `None` for a time a DST change skips.
fn at(day: civil::Date, minute: i64, zone: &TimeZone) -> Option<Timestamp> {
    let time = civil::Time::new((minute / 60) as i8, (minute % 60) as i8, 0, 0).ok()?;
    let wall = day.to_datetime(time);
    let z: Zoned = wall.to_zoned(zone.clone()).ok()?;
    // A skipped wall time resolves to a later one: not a slot.
    (z.datetime() == wall).then(|| z.timestamp())
}

#[cfg(test)]
mod identity_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_person_with_that_exact_address_and_their_own_photo() {
        let body = json!({"results": [
            {"person": {"emailAddresses": [{"value": "patrick@x.com"}], "names": [{"displayName": "Patrick"}]}},
            {"person": {
                "emailAddresses": [{"value": "Pat@X.com"}],
                "names": [{"displayName": "Pat Smith"}],
                "photos": [{"url": "https://lh3.googleusercontent.com/a/p=s100"}]
            }},
        ]});
        let p = identity_in(&body, "pat@x.com").unwrap();
        assert_eq!(p.name.as_deref(), Some("Pat Smith"));
        assert_eq!(
            p.photo.as_deref(),
            Some("https://lh3.googleusercontent.com/a/p=s100")
        );
        // Google's silhouette is no photo of theirs.
        let silhouette = json!({"results": [{"person": {
            "emailAddresses": [{"value": "a@x.com"}],
            "photos": [{"url": "https://lh3.googleusercontent.com/d", "default": true}]
        }}]});
        assert_eq!(identity_in(&silhouette, "a@x.com").unwrap().photo, None);
        assert_eq!(identity_in(&body, "nobody@x.com"), None);
        // The directory's answer has its people at the top.
        let directory = json!({"people": [{
            "emailAddresses": [{"value": "felix@x.com"}],
            "names": [{"displayName": "Felix"}]
        }]});
        assert_eq!(
            identity_in(&directory, "felix@x.com")
                .and_then(|p| p.name)
                .as_deref(),
            Some("Felix")
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    fn recent(email: &str, name: Option<&str>, met: u32) -> Found {
        Found {
            met,
            ..Found::new(email, name, Source::Recent)
        }
    }

    #[test]
    fn addresses_are_checked_loosely_but_not_blindly() {
        assert!(is_email("a@b.cz"));
        assert!(is_email(" alice.smith+x@corp.example "));
        assert!(!is_email("alice"));
        assert!(!is_email("a@b"));
        assert!(!is_email("a b@c.cz"));
        assert!(!is_email("@c.cz"));
        assert!(!is_email("a@.cz"));
    }

    #[test]
    fn a_person_without_an_address_is_left_out() {
        let found = found_in(
            &json!({"people": [{"names": [{"displayName": "X"}]}]}),
            Source::Directory,
        );
        assert!(found.is_empty());
    }

    #[test]
    fn sources_merge_by_address_and_keep_the_best() {
        let mut s = Suggestions::new("ali");
        s.add([Found::new(
            "Alice@Corp.example",
            None,
            Source::OtherContacts,
        )]);
        s.add([recent("alice@corp.example", None, 3)]);
        s.add([Found::new(
            "alice@corp.example",
            Some("Alice Smith"),
            Source::Directory,
        )]);
        let list = s.ranked(&[], 10);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].source, Source::Recent);
        assert_eq!(list[0].name.as_deref(), Some("Alice Smith"));
        assert_eq!(list[0].met, 3);
    }

    #[test]
    fn a_start_beats_a_match_inside_then_meetings_count() {
        let mut s = Suggestions::new("an");
        s.add([
            recent("joanna@x.cz", None, 9),
            recent("anna@x.cz", None, 1),
            recent("andrew@x.cz", None, 4),
            recent("bob@x.cz", Some("Bob Anders"), 2),
            recent("carl@x.cz", None, 50),
        ]);
        let order: Vec<String> = s.ranked(&[], 10).into_iter().map(|f| f.email).collect();
        assert_eq!(
            order,
            ["andrew@x.cz", "bob@x.cz", "anna@x.cz", "joanna@x.cz"]
        );
    }

    #[test]
    fn guests_already_invited_are_not_suggested() {
        let mut s = Suggestions::new("a");
        s.add([recent("anna@x.cz", None, 1), recent("adam@x.cz", None, 1)]);
        let list = s.ranked(&["ANNA@x.cz".into()], 10);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].email, "adam@x.cz");
    }

    #[test]
    fn every_word_must_match() {
        let mut s = Suggestions::new("ali smi");
        s.add([
            Found::new("a@x.cz", Some("Alice Smith"), Source::Contacts),
            Found::new("b@x.cz", Some("Alice Jones"), Source::Contacts),
        ]);
        assert_eq!(s.ranked(&[], 10).len(), 1);
    }

    fn want(from: &str, until: civil::Date) -> Want {
        Want {
            from: ts(from),
            until,
            minutes: 30,
            day_start: 9 * 60,
            day_end: 12 * 60,
            step: 30,
            zone: TimeZone::get("Europe/Prague").unwrap(),
            weekdays: [true, true, true, true, true, false, false],
        }
    }

    #[test]
    fn suggestions_are_free_times_in_working_hours() {
        // Tue 2026-11-17, Prague is UTC+1: 9:00 local = 08:00Z.
        let busy = vec![
            Busy {
                email: "a@x.cz".into(),
                busy: vec![(ts("2026-11-17T08:00:00Z"), ts("2026-11-17T09:00:00Z"))],
                known: true,
            },
            Busy {
                email: "b@x.cz".into(),
                busy: vec![(ts("2026-11-17T09:30:00Z"), ts("2026-11-17T10:00:00Z"))],
                known: true,
            },
        ];
        let w = want("2026-11-17T06:00:00Z", civil::date(2026, 11, 18));
        let slots = suggest(&busy, &w, 2);
        let starts: Vec<Timestamp> = slots.iter().map(|s| s.start).collect();
        // 10:00 local is free for both; 10:30 is b's; 11:00 is free.
        assert_eq!(
            starts,
            vec![ts("2026-11-17T09:00:00Z"), ts("2026-11-17T10:00:00Z")]
        );
        assert!(slots.iter().all(|s| s.busy.is_empty()));
    }

    #[test]
    fn with_too_few_free_times_the_least_busy_follow() {
        let all_morning = (ts("2026-11-17T08:00:00Z"), ts("2026-11-17T11:00:00Z"));
        let busy = vec![
            Busy {
                email: "a@x.cz".into(),
                busy: vec![all_morning],
                known: true,
            },
            Busy {
                email: "b@x.cz".into(),
                busy: vec![(ts("2026-11-17T08:00:00Z"), ts("2026-11-17T08:30:00Z"))],
                known: true,
            },
            Busy {
                email: "ghost@x.cz".into(),
                busy: vec![],
                known: false,
            },
        ];
        let w = want("2026-11-17T06:00:00Z", civil::date(2026, 11, 18));
        let slots = suggest(&busy, &w, 3);
        assert_eq!(slots.len(), 3);
        assert!(slots.iter().all(|s| s.busy == vec!["a@x.cz".to_string()]));
        assert!(
            slots
                .iter()
                .all(|s| s.unknown == vec!["ghost@x.cz".to_string()])
        );
        // They do not overlap.
        for (i, a) in slots.iter().enumerate() {
            for b in &slots[i + 1..] {
                assert!(a.end <= b.start || b.end <= a.start);
            }
        }
    }

    #[test]
    fn weekends_and_the_past_are_skipped() {
        // Sat 2026-11-21 11:15 local: the rest of Saturday and Sunday are
        // skipped, Monday 9:00 is first.
        let w = want("2026-11-21T10:15:00Z", civil::date(2026, 11, 24));
        let slots = suggest(&[], &w, 1);
        assert_eq!(slots[0].start, ts("2026-11-23T08:00:00Z"));
        // Monday 10:10 local: the first start is 10:30.
        let w = want("2026-11-23T09:10:00Z", civil::date(2026, 11, 24));
        let slots = suggest(&[], &w, 1);
        assert_eq!(slots[0].start, ts("2026-11-23T09:30:00Z"));
    }

    #[test]
    fn spans_are_cut_at_midnight_on_the_wall_clock() {
        let zone = TimeZone::get("Europe/Prague").unwrap();
        let spans = vec![
            (ts("2026-11-16T22:00:00Z"), ts("2026-11-17T08:30:00Z")),
            (ts("2026-11-17T12:00:00Z"), ts("2026-11-17T12:15:00Z")),
            (ts("2026-11-18T12:00:00Z"), ts("2026-11-18T13:00:00Z")),
        ];
        assert_eq!(
            on_day(&spans, civil::date(2026, 11, 17), &zone),
            vec![(0, 9 * 60 + 30, 0), (13 * 60, 13 * 60 + 15, 1)]
        );
    }

    #[test]
    fn a_time_the_clock_skips_is_no_slot() {
        // Sunday 2027-03-28, Prague: 02:00 CET jumps to 03:00 CEST.
        let mut w = want("2027-03-27T23:00:00Z", civil::date(2027, 3, 29));
        w.weekdays = [true; 7];
        w.day_start = 60;
        w.day_end = 4 * 60;
        let slots = suggest(&[], &w, 10);
        let local: Vec<String> = slots
            .iter()
            .map(|s| {
                s.start
                    .to_zoned(w.zone.clone())
                    .strftime("%H:%M")
                    .to_string()
            })
            .collect();
        // 02:00 and 02:30 do not exist that night.
        assert_eq!(local, ["01:00", "01:30", "03:00", "03:30"]);
    }

    #[test]
    fn spans_over_the_fall_back_hour_keep_the_wall_clock() {
        // Sunday 2026-10-25, Prague: 03:00 CEST falls back to 02:00 CET.
        let zone = TimeZone::get("Europe/Prague").unwrap();
        let spans = vec![(ts("2026-10-24T23:00:00Z"), ts("2026-10-25T02:00:00Z"))];
        assert_eq!(
            on_day(&spans, civil::date(2026, 10, 25), &zone),
            vec![(60, 180, 0)]
        );
    }
}
