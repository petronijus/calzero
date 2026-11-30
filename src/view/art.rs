//! The illustration over an event's card: which one, from what Google says
//! the event is (`eventType`) and else from the words of its title, in
//! English, Czech and German. The pictures are calzero's own
//! (`assets/events/`); a title with none of the words has none.

use super::search::fold;

/// An illustration, by the name of its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Art(&'static str);

impl Art {
    pub fn name(self) -> &'static str {
        self.0
    }
}

/// Every illustration and the words for it, the more telling first: the
/// first that has a word of the title is it. A `*` ends a word's beginning,
/// a space makes a phrase.
#[rustfmt::skip]
const WORDS: [(&str, &[&str]); 42] = [
    ("birthday", &["birthday", "bday", "b day", "narozen*", "narozky", "geburtstag*"]),
    ("wedding", &["wedding", "svatb*", "svateb*", "hochzeit*"]),
    ("christmas", &["christmas", "xmas", "vanoc*", "stedry den", "weihnacht*", "mikulas", "advent"]),
    ("flight", &["flight", "flights", "odlet*", "prilet*", "letiste", "airport", "boarding", "flug", "flughafen", "letenk*", "let do", "let z"]),
    ("train", &["train", "vlak", "vlakem", "zug", "bahn", "regiojet", "leo express", "pendolino"]),
    ("hotel", &["hotel", "hostel", "airbnb", "apartman", "ubytovani", "stay at", "pension", "unterkunft"]),
    ("holiday", &["public holiday", "public holidays", "statni svatek", "feiertag", "bank holiday", "silvestr", "new year", "new years", "novy rok", "ohnostroj*", "fireworks"]),
    ("vacation", &["vacation", "vacations", "holidays", "dovolen*", "urlaub", "out of office", "ooo", "pto", "day off", "volno", "annual leave"]),
    ("concert", &["concert", "koncert*", "piano", "klavir*", "filharmoni*", "symphon*", "symfon*", "opera", "opery", "operu", "rudolfinum", "violin", "cello", "recital", "orchestr*", "konzert", "quartet", "kvartet*"]),
    ("theatre", &["theatre", "theater", "divadl*", "premier*", "ballet", "balet", "musical", "muzikal"]),
    ("cinema", &["cinema", "kino", "kina", "kine", "movie", "movies", "film", "filmy", "imax"]),
    ("gig", &["festival", "gig", "live music", "kapela"]),
    ("museum", &["museum", "muze*", "gallery", "galeri*", "vystav*", "exhibition", "vernisaz*", "ausstellung"]),
    ("yoga", &["yoga", "jog*", "pilates", "meditac*", "meditation"]),
    ("gym", &["gym", "fitness", "posilovn*", "workout", "crossfit", "trenink", "cviceni", "cvicme", "fitko"]),
    ("run", &["running", "jogging", "behani", "marathon", "maraton", "pulmaraton", "parkrun"]),
    ("bike", &["bike", "cycling", "na kole", "cyklo*", "fahrrad*", "bicycle", "cyklovylet"]),
    ("ski", &["ski", "skiing", "lyze", "lyzovani", "lyzak", "snowboard*", "bezky"]),
    ("swim", &["swim", "swimming", "plavani", "bazen", "schwimmen", "aquapark"]),
    ("ball", &["tennis", "tenis", "football", "fotbal", "soccer", "volejbal", "volleyball", "badminton", "squash", "padel", "basketball", "hokej", "hockey", "golf", "florbal", "ping pong"]),
    ("hike", &["hike", "hiking", "vylet", "vyslap", "camping", "stanovani", "wandern"]),
    ("dentist", &["dentist", "zubar*", "stomatolog*", "zahnarzt", "dentalni"]),
    ("doctor", &["doctor", "doktor*", "lekar*", "ordinac*", "nemocnic*", "hospital", "ockovani", "vaccination", "physio", "fyzio*", "massage", "masaz*", "arzt", "therapy", "terapie", "ortoped*", "preventivni prohlidka"]),
    ("haircut", &["haircut", "kadern*", "barber", "strihani", "holic", "friseur", "hairdresser", "kosmetika", "manikura"]),
    ("pet", &["vet", "veterinar*", "pes", "psa", "pejsek", "kocka", "kocky", "kocicky", "venceni", "tierarzt"]),
    ("cleaning", &["cleaning", "uklid", "uklizecka", "putzen"]),
    ("home", &["revize", "komin*", "cisteni kominu", "instalater", "plumber", "electrician", "elektrikar", "oprava", "opravar", "repair", "rekonstrukce", "malir", "handwerker", "stehovani", "kotel", "kotle"]),
    ("shopping", &["shopping", "nakup*", "nakoupit", "einkaufen", "ikea", "groceries"]),
    ("bill", &["invoice", "faktura", "faktury", "zaplatit", "splatnost", "dane", "taxes", "steuer*", "vypoved", "najem", "pojisteni", "insurance", "povinneho ruceni", "povinne ruceni"]),
    ("car", &["auto", "car service", "stk", "pneuservis", "autoservis", "roadtrip", "road trip", "prezuti"]),
    ("cooking", &["cooking", "vareni", "grilovani", "bbq", "peceni", "kochen", "kimchi"]),
    ("coffee", &["coffee", "kafe", "kava", "kavu", "kaffee", "kaficko"]),
    ("drinks", &["drinks", "beer", "beers", "pivo", "piva", "pivko", "hospod*", "wine", "vino", "happy hour", "cocktail*", "bier"]),
    ("dinner", &["dinner", "vecere", "veceri", "lunch", "obed", "breakfast", "snidane", "brunch", "restaurant", "restaurac*", "abendessen", "mittagessen", "mittag"]),
    ("party", &["party", "oslav*", "vecirek", "mejdan", "housewarming", "kolaudac*", "feier"]),
    ("family", &["family", "rodin*", "deti", "kids", "skolk*", "tridni schuzky", "playground", "hriste", "kindergarten", "hlidani"]),
    ("learn", &["course", "kurz*", "workshop", "lesson", "lekce", "webinar", "seminar", "skoleni", "exam", "zkouska", "lecture", "prednask*", "konferenc*", "conference", "schulung"]),
    ("reading", &["book club", "reading", "cteni", "knihovna", "library"]),
    ("interview", &["interview", "interviews", "pohovor", "vorstellungsgesprach"]),
    ("launch", &["launch", "go live", "golive", "kickoff", "kick off"]),
    ("focus", &["focus time", "focus", "deep work", "no meetings", "heads down"]),
    ("office", &["in the office", "office day", "home office", "homeoffice", "v kancelari", "im buro", "wfh"]),
];

