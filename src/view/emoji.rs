//! The emoji of an event: the one its title starts with.
//!
//! Google has no field for it, so it is the title's beginning, `🎂 Alex`,
//! as people write it by hand and as every other calendar shows it. The
//! title field and the emoji's button split it ([`split`]) and put it back
//! together ([`join`]) without changing a title nobody touched.
//!
//! The picker's content is here too: its rows ([`rows`]), what a search
//! finds, how the arrows move, and the emoji used last ([`Recent`]).

use emojis::{Emoji, Group};

/// The settings key of the emoji used last.
pub const KEY_RECENT: &str = "emoji.recent";
/// How many of those are kept.
const RECENT: usize = 24;
/// The newest emoji offered: what the fonts of the last years draw.
const NEWEST: emojis::EmojiVersion = emojis::EmojiVersion::new(15, 1);
/// Offered until some were used: what calendars are full of.
const SUGGESTED: [&str; 16] = [
    "🎂", "🎉", "✈️", "🏝️", "🍽️", "☕", "💼", "📞", "🎯", "🩺", "🏋️", "🎵", "🎭", "🚗", "🏠", "🌴",
];

/// A title as its emoji and the rest. Only `emoji, one space, text` (or an
/// emoji alone) is split, so that [`join`] gives back the same title.
pub fn split(title: &str) -> (Option<&str>, &str) {
    let (first, rest) = title.split_once(' ').unwrap_or((title, ""));
    let lossless = title.len() == first.len() || !(rest.is_empty() || rest.trim_start() != rest);
    if lossless && is_emoji(first) {
        (Some(first), rest)
    } else {
        (None, title)
    }
}

/// The title of `text` under `emoji`.
pub fn join(emoji: Option<&str>, text: &str) -> String {
    match emoji {
        None => text.to_owned(),
        Some(e) if text.is_empty() => e.to_owned(),
        Some(e) => format!("{e} {text}"),
    }
}

/// `text` without an emoji typed right at its start (`🎉Party`): the one
/// picked takes its place.
pub fn without(text: &str) -> &str {
    // The longest emoji there: 👩‍💻 begins with 👩.
    let end = text
        .char_indices()
        .map(|(i, c)| i + c.len_utf8())
        .take(MAX_CHARS)
        .filter(|&end| is_emoji(&text[..end]))
        .last();
    end.map_or(text, |end| text[end..].trim_start())
}

/// The most characters one emoji is made of (a family, a kiss with skin
/// tones).
const MAX_CHARS: usize = 10;

/// A real emoji; `©`, `™` and a keycap's bare digit are text.
fn is_emoji(s: &str) -> bool {
    !s.is_ascii() && !matches!(s, "©" | "®" | "™") && emojis::get(s).is_some()
}

/// A part of the picker, and the emoji that stands for it.
pub const GROUPS: [(Group, &str, &str); 9] = [
    (Group::SmileysAndEmotion, "Smileys", "😀"),
    (Group::PeopleAndBody, "People", "👋"),
    (Group::AnimalsAndNature, "Animals and nature", "🐻"),
    (Group::FoodAndDrink, "Food and drink", "🍔"),
    (Group::TravelAndPlaces, "Travel and places", "✈️"),
    (Group::Activities, "Activities", "⚽"),
    (Group::Objects, "Objects", "💡"),
    (Group::Symbols, "Symbols", "❤️"),
    (Group::Flags, "Flags", "🏁"),
];

/// A row of the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// A part's name.
    Title(&'static str),
    Emoji(Vec<&'static str>),
}

impl Row {
    fn cells(&self) -> &[&'static str] {
        match self {
            Row::Title(_) => &[],
            Row::Emoji(cells) => cells,
        }
    }
}

/// The picker's rows, `columns` wide: what `query` finds, best first; with
/// none, those used last and then every part.
pub fn rows(query: &str, recent: &Recent, columns: usize) -> Vec<Row> {
    let columns = columns.max(1);
    let chunked = |all: Vec<&'static str>| -> Vec<Row> {
        all.chunks(columns)
            .map(|c| Row::Emoji(c.to_vec()))
            .collect()
    };
    if !query.trim().is_empty() {
        return chunked(search(query));
    }
    let (title, first) = if recent.0.is_empty() {
        ("Suggested", SUGGESTED.to_vec())
    } else {
        ("Recent", recent.0.clone())
    };
    let mut rows = vec![Row::Title(title)];
    rows.extend(chunked(first));
    for (group, title, _) in GROUPS {
        rows.push(Row::Title(title));
        rows.extend(chunked(
            group.emojis().filter(offered).map(Emoji::as_str).collect(),
        ));
    }
    rows
}

