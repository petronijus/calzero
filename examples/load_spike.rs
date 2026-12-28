//! How long reading the views' events takes, from the real store (read
//! only): the spans the app reads, each a few times.
//!
//!   cargo run --release --example load_spike [store copy]
//!
//! Given a path (a copy of the store), opens it read-write, so a newer
//! schema migrates the copy, never the app's store.

use std::time::Instant;

use calzero::store::Store;
use calzero::view::occurrence::{occurrences, shown_calendars};
use jiff::{ToSpan, Zoned};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let store = match std::env::args().nth(1) {
        Some(copy) => Store::open(std::path::Path::new(&copy))?,
        None => Store::open_read_only(&Store::default_path()?)?,
    };
    let zone = jiff::tz::TimeZone::system();
    let shown = shown_calendars(&store.calendars()?);
    let today = Zoned::now().date();
    let start = |d: jiff::civil::Date| d.to_zoned(zone.clone()).unwrap().timestamp();
    for (label, from, days) in [
        ("week, the period on screen", today, 7),
        (
            "three weeks, the grid's strip",
            today.checked_sub(7.days())?,
            21,
        ),
        ("month view (six weeks)", today, 42),
        ("30 hours, reminders", today, 2),
        ("120 days, invite inbox", today, 120),
    ] {
        let to = from.checked_add(days.days())?;
        let mut best = f64::MAX;
        let mut n = 0;
        for _ in 0..5 {
            let t = Instant::now();
            let o = occurrences(&store, &shown, start(from), start(to), &zone)?;
            best = best.min(t.elapsed().as_secs_f64() * 1000.0);
            n = o.items.len();
        }
        println!("{label:32} {n:5} events  {best:7.1} ms (best of 5)");
    }
    // Where the time goes, for a week.
    let (from, to) = (start(today), start(today.checked_add(7.days())?));
    let t = Instant::now();
    let singles = store.events_between(from, to, &zone)?;
    let a = t.elapsed();
    let t = Instant::now();
    let masters = store.series_masters_after(from)?;
    let b = t.elapsed();
    let t = Instant::now();
    let d = today.checked_sub(30.days())?;
    store.exceptions_between(start(d), to, d, today.checked_add(9.days())?)?;
    let c = t.elapsed();
    println!(
        "a week: {} single events {a:.1?}, {} series masters {b:.1?}, their exceptions {c:.1?}",
        singles.len(),
        masters.len()
    );
    Ok(())
}
