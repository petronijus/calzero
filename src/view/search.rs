//! Event search: which events a typed text finds, and in what order.
//!
//! An event is found when every typed word is in its title (or the other
//! text given with it), ignoring case and accents ("zapas" finds
//! "Zápas"). Results come in three groups: today's, then upcoming ones
//! soonest first, then past ones latest first, the way the next
//! occurrence of something is what one looks for.

use jiff::Timestamp;
use jiff::civil::Date;

/// Where a result is listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Group {
    Today,
    Upcoming,
    Past,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self {
            Group::Today => "Today",
            Group::Upcoming => "Upcoming",
            Group::Past => "Past",
        }
    }
}

/// One event to search: its text, start, end and the day it starts on
/// in the view's zone.
#[derive(Debug, Clone)]
pub struct Searched<'a> {
    pub text: &'a str,
    pub start: Timestamp,
    pub end: Timestamp,
    pub day: Date,
}

/// A found event: its index in what was searched, and its group.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hit {
    pub index: usize,
    pub group: Group,
}

/// The events of `items` that `query` finds, grouped and ordered; at
/// most `limit`. An empty query finds nothing.
pub fn search(
    query: &str,
    items: &[Searched],
    now: Timestamp,
    today: Date,
    limit: usize,
) -> Vec<Hit> {
    let words: Vec<String> = fold(query).split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let folded: Vec<String> = items.iter().map(|s| fold(s.text)).collect();
    let texts: Vec<&str> = folded.iter().map(String::as_str).collect();
    ranked(&words, items, &texts, now, today, limit)
}

/// [`search`] over texts folded beforehand ([`fold`]): what a search box
/// does on each key, without folding every event again.
pub fn search_folded(
    query: &str,
    items: &[Searched],
    now: Timestamp,
    today: Date,
    limit: usize,
) -> Vec<Hit> {
    let words: Vec<String> = fold(query).split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        return Vec::new();
    }
    let texts: Vec<&str> = items.iter().map(|s| s.text).collect();
    ranked(&words, items, &texts, now, today, limit)
}

fn ranked(
    words: &[String],
    items: &[Searched],
    texts: &[&str],
    now: Timestamp,
    today: Date,
    limit: usize,
) -> Vec<Hit> {
    let mut hits: Vec<(Group, i64, usize)> = items
        .iter()
        .enumerate()
        .filter(|(i, _)| words.iter().all(|w| texts[*i].contains(w.as_str())))
        .map(|(i, s)| {
            let group = if s.day == today {
                Group::Today
            } else if s.end > now {
                Group::Upcoming
            } else {
                Group::Past
            };
            let key = match group {
                Group::Past => -s.start.as_second(),
                _ => s.start.as_second(),
            };
            (group, key, i)
        })
        .collect();
    hits.sort();
    hits.into_iter()
        .take(limit)
        .map(|(group, _, index)| Hit { index, group })
        .collect()
}

/// `text` in lower case without accents, for matching.
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' | 'ą' => 'a',
            'č' | 'ç' | 'ć' => 'c',
            'ď' => 'd',
            'é' | 'è' | 'ê' | 'ë' | 'ě' | 'ę' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ľ' | 'ĺ' | 'ł' => 'l',
            'ň' | 'ñ' | 'ń' => 'n',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' | 'ø' => 'o',
            'ř' | 'ŕ' => 'r',
            'š' | 'ś' | 'ß' => 's',
            'ť' => 't',
            'ú' | 'ù' | 'û' | 'ü' | 'ů' => 'u',
            'ý' | 'ÿ' => 'y',
            'ž' | 'ź' | 'ż' => 'z',
            c => c,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn ts(s: &str) -> Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn accents_and_case_do_not_matter_and_every_word_must_be_there() {
        assert_eq!(fold("Zápas ŘÍJEN Größe"), "zapas rijen grose");
        let items = [
            Searched {
                text: "Zápas Sparta",
                start: ts("2026-11-20T18:00:00Z"),
                end: ts("2026-11-20T20:00:00Z"),
                day: date(2026, 11, 20),
            },
            Searched {
                text: "Zápis",
                start: ts("2026-11-20T08:00:00Z"),
                end: ts("2026-11-20T09:00:00Z"),
                day: date(2026, 11, 20),
            },
        ];
        let now = ts("2026-11-17T12:00:00Z");
        let today = date(2026, 11, 17);
        let found = |q| search(q, &items, now, today, 10);
        assert_eq!(found("zapas sp").len(), 1);
        assert_eq!(found("ZAP").len(), 2);
        assert!(found("sparta zapis").is_empty());
        assert!(found("  ").is_empty());
    }

    #[test]
    fn today_then_soonest_upcoming_then_latest_past() {
        let at = |text, start: &str, end: &str, d| Searched {
            text,
            start: ts(start),
            end: ts(end),
            day: d,
        };
        let items = [
            at(
                "Sync",
                "2026-11-10T09:00:00Z",
                "2026-11-10T10:00:00Z",
                date(2026, 11, 10),
            ),
            at(
                "Sync",
                "2026-11-24T09:00:00Z",
                "2026-11-24T10:00:00Z",
                date(2026, 11, 24),
            ),
            at(
                "Sync",
                "2026-11-17T08:00:00Z",
                "2026-11-17T09:00:00Z",
                date(2026, 11, 17),
            ),
            at(
                "Sync",
                "2026-11-03T09:00:00Z",
                "2026-11-03T10:00:00Z",
                date(2026, 11, 3),
            ),
            at(
                "Sync",
                "2026-11-18T09:00:00Z",
                "2026-11-18T10:00:00Z",
                date(2026, 11, 18),
            ),
        ];
        let hits = search(
            "sync",
            &items,
            ts("2026-11-17T12:00:00Z"),
            date(2026, 11, 17),
            10,
        );
        let order: Vec<(usize, Group)> = hits.iter().map(|h| (h.index, h.group)).collect();
        assert_eq!(
            order,
            [
                (2, Group::Today),
                (4, Group::Upcoming),
                (1, Group::Upcoming),
                (0, Group::Past),
                (3, Group::Past),
            ]
        );
        assert_eq!(
            search(
                "sync",
                &items,
                ts("2026-11-17T12:00:00Z"),
                date(2026, 11, 17),
                2
            )
            .len(),
            2
        );
    }
}