/// The row a part starts at.
pub fn row_of(rows: &[Row], title: &str) -> Option<usize> {
    rows.iter()
        .position(|r| matches!(r, Row::Title(t) if *t == title))
}

fn offered(e: &&'static Emoji) -> bool {
    e.emoji_version() <= NEWEST
}

/// The emoji whose name or shortcodes have every typed word at the start
/// of one of theirs; a whole word first, then the name's own order.
fn search(query: &str) -> Vec<&'static str> {
    let query = query.trim().to_lowercase();
    let typed: Vec<&str> = query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    if typed.is_empty() {
        // An emoji pasted into the search finds itself.
        return emojis::get(&query).map(Emoji::as_str).into_iter().collect();
    }
    let mut found: Vec<(usize, &'static str)> = emojis::iter()
        .filter(offered)
        .filter_map(|e| {
            let name = e.name().to_lowercase();
            let words = || {
                name.split(|c: char| !c.is_alphanumeric())
                    .chain(e.shortcodes().flat_map(|s| s.split(['_', '-'])))
            };
            let mut partial = 0;
            for t in &typed {
                if !words().any(|w| w == *t) {
                    words().any(|w| w.starts_with(t)).then_some(())?;
                    partial += 1;
                }
            }
            Some((partial, e.as_str()))
        })
        .collect();
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| f.1).collect()
}

/// What an emoji is called.
pub fn name(emoji: &str) -> &'static str {
    emojis::get(emoji).map_or("", Emoji::name)
}

/// A step of the arrows in the picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Left,
    Right,
    Up,
    Down,
}

/// Where the chosen cell is: its row and its place in it.
pub type At = (usize, usize);

/// The first cell from row `from` on.
pub fn first(rows: &[Row], from: usize) -> Option<At> {
    (from..rows.len())
        .find(|&r| !rows[r].cells().is_empty())
        .map(|r| (r, 0))
}

/// The emoji at `at`.
pub fn emoji_at(rows: &[Row], at: At) -> Option<&'static str> {
    rows.get(at.0)?.cells().get(at.1).copied()
}

/// The cell a step from `at` leads to, over the parts' names; `at` itself
/// at the ends.
pub fn step(rows: &[Row], at: At, step: Step) -> At {
    let (r, c) = at;
    let below = || (r + 1..rows.len()).find(|&r| !rows[r].cells().is_empty());
    let above = || (0..r.min(rows.len())).rfind(|&r| !rows[r].cells().is_empty());
    let clamped = |r: usize| (r, c.min(rows[r].cells().len() - 1));
    let len = rows.get(r).map_or(0, |row| row.cells().len());
    match step {
        Step::Left if c > 0 => (r, c - 1),
        Step::Left => above().map_or(at, |r| (r, rows[r].cells().len() - 1)),
        Step::Right if c + 1 < len => (r, c + 1),
        Step::Right => below().map_or(at, |r| (r, 0)),
        Step::Up => above().map_or(at, clamped),
        Step::Down => below().map_or(at, clamped),
    }
}

/// The emoji used last, newest first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Recent(Vec<&'static str>);

impl Recent {
    pub fn load(setting: Option<&str>) -> Self {
        Self(
            setting
                .unwrap_or_default()
                .split_whitespace()
                .filter_map(emojis::get)
                .map(Emoji::as_str)
                .take(RECENT)
                .collect(),
        )
    }

    pub fn to_setting(&self) -> String {
        self.0.join(" ")
    }

