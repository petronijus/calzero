//! Out of office: the days away, what Google gets for them, and the
//! invitations they collide with.
//!
//! Google's out of office is an event of its own type on an account's
//! primary calendar, timed (never all day) and busy. While it is there,
//! Google can decline the invitations that arrive for those days; what was
//! there before is declined by calzero, meeting by meeting, as the user
//! chose them.

use jiff::civil::{Date, Time};
use jiff::tz::TimeZone;
use jiff::{Timestamp, Zoned};
use serde_json::{Value, json};

use super::clock::Clock;
use super::create::{self, DraftTime};
use super::dates::DateFormat;
use super::goto;
use super::occurrence::Occurrence;
use super::panel::Details;

/// The longest time away the dialog takes; a year typed wrong is longer.
pub const MAX_DAYS: i32 = 366;

pub const TITLE: &str = "Out of office";
pub const MESSAGE: &str = "I am out of office";

/// The store's setting with [`Texts`].
pub const KEY_TEXTS: &str = "away.texts";

/// What the dialog starts with, as the user set it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Texts {
    pub title: String,
    pub message: String,
}

impl Default for Texts {
    fn default() -> Self {
        Texts {
            title: TITLE.into(),
            message: MESSAGE.into(),
        }
    }
}

impl Texts {
    /// As stored; what does not read is the default.
    pub fn load(setting: Option<&str>) -> Self {
        setting
            .and_then(|s| serde_json::from_str(s).ok())
            .unwrap_or_default()
    }

    pub fn to_setting(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }
}

/// The days away, the last one included; whole ones, unless the first
/// starts or the last ends at a time of day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Days {
    pub first: Date,
    pub last: Date,
    pub from: Option<Time>,
    pub until: Option<Time>,
}

impl Days {
    /// What the two fields say, the second read against the first (`fri`
    /// is the Friday after it); why not, when they cannot be days away.
    pub fn parse(
        from: &str,
        to: &str,
        today: Date,
        dates: DateFormat,
    ) -> Result<Days, &'static str> {
        let (day, from) = timed(from);
        if day.contains(':') {
            return Err("The start is not a day, or a day and a time");
        }
        let first = goto::nearest(day, today, today, dates).ok_or("The first day is not a date")?;
        let (day, until) = timed(to);
        let last = if day.is_empty() {
            first
        } else {
            goto::last_day(day, first, today, dates).ok_or("The last day is not a date")?
        };
        if day.contains(':') {
            return Err("The end is not a day, or a day and a time");
        }
        if first == last
            && let Some(until) = until
            && until <= from.unwrap_or(Time::midnight())
        {
            return Err("The end is before the start");
        }
        // The start of a day is the end of the one before.
        let (last, until) = match until {
            Some(t) if t == Time::midnight() && last > first => {
                (last.yesterday().unwrap_or(last), None)
            }
            until => (last, until),
        };
        if last < first {
            return Err("The last day is before the first");
        }
        if last < today {
            return Err("These days are over");
        }
        if first.until(last).map_or(i32::MAX, |s| s.get_days()) >= MAX_DAYS {
            return Err("That is more than a year");
        }
        Ok(Days {
            first,
            last,
            from: from.filter(|t| *t != Time::midnight()),
            until,
        })
    }

    /// Whole days.
    pub fn whole(first: Date, last: Date) -> Days {
        Days {
            first,
            last,
            from: None,
            until: None,
        }
    }

    /// The days an event takes, whole.
    pub fn of(o: &Occurrence, zone: &TimeZone) -> Days {
        let days = Days::exactly(&o.time, zone);
        Days::whole(days.first, days.last)
    }

    /// The days and hours of an event at `time`.
    pub fn exactly(time: &crate::event::EventTime, zone: &TimeZone) -> Days {
        use crate::event::EventTime;
        match time {
            EventTime::AllDay { start, end } => {
                Days::whole(*start, end.yesterday().unwrap_or(*start).max(*start))
            }
            EventTime::Timed { start, end, .. } => {
                let start = start.to_zoned(zone.clone());
                let first = start.date();
                let hour = |t: Time| Some(t).filter(|t| *t != Time::midnight());
                let until = end.to_zoned(zone.clone()).time();
                // An end at midnight is the day before's.
                let end = end
                    .checked_sub(jiff::SignedDuration::from_nanos(1))
                    .unwrap_or(*end);
                Days {
                    first,
                    last: end.to_zoned(zone.clone()).date().max(first),
                    from: hour(start.time()),
                    until: hour(until),
                }
            }
        }
    }

    pub fn count(&self) -> i32 {
        self.first.until(self.last).map_or(0, |s| s.get_days()) + 1
    }

    /// What the two fields say for them.
    pub fn typed(&self, dates: DateFormat) -> [String; 2] {
        let field = |d: Date, t: Option<Time>| match t {
            Some(t) => format!("{} {}", dates.write(d), t.strftime("%H:%M")),
            None => dates.write(d),
        };
        [field(self.first, self.from), field(self.last, self.until)]
    }

    /// From the start of the first day to the end of the last, in `zone`,
    /// or the hours they say; `None` past the end of the calendar, or when
    /// nothing is left between them (the hour a clock change skips).
    pub fn span(&self, zone: &TimeZone) -> Option<(Zoned, Zoned)> {
        let day = |d: Date| d.to_zoned(zone.clone()).ok()?.start_of_day().ok();
        let at = |d: Date, t: Time| d.to_datetime(t).to_zoned(zone.clone()).ok();
        let start = match self.from {
            Some(t) => at(self.first, t)?,
            None => day(self.first)?,
        };
        let end = match self.until {
            Some(t) => at(self.last, t)?,
            None => day(self.last.tomorrow().ok()?)?,
        };
        (start < end).then_some((start, end))
    }

    /// "Thu 26 Nov – Mon 30 Nov 2026", and the hours.
    pub fn label(&self, clock: Clock, dates: DateFormat) -> String {
        let days = self.label_days(dates);
        let t = |t: Time| clock.time(t.hour(), t.minute());
        match (self.from, self.until) {
            (None, None) => days,
            (Some(a), Some(b)) => format!("{days} · {} – {}", t(a), t(b)),
            (Some(a), None) => format!("{days} · from {}", t(a)),
            (None, Some(b)) => format!("{days} · until {}", t(b)),
        }
    }

    fn label_days(&self, dates: DateFormat) -> String {
        let day = |d: Date| dates.short_year(d);
        if self.first == self.last {
            day(self.first)
        } else if self.first.year() == self.last.year() {
            format!("{} – {}", dates.short(self.first), day(self.last))
        } else {
            format!("{} – {}", day(self.first), day(self.last))
        }
    }
}