/// What an emoji in a title says, where no word does.
const EMOJI: &[(&str, &str)] = &[
    ("flight", "✈🛫🛬🛩"),
    ("train", "🚆🚄🚅🚂🚇"),
    ("hotel", "🏨"),
    ("vacation", "🌴🏖"),
    ("birthday", "🎂"),
    ("wedding", "💒💍"),
    ("christmas", "🎄"),
    ("yoga", "🧘"),
    ("dentist", "🦷"),
    ("ski", "⛷🎿🏂"),
    ("coffee", "☕"),
    ("drinks", "🍺🍻🍷"),
];

/// More words for time off, without an illustration of their own.
const TIME_OFF: &[&str] = &["days off", "sick", "sick leave", "nemocensk*", "krank*"];

/// The illustration of an event titled `title`, of Google's `event_type`.
pub fn of(title: &str, event_type: Option<&str>) -> Option<Art> {
    match event_type {
        Some("outOfOffice") => return Some(Art("vacation")),
        Some("birthday") => return Some(Art("birthday")),
        Some("focusTime") => return Some(Art("focus")),
        Some("workingLocation") => return Some(Art("office")),
        _ => {}
    }
    let folded = fold(title);
    let words: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    WORDS
        .iter()
        .find(|(_, list)| list.iter().any(|w| says(&words, w)))
        .map(|(name, _)| *name)
        .or_else(|| {
            EMOJI
                .iter()
                .find(|(_, set)| title.chars().any(|c| set.contains(c)))
                .map(|(name, _)| *name)
        })
        .or_else(|| flies(title).then_some("flight"))
        .map(Art)
}

