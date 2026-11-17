//! The invite inbox: the invitations the user has not answered yet.
//!
//! An invitation is listed once: a series by its next occurrence that
//! still waits for an answer (answering it answers the series), a single
//! event by itself. Ones that are over or declined are not listed
//! (cancelled ones never reach the views). Soonest first.

use jiff::Timestamp;
use jiff::tz::TimeZone;

use super::occurrence::Occurrence;
use crate::event::EventTime;

/// The indices of `items` to list, soonest first.
pub fn pending(items: &[Occurrence], now: Timestamp, zone: &TimeZone) -> Vec<usize> {
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<usize> = Vec::new();
    let mut order: Vec<(Timestamp, usize)> = items
        .iter()
        .enumerate()
        .filter(|(_, o)| o.unanswered && !o.declined)
        .filter(|(_, o)| end_of(o, zone) > now)
        .map(|(i, o)| (o.start(zone), i))
        .collect();
    order.sort();
    for (_, i) in order {
        let o = &items[i];
        let key = (o.cal, o.master_id.clone().unwrap_or_else(|| o.id.clone()));
        if seen.insert(key) {
            out.push(i);
        }
    }
    out
}

fn end_of(o: &Occurrence, zone: &TimeZone) -> Timestamp {
    match &o.time {
        EventTime::Timed { end, .. } => *end,
        EventTime::AllDay { end, .. } => super::period::start_of_day(*end, zone),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(id: &str, master: Option<&str>, start: &str, end: &str) -> Occurrence {
        let mut o = Occurrence::for_test(id);
        o.master_id = master.map(str::to_owned);
        o.unanswered = true;
        o.time = EventTime::Timed {
            start: start.parse().unwrap(),
            end: end.parse().unwrap(),
            start_zone: None,
            end_zone: None,
        };
        o
    }

    #[test]
    fn a_series_once_by_its_next_occurrence_and_nothing_over() {
        let zone = TimeZone::get("Europe/Prague").unwrap();
        let mut answered = at("done", None, "2026-11-18T09:00:00Z", "2026-11-18T10:00:00Z");
        answered.unanswered = false;
        let mut declined = at("no", None, "2026-11-18T09:00:00Z", "2026-11-18T10:00:00Z");
        declined.declined = true;
        let items = vec![
            at(
                "s_2",
                Some("s"),
                "2026-11-25T09:00:00Z",
                "2026-11-25T10:00:00Z",
            ),
            at("over", None, "2026-11-16T09:00:00Z", "2026-11-16T10:00:00Z"),
            at(
                "s_1",
                Some("s"),
                "2026-11-18T09:00:00Z",
                "2026-11-18T10:00:00Z",
            ),
            at("one", None, "2026-11-20T09:00:00Z", "2026-11-20T10:00:00Z"),
            answered,
            declined,
        ];
        let now: Timestamp = "2026-11-17T12:00:00Z".parse().unwrap();
        let ids: Vec<&str> = pending(&items, now, &zone)
            .into_iter()
            .map(|i| items[i].id.as_str())
            .collect();
        assert_eq!(ids, ["s_1", "one"]);
    }
}
