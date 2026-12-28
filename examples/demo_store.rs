//! A store of fictional calendars for screenshots and demos: one made-up
//! person (Alex Rivera, a design lead) and the current week of a design
//! studio, plus a few weeks around it for the month view.
//!
//!   just demo                       # fills a throwaway store and opens it
//!   cargo run --example demo_store -- <path/to/calzero.sqlite3>
//!
//! Every name, address and link is invented (`example.com`, `example.org`);
//! no real calendar data is read. The store is written in Google's shapes
//! through the same `apply` a sync uses, so the app draws it like any
//! other. Open it with `CALZERO_DEMO=1` (`src/ui/data.rs`, `demo`): the
//! accounts are then never polled. An existing file is refused, never
//! overwritten.

use std::path::PathBuf;

use calzero::calendar::CalendarEntry;
use calzero::store::Store;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use jiff::{ToSpan, Zoned};
use serde_json::{Value, json};

type BoxError = Box<dyn std::error::Error + Send + Sync>;

const ME: &str = "alex@example.com";
const ZONE: &str = "Europe/Prague";

fn main() {
    let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) else {
        eprintln!("usage: demo_store <path/to/calzero.sqlite3>");
        std::process::exit(2);
    };
    if path.exists() {
        eprintln!("demo_store: {} exists; not overwriting it", path.display());
        std::process::exit(1);
    }
    if let Err(e) = run(&path) {
        eprintln!("demo_store failed: {e}");
        std::process::exit(1);
    }
    println!("demo store: {}", path.display());
}

fn run(path: &std::path::Path) -> Result<(), BoxError> {
    let tz = TimeZone::get(ZONE)?;
    let today = Zoned::now().with_time_zone(tz).date();
    let monday = today - (today.weekday().to_monday_zero_offset() as i64).days();

    let mut store = Store::open(path)?;
    store.add_account(ME)?;
    let entries = [
        calendar(ME, "Alex Rivera", "#4f8ff7", "owner", true),
        calendar(
            "studio@group.example.com",
            "Studio",
            "#3fb984",
            "writer",
            false,
        ),
        calendar(
            "family@group.example.com",
            "Family",
            "#f2a33a",
            "owner",
            false,
        ),
        calendar(
            "holidays@group.example.com",
            "Holidays",
            "#9b7cf2",
            "reader",
            false,
        ),
    ];
    let entries = entries
        .into_iter()
        .map(CalendarEntry::from_google)
        .collect::<Result<Vec<_>, _>>()?;
    let keys = store.replace_calendar_list(ME, &entries)?.keys;
    let pages = [
        mine(monday),
        studio(monday),
        family(monday),
        holidays(monday),
    ];
    for (key, page) in keys.into_iter().zip(pages) {
        let pass = store.begin_sync(key)?;
        store.apply(&pass, page)?;
        store.finish_sync(pass, "demo")?;
    }
    Ok(())
}

fn calendar(id: &str, name: &str, color: &str, role: &str, primary: bool) -> Value {
    json!({
        "id": id, "summary": name, "accessRole": role, "selected": true,
        "primary": primary, "timeZone": ZONE,
        "backgroundColor": color, "foregroundColor": "#000000",
        "conferenceProperties": {"allowedConferenceSolutionTypes": ["hangoutsMeet"]},
    })
}

/// `day` days after Monday at `hh:mm`, as Google writes a timed instant.
fn at(monday: Date, day: i64, hh: i8, mm: i8) -> String {
    let date = monday + day.days();
    format!("{date}T{hh:02}:{mm:02}:00{}", offset(date, hh))
}

/// Prague's offset on that date and hour (winter +01:00, summer +02:00).
fn offset(date: Date, hh: i8) -> String {
    let zoned = date
        .at(hh, 0, 0, 0)
        .in_tz(ZONE)
        .expect("a wall-clock time in Prague");
    let secs = zoned.offset().seconds();
    format!("{:+03}:{:02}", secs / 3600, (secs.abs() % 3600) / 60)
}

