//! The invite inbox: the invitations the user has not answered yet.
//!
//! An invitation is listed once: a series by its next occurrence that
//! still waits for an answer (answering it answers the series), a single
//! event by itself. Ones that are over or declined are not listed
//! (cancelled ones never reach the views). Soonest first.
//!
//! The inbox holds what is new, as notifications do ([`Seen`]): the
//! invitations already waiting the first time it reads them count as
//! seen (a series left unanswered for months is not news), and so does
//! one the user puts aside; one that arrives later, or waits again (an
//! organiser's change asks for a new answer), is listed until answered or
//! put aside. The grid shows every unanswered one either way.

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
        .filter(|(_, o)| !is_over(o, now, zone))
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

/// Whether the event is over by `now`.
pub fn is_over(o: &Occurrence, now: Timestamp, zone: &TimeZone) -> bool {
    end_of(o, zone) <= now
}

/// What an invitation is known by in the inbox: its calendar and its
/// series (or itself).
pub fn invite_key(o: &Occurrence) -> String {
    format!(
        "{}:{}",
        o.cal.number(),
        o.master_id.as_deref().unwrap_or(&o.id)
    )
}

/// The invitations the inbox no longer lists, as stored in the settings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Seen(pub std::collections::BTreeSet<String>);

impl Seen {
    pub const KEY: &'static str = "inbox.seen";

    /// From the stored setting; anything unreadable is nothing seen.
    pub fn from_setting(s: &str) -> Self {
        Seen(serde_json::from_str(s).unwrap_or_default())
    }

    pub fn to_setting(&self) -> String {
        serde_json::to_string(&self.0).unwrap_or_else(|_| "[]".into())
    }
}

/// Of the waiting invitations (`pending`, their keys), the ones to list,
/// and what is seen from now on. With nothing stored yet (`seen` is
/// `None`), everything waiting counts as seen and nothing is listed. What
/// no longer waits is forgotten, so it is news again if it ever waits
/// again.
pub fn sort_out(pending: &[String], seen: Option<&Seen>) -> (Vec<usize>, Seen) {
    let Some(seen) = seen else {
        return (Vec::new(), Seen(pending.iter().cloned().collect()));
    };
    let listed = (0..pending.len())
        .filter(|&i| !seen.0.contains(&pending[i]))
        .collect();
    let kept = seen
        .0
        .iter()
        .filter(|k| pending.contains(k))
        .cloned()
        .collect();
    (listed, Seen(kept))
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

    #[test]
    fn what_waited_at_first_is_seen_and_only_news_is_listed() {
        let keys = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // First read: the old ones are seen, nothing listed.
        let (listed, seen) = sort_out(&keys(&["1:old", "1:older"]), None);
        assert!(listed.is_empty());
        // A new one arrives: only it is listed.
        let now = keys(&["1:old", "1:new", "1:older"]);
        let (listed, seen) = sort_out(&now, Some(&seen));
        assert_eq!(listed, [1]);
        // "older" was answered: forgotten, so if it waits again it is news.
        let (_, seen) = sort_out(&keys(&["1:old", "1:new"]), Some(&seen));
        assert_eq!(seen.0.len(), 1);
        let (listed, _) = sort_out(&keys(&["1:old", "1:older"]), Some(&seen));
        assert_eq!(listed, [1]);
        // Stored and read back.
        assert_eq!(Seen::from_setting(&seen.to_setting()), seen);
        assert_eq!(Seen::from_setting("garbage"), Seen::default());
    }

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