/// The two fields' texts, written in `before`, in `now`; what does not read
/// stays as it is.
pub fn rewritten(
    texts: [&str; 2],
    today: Date,
    before: DateFormat,
    now: DateFormat,
) -> [String; 2] {
    let first = goto::nearest(timed(texts[0]).0, today, today, before);
    let write = |text: &str, day: Option<Date>| match (day, timed(text).1) {
        (Some(d), Some(t)) => format!("{} {}", now.write(d), t.strftime("%H:%M")),
        (Some(d), None) => now.write(d),
        (None, _) => text.to_owned(),
    };
    let day = timed(texts[1]).0;
    let last = goto::last_day(day, first.unwrap_or(today), today, before);
    [write(texts[0], first), write(texts[1], last)]
}

/// A field's day and time of day: "fri 13:00". Without a colon there is no
/// time; a time alone has an empty day.
pub fn timed(text: &str) -> (&str, Option<Time>) {
    let text = text.trim();
    let (day, time) = text.rsplit_once(char::is_whitespace).unwrap_or(("", text));
    match super::clock::parse(time).filter(|_| time.contains(':')) {
        Some(t) => (day.trim(), Some(t)),
        None => (text, None),
    }
}

/// The event Google gets, and its time.
pub fn event(
    days: Days,
    zone: &TimeZone,
    title: &str,
    message: &str,
    decline_new: bool,
) -> Option<(Value, DraftTime)> {
    let (start, end) = days.span(zone)?;
    let time = DraftTime::Timed { start, end };
    let title = match title.trim() {
        "" => TITLE,
        t => t,
    };
    let mut body = create::to_google(&time, title);
    body["eventType"] = json!("outOfOffice");
    body["transparency"] = json!("opaque");
    // calzero's reminders of the day itself would be noise.
    body["reminders"] = json!({"useDefault": false, "overrides": []});
    body["outOfOfficeProperties"] = json!({
        "autoDeclineMode": if decline_new {
            "declineOnlyNewConflictingInvitations"
        } else {
            "declineNone"
        },
        "declineMessage": message.trim(),
    });
    Some((body, time))
}

/// What a stored event of those days is to the time away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meets {
    /// A meeting to decline: the account takes part and did not decline;
    /// one of its own only with other guests.
    Invitation,
    /// One that takes none of its time: free, or all day. Kept unless
    /// chosen.
    Notice,
    /// An out of office already there.
    Away,
    /// The account's own, declined already, or not a meeting.
    Nothing,
}