    pub fn used(&mut self, emoji: &'static str) {
        self.0.retain(|e| *e != emoji);
        self.0.insert(0, emoji);
        self.0.truncate(RECENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_title_splits_only_where_it_joins_back_the_same() {
        for (title, emoji, rest) in [
            ("🎂 Alex", Some("🎂"), "Alex"),
            ("✈️ Praha → Londýn", Some("✈️"), "Praha → Londýn"),
            ("✈ without its selector", Some("✈"), "without its selector"),
            ("👩🏽‍💻 Code", Some("👩🏽‍💻"), "Code"),
            ("🇨🇿 Holiday", Some("🇨🇿"), "Holiday"),
            ("🎉", Some("🎉"), ""),
            ("🎉 ", None, "🎉 "),
            ("🎉  two spaces", None, "🎉  two spaces"),
            ("🎉 \u{a0}Party", None, "🎉 \u{a0}Party"),
            ("🎉Party", None, "🎉Party"),
            ("Party 🎉", None, "Party 🎉"),
            ("1 on 1", None, "1 on 1"),
            ("# heading", None, "# heading"),
            ("© 2026", None, "© 2026"),
            ("", None, ""),
        ] {
            assert_eq!(split(title), (emoji, rest), "{title}");
            let (e, t) = split(title);
            assert_eq!(join(e, t), title);
        }
        assert_eq!(without("🎉Party"), "Party");
        assert_eq!(without("👩‍💻  Code"), "Code");
        assert_eq!(without("Party 🎉"), "Party 🎉");
        assert_eq!(without("1 on 1"), "1 on 1");
    }

    #[test]
    fn every_offered_emoji_is_one_and_the_parts_hold_them_all() {
        let rows = rows("", &Recent::default(), 9);
        assert_eq!(rows[0], Row::Title("Suggested"));
        assert!(rows.iter().all(|r| r.cells().len() <= 9));
        let all: usize = rows.iter().map(|r| r.cells().len()).sum();
        assert!(all > 1500, "{all}");
        for (group, title, icon) in GROUPS {
            assert!(is_emoji(icon), "{icon}");
            let at = row_of(&rows, title).expect(title);
            let (r, _) = first(&rows, at).unwrap();
            assert_eq!(emojis::get(rows[r].cells()[0]).unwrap().group(), group);
        }
        assert!(SUGGESTED.iter().all(|e| emojis::get(e).unwrap() == *e));
    }

    #[test]
    fn a_search_finds_names_and_shortcodes() {
        let find = |q: &str| match rows(q, &Recent::default(), 100).into_iter().next() {
            Some(Row::Emoji(cells)) => cells,
            _ => Vec::new(),
        };
        assert_eq!(find("birthday")[0], "🎂");
        assert!(find("tada").contains(&"🎉"), "a shortcode");
        assert!(find("AIRP").contains(&"✈️"));
        assert!(find("red heart").contains(&"❤️"));
        assert_eq!(find("🎭"), ["🎭"], "pasted");
        assert!(find("qwertyuiop").is_empty());
        // Whole words first.
        let cat = find("cat");
        assert!(name(cat[0]).contains("cat"), "{}", name(cat[0]));
    }

    #[test]
    fn the_arrows_walk_over_the_parts_names() {
        let rows = vec![
            Row::Title("a"),
            Row::Emoji(vec!["🎂", "🎉", "☕"]),
            Row::Title("b"),
            Row::Emoji(vec!["🎵"]),
        ];
        assert_eq!(first(&rows, 0), Some((1, 0)));
        assert_eq!(step(&rows, (1, 2), Step::Right), (3, 0));
        assert_eq!(step(&rows, (1, 2), Step::Down), (3, 0));
        assert_eq!(step(&rows, (3, 0), Step::Left), (1, 2));
        assert_eq!(step(&rows, (3, 0), Step::Up), (1, 0));
        assert_eq!(step(&rows, (3, 0), Step::Right), (3, 0), "the end");
        assert_eq!(step(&rows, (1, 0), Step::Left), (1, 0), "the start");
        assert_eq!(emoji_at(&rows, (1, 1)), Some("🎉"));
        assert_eq!(emoji_at(&rows, (0, 0)), None);
        assert_eq!(first(&[], 0), None);
        assert_eq!(step(&[], (0, 0), Step::Down), (0, 0));
    }

    #[test]
    fn the_last_used_come_first_and_are_stored() {
        let mut r = Recent::default();
        r.used("🎉");
        r.used("🎂");
        r.used("🎉");
        assert_eq!(r.to_setting(), "🎉 🎂");
        assert_eq!(Recent::load(Some("🎉 junk 🎂")), r);
        assert_eq!(Recent::load(None), Recent::default());
        assert_eq!(rows("", &r, 9)[0], Row::Title("Recent"));
        for e in emojis::iter().take(40) {
            r.used(e.as_str());
        }
        assert_eq!(r.to_setting().split(' ').count(), RECENT);
    }
}
