//! The command menu's logic: which commands a typed text means, best
//! first, and how a key binding reads.
//!
//! A command matches when every typed word matches its title or its
//! keywords: as the start of a word ("go dat" → "Go to date"), inside a
//! word ("zone" → "time zones"), or as the initials of consecutive words
//! ("gtd" → "Go to date"). Starts of words rank first, then initials, then
//! the rest; ties keep the menu's order, so a section reads as written.

/// How well one typed word matches, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Fit {
    WordStart,
    Initials,
    Inside,
}

/// The order of `items` (`(title, keywords)`) for `query`: the indices of
/// those that match, best first. An empty query keeps them all in order.
pub fn rank(query: &str, items: &[(&str, &str)]) -> Vec<usize> {
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    if words.is_empty() {
        return (0..items.len()).collect();
    }
    let mut scored: Vec<(Vec<Fit>, bool, usize)> = items
        .iter()
        .enumerate()
        .filter_map(|(i, (title, keywords))| {
            let title = title.to_lowercase();
            let all = format!("{title} {}", keywords.to_lowercase());
            let mut fits: Vec<Fit> = words.iter().map(|w| fit(w, &all)).collect::<Option<_>>()?;
            fits.sort();
            // A title match beats a keyword match.
            let in_title = words.iter().all(|w| fit(w, &title).is_some());
            Some((fits, !in_title, i))
        })
        .collect();
    scored.sort();
    scored.into_iter().map(|(_, _, i)| i).collect()
}

fn fit(word: &str, text: &str) -> Option<Fit> {
    let tokens: Vec<&str> = text
        .split(|c: char| !c.is_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.iter().any(|t| t.starts_with(word)) {
        return Some(Fit::WordStart);
    }
    if word.chars().count() >= 2 && initials(word, &tokens) {
        return Some(Fit::Initials);
    }
    text.contains(word).then_some(Fit::Inside)
}

/// Whether `word` is the first letters of consecutive tokens.
fn initials(word: &str, tokens: &[&str]) -> bool {
    let letters: Vec<char> = word.chars().collect();
    tokens
        .windows(letters.len())
        .any(|run| run.iter().zip(&letters).all(|(t, c)| t.starts_with(*c)))
}

/// One keystroke of a binding as the menu shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stroke<'a> {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: &'a str,
}

/// A binding as people read it: `Ctrl+K`, `E F`, `Shift+Alt+↑`.
pub fn key_label(strokes: &[Stroke]) -> String {
    strokes
        .iter()
        .map(|s| {
            let mut out = String::new();
            if s.control {
                out.push_str("Ctrl+");
            }
            if s.shift {
                out.push_str("Shift+");
            }
            if s.alt {
                out.push_str("Alt+");
            }
            out.push_str(&key_name(s.key));
            out
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn key_name(key: &str) -> String {
    match key {
        "up" => "↑".into(),
        "down" => "↓".into(),
        "left" => "←".into(),
        "right" => "→".into(),
        "enter" => "Enter".into(),
        "escape" => "Esc".into(),
        "backspace" => "Backspace".into(),
        "delete" => "Del".into(),
        "space" => "Space".into(),
        "tab" => "Tab".into(),
        "pageup" => "PgUp".into(),
        "pagedown" => "PgDn".into(),
        k if k.chars().count() == 1 => k.to_uppercase(),
        k => {
            let mut c = k.chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MENU: [(&str, &str); 6] = [
        ("Go to today", "now"),
        ("Go to date…", "jump"),
        ("Show time zones", "clock"),
        ("Travel to a time zone", ""),
        ("Delete the selected events", "remove"),
        ("Duplicate the selected events", "copy"),
    ];

    fn titles(q: &str) -> Vec<&'static str> {
        rank(q, &MENU).into_iter().map(|i| MENU[i].0).collect()
    }

    #[test]
    fn nothing_typed_keeps_the_menu_order() {
        assert_eq!(rank("  ", &MENU), (0..MENU.len()).collect::<Vec<_>>());
    }

    #[test]
    fn starts_of_words_then_initials_then_inside() {
        assert_eq!(titles("go dat"), ["Go to date…"]);
        assert_eq!(titles("gtd"), ["Go to date…"]);
        assert_eq!(titles("zone"), ["Show time zones", "Travel to a time zone"]);
        // "ate" is inside "date" and "duplicate" only.
        assert_eq!(
            titles("ate"),
            ["Go to date…", "Duplicate the selected events"]
        );
        assert!(titles("xyz").is_empty());
    }

    #[test]
    fn a_title_match_beats_a_keyword_match() {
        let items = [("Remove a calendar", ""), ("Delete the event", "remove")];
        let order: Vec<usize> = rank("remove", &items);
        assert_eq!(order, [0, 1]);
        assert_eq!(titles("copy"), ["Duplicate the selected events"]);
    }

    #[test]
    fn keys_read_as_people_write_them() {
        let s = |control, alt, shift, key| Stroke {
            control,
            alt,
            shift,
            key,
        };
        assert_eq!(key_label(&[s(true, false, false, "k")]), "Ctrl+K");
        assert_eq!(
            key_label(&[s(false, false, false, "e"), s(false, false, true, "y")]),
            "E Shift+Y"
        );
        assert_eq!(key_label(&[s(false, true, true, "up")]), "Shift+Alt+↑");
        assert_eq!(key_label(&[s(false, false, false, "escape")]), "Esc");
        assert_eq!(key_label(&[s(false, false, false, "f12")]), "F12");
    }
}