/// What `raw` (a generated instance: its master) is to the time away.
pub fn meets(raw: &Value) -> Meets {
    if raw.get("status").and_then(Value::as_str) == Some("cancelled") {
        return Meets::Nothing;
    }
    if raw.get("eventType").and_then(Value::as_str) == Some("outOfOffice") {
        return Meets::Away;
    }
    let details = Details::of(raw);
    let invited = details
        .guests
        .iter()
        .any(|g| g.is_self && g.response != "declined");
    let own = raw["organizer"]["self"].as_bool() == Some(true);
    let others = details.guests.iter().any(|g| !g.is_self && !g.resource);
    if !invited || (own && !others) {
        return Meets::Nothing;
    }
    let free = raw.get("transparency").and_then(Value::as_str) == Some("transparent");
    if free || raw["start"].get("date").is_some() {
        Meets::Notice
    } else {
        Meets::Invitation
    }
}

/// Whether `o` is over by `now`: nothing to decline.
pub fn is_over(o: &Occurrence, now: Timestamp, zone: &TimeZone) -> bool {
    use crate::event::EventTime;
    match &o.time {
        EventTime::Timed { end, .. } => *end <= now,
        EventTime::AllDay { end, .. } => super::period::start_of_day(*end, zone) <= now,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::EventTime;
    use jiff::civil::date;

    const TODAY: Date = date(2026, 11, 25);

    fn prague() -> TimeZone {
        TimeZone::get("Europe/Prague").expect("a zone")
    }

    #[test]
    fn texts_are_rewritten_one_by_one() {
        let to = |a: &str, b: &str| {
            rewritten([a, b], TODAY, DateFormat::MonthSlash, DateFormat::DaySlash)
        };
        assert_eq!(
            to("12/05/2026", "12/06/2026 13:00"),
            ["05/12/2026", "06/12/2026 13:00"]
        );
        assert_eq!(to("12/05/2026", "soon"), ["05/12/2026", "soon"]);
        assert_eq!(to("", ""), ["", ""]);
    }

    #[test]
    fn days_are_read_and_refused() {
        let d = Days::parse("tomorrow", "30.11.", TODAY, DateFormat::Iso).unwrap();
        assert_eq!(d, Days::whole(date(2026, 11, 26), date(2026, 11, 30)));
        assert_eq!(d.count(), 5);
        assert_eq!(
            d.label(Clock::H24, DateFormat::Iso),
            "Thu 26 Nov – Mon 30 Nov 2026"
        );
        // The last day is read from the first.
        let d = Days::parse("2026-12-20", "fri", TODAY, DateFormat::Iso).unwrap();
        assert_eq!(d.last, date(2026, 12, 25));
        assert_eq!(
            Days::parse("today", "", TODAY, DateFormat::Iso)
                .unwrap()
                .count(),
            1
        );
        // Over New Year, and from today.
        let d = Days::parse("2026-12-20", "5.1.", TODAY, DateFormat::Iso).unwrap();
        assert_eq!(d.last, date(2027, 1, 5));
        let d = Days::parse("yesterday", "today", TODAY, DateFormat::Iso).unwrap();
        assert_eq!(d.last, TODAY);
        for (from, to) in [
            ("x", ""),
            ("today", "x"),
            ("today", "yesterday"),
            ("2026-12-20", "2 days ago"),
            ("2026-12-20", "2026-12-01"),
            ("2026-11-01", "2026-11-02"),
            ("today", "2030-01-01"),
            ("", "today"),
        ] {
            assert!(
                Days::parse(from, to, TODAY, DateFormat::Iso).is_err(),
                "{from} {to}"
            );
        }
    }

    #[test]
    fn an_event_gives_its_days() {
        let mut o = Occurrence::for_test("v");
        o.time = EventTime::AllDay {
            start: date(2026, 11, 26),
            end: date(2026, 12, 1),
        };
        let d = Days::of(&o, &prague());
        assert_eq!((d.first, d.last), (date(2026, 11, 26), date(2026, 11, 30)));
        o.time = EventTime::Timed {
            start: "2026-11-26T08:00:00Z".parse().unwrap(),
            end: "2026-11-26T23:00:00Z".parse().unwrap(),
            start_zone: None,
            end_zone: None,
        };
        let d = Days::of(&o, &prague());
        assert_eq!((d.first, d.last), (date(2026, 11, 26), date(2026, 11, 26)));
    }

    #[test]
    fn hours_are_kept_and_typed_back() {
        let d = Days::parse("tomorrow 13:00", "18:00", TODAY, DateFormat::Iso).unwrap();
        assert_eq!(
            d.label(Clock::H24, DateFormat::Iso),
            "Thu 26 Nov 2026 · 13:00 – 18:00"
        );
        let [from, to] = d.typed(DateFormat::Iso);
        assert_eq!(Days::parse(&from, &to, TODAY, DateFormat::Iso), Ok(d));
        let (body, _) = event(d, &prague(), "", "", true).unwrap();
        assert_eq!(body["start"]["dateTime"], "2026-11-26T13:00:00");
        assert_eq!(body["end"]["dateTime"], "2026-11-26T18:00:00");
        let time = EventTime::Timed {
            start: "2026-11-26T12:00:00Z".parse().unwrap(),
            end: "2026-11-27T23:00:00Z".parse().unwrap(),
            start_zone: None,
            end_zone: None,
        };
        let d = Days::exactly(&time, &prague());
        assert_eq!(d.typed(DateFormat::Iso), ["2026-11-26 13:00", "2026-11-27"]);
        assert!(Days::parse("tomorrow 13:00", "tomorrow 12:00", TODAY, DateFormat::Iso).is_err());
        assert!(
            Days::parse("13:00", "", TODAY, DateFormat::Iso).is_err(),
            "no day"
        );
        assert!(Days::parse("2026-11-26T13:00", "", TODAY, DateFormat::Iso).is_err());
        // Until a day begins: not that day.
        let d = Days::parse(
            "2026-11-30 13:00",
            "2026-12-04 00:00",
            TODAY,
            DateFormat::Iso,
        )
        .unwrap();
        assert_eq!((d.last, d.until), (date(2026, 12, 3), None));
        // An hour the clock skips (2027-03-28 02:00 to 03:00) is none.
        let d = Days::parse("2027-03-28 02:10", "03:10", TODAY, DateFormat::Iso).unwrap();
        assert!(d.span(&prague()).is_none());
    }

    #[test]
    fn the_texts_are_stored_and_read() {
        let t = Texts {
            title: "Away".into(),
            message: String::new(),
        };
        assert_eq!(Texts::load(Some(&t.to_setting())), t);
        assert_eq!(Texts::load(Some("odd")), Texts::default());
        assert_eq!(Texts::load(None).message, MESSAGE);
    }

    #[test]
    fn google_gets_whole_days_on_the_wall_clock() {
        // Over the change to summer time.
        let days = Days::whole(date(2027, 3, 27), date(2027, 3, 28));
        let (body, _) = event(days, &prague(), " ", " Back soon ", true).unwrap();
        assert_eq!(
            body,
            json!({
                "summary": "Out of office",
                "eventType": "outOfOffice",
                "transparency": "opaque",
                "reminders": {"useDefault": false, "overrides": []},
                "start": {"dateTime": "2027-03-27T00:00:00", "timeZone": "Europe/Prague"},
                "end": {"dateTime": "2027-03-29T00:00:00", "timeZone": "Europe/Prague"},
                "outOfOfficeProperties": {
                    "autoDeclineMode": "declineOnlyNewConflictingInvitations",
                    "declineMessage": "Back soon",
                },
            })
        );
        let (body, _) = event(days, &prague(), "Trip", "", false).unwrap();
        assert_eq!(body["summary"], "Trip");
        assert_eq!(
            body["outOfOfficeProperties"]["autoDeclineMode"],
            "declineNone"
        );
    }

    #[test]
    fn only_meetings_not_declined_are_met() {
        let guest = |answer: &str| {
            json!({"organizer": {"email": "b@x"}, "attendees": [
                {"email": "b@x", "organizer": true, "responseStatus": "accepted"},
                {"email": "me@x", "self": true, "responseStatus": answer},
            ]})
        };
        for answer in ["needsAction", "accepted", "tentative"] {
            assert_eq!(meets(&guest(answer)), Meets::Invitation);
        }
        assert_eq!(meets(&guest("declined")), Meets::Nothing);
        let mut free = guest("accepted");
        free["transparency"] = json!("transparent");
        assert_eq!(meets(&free), Meets::Notice);
        let mut all_day = guest("needsAction");
        all_day["start"] = json!({"date": "2026-11-26"});
        assert_eq!(meets(&all_day), Meets::Notice);
        let mut cancelled = guest("accepted");
        cancelled["status"] = json!("cancelled");
        assert_eq!(meets(&cancelled), Meets::Nothing);
        assert_eq!(
            meets(
                &json!({"organizer": {"email": "me@x", "self": true}, "attendees": [
                    {"email": "me@x", "self": true, "organizer": true, "responseStatus": "accepted"},
                    {"email": "b@x", "responseStatus": "accepted"},
                ]})
            ),
            Meets::Invitation,
            "the account's own meeting with a guest"
        );
        assert_eq!(meets(&json!({"summary": "alone"})), Meets::Nothing);
        assert_eq!(meets(&json!({"eventType": "outOfOffice"})), Meets::Away);
    }
}