struct Guest(&'static str, &'static str, &'static str);

const MAYA: Guest = Guest("maya.chen@example.com", "Maya Chen", "accepted");
const JORDAN: Guest = Guest("jordan.blake@example.com", "Jordan Blake", "accepted");
const PRIYA: Guest = Guest("priya.nair@example.com", "Priya Nair", "tentative");
const TOMAS: Guest = Guest("tomas.novak@example.com", "Tomáš Novák", "accepted");
const LENA: Guest = Guest("lena.weiss@example.org", "Lena Weiss", "needsAction");
const SAM: Guest = Guest("sam.ortiz@example.org", "Sam Ortiz", "accepted");

/// A timed event; `organizer` is `None` when Alex organises it.
#[allow(clippy::too_many_arguments)]
fn timed(
    id: &str,
    title: &str,
    start: String,
    end: String,
    organizer: Option<&Guest>,
    guests: &[&Guest],
    meet: bool,
    extra: Value,
) -> Value {
    let mut e = json!({
        "id": id, "summary": title, "etag": "\"demo\"", "status": "confirmed",
        "start": {"dateTime": start, "timeZone": ZONE},
        "end": {"dateTime": end, "timeZone": ZONE},
    });
    let me_status = extra
        .get("_me")
        .and_then(Value::as_str)
        .unwrap_or("accepted")
        .to_owned();
    e["organizer"] = match organizer {
        None => json!({"email": ME, "displayName": "Alex Rivera", "self": true}),
        Some(g) => json!({"email": g.0, "displayName": g.1}),
    };
    if !guests.is_empty() || organizer.is_some() {
        let mut attendees = vec![json!({
            "email": ME, "displayName": "Alex Rivera", "self": true,
            "organizer": organizer.is_none(), "responseStatus": me_status,
        })];
        if let Some(g) = organizer {
            attendees.push(json!({"email": g.0, "displayName": g.1,
                "organizer": true, "responseStatus": "accepted"}));
        }
        for g in guests {
            attendees.push(json!({"email": g.0, "displayName": g.1, "responseStatus": g.2}));
        }
        e["attendees"] = Value::Array(attendees);
    }
    if meet {
        let code = meet_code(id);
        e["hangoutLink"] = json!(format!("https://meet.google.com/{code}"));
        e["conferenceData"] = json!({
            "conferenceId": code,
            "conferenceSolution": {"key": {"type": "hangoutsMeet"}, "name": "Google Meet"},
            "entryPoints": [{"entryPointType": "video",
                "uri": format!("https://meet.google.com/{code}"), "label": format!("meet.google.com/{code}")}],
        });
    }
    if let (Value::Object(e), Value::Object(extra)) = (&mut e, extra) {
        for (k, v) in extra {
            if k != "_me" {
                e.insert(k, v);
            }
        }
    }
    e
}

/// A made-up Meet code in Google's shape (`abc-defg-hij`), the same for
/// the same event on every run.
fn meet_code(id: &str) -> String {
    let mut h: u32 = 2166136261;
    let mut letter = || {
        for b in id.bytes() {
            h = (h ^ u32::from(b)).wrapping_mul(16777619);
        }
        h = h.wrapping_mul(16777619).rotate_left(5);
        char::from(b'a' + (h % 26) as u8)
    };
    let mut part = |n: usize| (0..n).map(|_| letter()).collect::<String>();
    format!("{}-{}-{}", part(3), part(4), part(3))
}

/// An all-day event from `from` for `days` days (the end is exclusive).
fn all_day(id: &str, title: &str, from: Date, days: i64, extra: Value) -> Value {
    let mut e = json!({
        "id": id, "summary": title, "etag": "\"demo\"", "status": "confirmed",
        "organizer": {"email": ME, "self": true},
        "start": {"date": from.to_string()},
        "end": {"date": (from + days.days()).to_string()},
        "transparency": "transparent",
    });
    if let (Value::Object(e), Value::Object(extra)) = (&mut e, extra) {
        e.extend(extra);
    }
    e
}

fn mine(m: Date) -> Vec<Value> {
    vec![
        timed(
            "review-onboarding",
            "Design review: onboarding flow",
            at(m, 0, 10, 0),
            at(m, 0, 11, 30),
            None,
            &[&MAYA, &JORDAN, &PRIYA],
            true,
            // As Google Calendar's own editor writes it: paragraphs,
            // marks, a list and a link.
            json!({"description": "<p dir=\"ltr\">Walk through the new <b>sign-up screens</b> \
                   and the <i>empty states</i>.</p><ul><li><p dir=\"ltr\">Prototype: \
                   <a href=\"https://example.com/prototype\">latest build</a></p></li>\
                   <li><p dir=\"ltr\">Open questions from last week</p></li></ul>\
                   <p dir=\"ltr\">Notes: https://example.com/notes</p>",
                   "location": "Studio, room Kepler"}),
        ),
        timed(
            "lunch-maya",
            "Lunch with Maya",
            at(m, 0, 12, 30),
            at(m, 0, 13, 30),
            None,
            &[&MAYA],
            false,
            json!({"location": "Café Lumen, Example Street 12"}),
        ),
        timed(
            "one-on-one-jordan",
            "1:1 Jordan",
            at(m, 0, 15, 0),
            at(m, 0, 15, 45),
            None,
            &[&JORDAN],
            true,
            json!({}),
        ),
        timed(
            "focus-tokens",
            "Focus: design system tokens",
            at(m, 1, 13, 30),
            at(m, 1, 16, 30),
            None,
            &[],
            false,
            json!({"colorId": "8", "transparency": "opaque"}),
        ),
        timed(
            "gym-wed",
            "Gym",
            at(m, 2, 7, 30),
            at(m, 2, 8, 30),
            None,
            &[],
            false,
            json!({"colorId": "2"}),
        ),
        timed(
            "client-northwind",
            "Client call: Northwind",
            at(m, 2, 11, 0),
            at(m, 2, 12, 0),
            Some(&LENA),
            &[&SAM, &MAYA],
            true,
            json!({"description": "Brand refresh, second round of feedback."}),
        ),
        timed(
            "portfolio-review",
            "Portfolio review",
            at(m, 4, 11, 0),
            at(m, 4, 12, 0),
            None,
            &[&TOMAS, &PRIYA],
            true,
            json!({}),
        ),
        timed(
            "dentist",
            "Dentist",
            at(m, 3, 8, 0),
            at(m, 3, 8, 45),
            None,
            &[],
            false,
            json!({"location": "Smile Clinic, Example Square 4"}),
        ),
        timed(
            "vinyl-fair",
            "Vinyl fair",
            at(m, 5, 10, 0),
            at(m, 5, 13, 0),
            None,
            &[],
            false,
            json!({"location": "Market Hall, Example Embankment 1"}),
        ),
        // Next and last week, for the month view.
        timed(
            "review-checkout",
            "Design review: checkout",
            at(m, 8, 10, 0),
            at(m, 8, 11, 30),
            None,
            &[&MAYA, &JORDAN],
            true,
            json!({}),
        ),
        timed(
            "kickoff-atlas",
            "Kick-off: Atlas app",
            at(m, 10, 14, 0),
            at(m, 10, 16, 0),
            Some(&SAM),
            &[&LENA, &TOMAS],
            true,
            json!({}),
        ),
        timed(
            "talk-motion",
            "Talk: motion in product UI",
            at(m, -4, 17, 0),
            at(m, -4, 18, 30),
            None,
            &[],
            false,
            json!({"location": "Design Hub"}),
        ),
    ]
}

fn studio(m: Date) -> Vec<Value> {
    let start = m - 21.days();
    vec![
        timed(
            "standup",
            "Studio stand-up",
            at(start, 0, 9, 0),
            at(start, 0, 9, 15),
            Some(&JORDAN),
            &[&MAYA, &PRIYA, &TOMAS],
            true,
            json!({"recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR"]}),
        ),
        timed(
            "brand-workshop",
            "Brand workshop",
            at(m, 1, 9, 30),
            at(m, 1, 11, 30),
            Some(&MAYA),
            &[&JORDAN, &LENA, &SAM],
            false,
            json!({"location": "Studio, big room"}),
        ),
        timed(
            "hiring-sync",
            "Hiring sync",
            at(m, 1, 10, 0),
            at(m, 1, 10, 45),
            Some(&PRIYA),
            &[&JORDAN],
            true,
            json!({}),
        ),
        timed(
            "usability",
            "Usability test sessions",
            at(m, 2, 13, 30),
            at(m, 2, 16, 0),
            Some(&TOMAS),
            &[&MAYA],
            false,
            json!({"location": "Research lab"}),
        ),
        timed(
            "planning",
            "Sprint planning",
            at(m, 3, 10, 0),
            at(m, 3, 12, 0),
            Some(&JORDAN),
            &[&MAYA, &PRIYA, &TOMAS, &SAM],
            true,
            json!({}),
        ),
        timed(
            "lunch-learn",
            "Lunch & learn: accessibility",
            at(m, 3, 12, 30),
            at(m, 3, 13, 30),
            Some(&PRIYA),
            &[&MAYA, &JORDAN, &TOMAS],
            false,
            json!({}),
        ),
        timed(
            "all-hands",
            "Quarterly all-hands",
            at(m, 3, 15, 0),
            at(m, 3, 16, 0),
            Some(&SAM),
            &[&MAYA, &JORDAN, &PRIYA, &TOMAS],
            true,
            json!({"_me": "declined"}),
        ),
        timed(
            "retro",
            "Retro",
            at(m, 4, 9, 30),
            at(m, 4, 10, 30),
            Some(&JORDAN),
            &[&MAYA, &PRIYA, &TOMAS],
            true,
            json!({}),
        ),
        timed(
            "handoff",
            "Prototype hand-off",
            at(m, 2, 16, 30),
            at(m, 2, 17, 15),
            Some(&MAYA),
            &[&TOMAS],
            true,
            json!({}),
        ),
        all_day("design-week", "Design Week", m, 3, json!({})),
    ]
}