/// A way with a flight's number: `Praha → London (EZY2662)`.
fn flies(title: &str) -> bool {
    let way = ["→", "->", "➔", "➝"].iter().any(|a| title.contains(a));
    way && title.split(|c: char| !c.is_alphanumeric()).any(|word| {
        let code = word.trim_end_matches(|c: char| c.is_ascii_digit());
        let digits = word.len() - code.len();
        (2..=3).contains(&code.len())
            && code.chars().all(|c| c.is_ascii_uppercase())
            && (3..=4).contains(&digits)
    })
}

/// Whether `title` says its event is time off, whatever else it names.
pub fn is_time_off(title: &str) -> bool {
    let folded = fold(title);
    let words: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    WORDS
        .iter()
        .filter(|(name, _)| *name == "vacation")
        .flat_map(|(_, list)| list.iter())
        .chain(TIME_OFF)
        .any(|w| says(&words, w))
}

/// Every illustration there is.
pub fn all() -> impl Iterator<Item = Art> {
    WORDS.iter().map(|(name, _)| Art(name))
}

/// Whether `words` hold `what`: a word, a beginning (`*`) or a phrase.
fn says(words: &[&str], what: &str) -> bool {
    let parts: Vec<&str> = what.split(' ').collect();
    words.windows(parts.len()).any(|at| {
        at.iter()
            .zip(&parts)
            .all(|(word, part)| match part.strip_suffix('*') {
                Some(start) => word.starts_with(start),
                None => word == part,
            })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(title: &str) -> Option<&'static str> {
        of(title, None).map(Art::name)
    }

    #[test]
    fn time_off_is_told_by_its_name() {
        for title in [
            "vacation",
            "Day off",
            "Dovolená v Itálii",
            "Urlaub",
            "✈️ Flight, vacation",
            "Days off",
            "Sick",
        ] {
            assert!(is_time_off(title), "{title}");
        }
        for title in ["Public holiday", "Offsite", "Vaccination", "Office day"] {
            assert!(!is_time_off(title), "{title}");
        }
    }

    #[test]
    fn titles_in_three_languages_have_their_illustration() {
        for (title, art) in [
            ("🎉 Jochen F. bday 🎂", "birthday"),
            ("Běla narozky", "birthday"),
            ("Flight to London (OK 650)", "flight"),
            ("✈️ Praha → Londýn Luton (EZY2662)", "flight"),
            ("Praha → Londýn Luton (EZY2662)", "flight"),
            ("🎂 Alex", "birthday"),
            ("Odlet Praha", "flight"),
            ("Stay at The Z Hotel Trafalgar", "hotel"),
            ("Dovolenka", "vacation"),
            ("vacation", "vacation"),
            ("Urlaub", "vacation"),
            ("national gallery", "museum"),
            ("Jóga", "yoga"),
            ("Zubař", "dentist"),
            ("Revize kotle Růžová po roce", "home"),
            ("Výpověď povinného ručení", "bill"),
            ("Alex in the office", "office"),
            ("Kurz facilitace", "learn"),
            ("Virtual Interview - Senior Product Designer", "interview"),
            ("Piano", "concert"),
            ("S Ivanem v kině", "cinema"),
            ("Večeře s Bělou", "dinner"),
            ("Christmas party", "christmas"),
            ("Public holidays", "holiday"),
        ] {
            assert_eq!(name(title), Some(art), "{title}");
        }
    }

    #[test]
    fn plain_meetings_have_none() {
        for title in [
            "",
            "Audi AMT Daily",
            "VWA GSL Sprint Planning",
            "hi leadership - let's meet",
            "Alex x Flo",
            "Dry run",
            "Carpet review",
            "Partying?",
            "Barcelona sync",
        ] {
            assert_eq!(name(title), None, "{title}");
        }
    }

    #[test]
    fn googles_own_kinds_come_first() {
        assert_eq!(
            of("Dentist", Some("outOfOffice")).map(Art::name),
            Some("vacation")
        );
        assert_eq!(of("x", Some("focusTime")).map(Art::name), Some("focus"));
        assert_eq!(of("x", Some("default")), None);
    }

    #[test]
    fn words_are_as_titles_are_folded() {
        let mut seen = std::collections::HashSet::new();
        for (art, list) in WORDS {
            assert!(seen.insert(art), "{art} twice");
            for w in list {
                assert_eq!(fold(w.trim_end_matches('*')), w.trim_end_matches('*'));
            }
        }
    }
}