fn family(m: Date) -> Vec<Value> {
    vec![
        timed(
            "concert",
            "Concert: Dvořák's New World",
            at(m, 1, 19, 0),
            at(m, 1, 21, 0),
            None,
            &[],
            false,
            json!({"location": "Concert Hall, Example Quay 2"}),
        ),
        timed(
            "pick-up",
            "School pick-up",
            at(m, 3, 16, 30),
            at(m, 3, 17, 15),
            None,
            &[],
            false,
            json!({"location": "Example Primary School"}),
        ),
        timed(
            "dinner",
            "Dinner at Nonna's",
            at(m, 4, 19, 0),
            at(m, 4, 21, 30),
            None,
            &[],
            false,
            json!({}),
        ),
        all_day("cottage", "Cottage weekend", m + 5.days(), 2, json!({})),
        all_day(
            "birthday",
            "Grandma's birthday",
            m + 12.days(),
            1,
            json!({}),
        ),
    ]
}

fn holidays(m: Date) -> Vec<Value> {
    // A holiday or two near the week, whatever week it is.
    let saturday = m + 5.days();
    let mut days = vec![];
    let mut d = m - 14.days();
    let end = m + 28.days();
    let mut n = 0;
    while d < end {
        if d.weekday() == Weekday::Wednesday && d > saturday && n == 0 {
            days.push(all_day(
                "holiday-founders",
                "Founders' Day",
                d,
                1,
                json!({"organizer": {"email": "holidays@group.example.com"}}),
            ));
            n += 1;
        }
        d += 1.day();
    }
    days
}
