//! Address suggestions while a location is typed, from Mapy.com's
//! `suggest` (REST API v1, `https://api.mapy.com/v1/suggest`).
//!
//! Only the typed text leaves the machine, with the API key in the
//! `X-Mapy-Api-Key` header (never in the URL). The key is compiled in from
//! `CALZERO_MAPY_API_KEY` (the build environment, `tools/dev/with-oauth.sh`); a build
//! without it suggests nothing and the location field works as before.
//! Opening a location in maps needs none of this (`view::panel::
//! location_link`).

use serde_json::Value;

use crate::http;

/// The Mapy.com API key this build carries, if any.
pub const API_KEY: Option<&str> = option_env!("CALZERO_MAPY_API_KEY");

const SUGGEST_URL: &str = "https://api.mapy.com/v1/suggest";

/// How many suggestions are asked for (the API allows up to 15).
pub const LIMIT: usize = 6;

/// The shortest text worth asking about.
pub const MIN_QUERY_CHARS: usize = 3;

/// The longest query the API takes.
const MAX_QUERY_CHARS: usize = 150;

/// The languages the API names places in.
const LANGUAGES: [&str; 14] = [
    "cs", "de", "el", "en", "es", "fr", "it", "nl", "pl", "pt", "ru", "sk", "tr", "uk",
];

/// One suggested place.
#[derive(Debug, Clone, PartialEq)]
pub struct Place {
    /// The place itself: `Týnská ulička 610/7`, `Rudolfinum`.
    pub name: String,
    /// What kind of place, in the API's words: `Adresa`, `Koncertní sál`.
    pub label: String,
    /// Where it is: `Praha 1 - Staré Město, Česko`.
    pub location: Option<String>,
    /// The postal code, for addresses where the API has one.
    pub zip: Option<String>,
}

impl Place {
    /// What goes into the event's location: the place and where it is,
    /// as Google Maps finds it again (`E G`).
    pub fn text(&self) -> String {
        match &self.location {
            Some(location) if !location.is_empty() => format!("{}, {location}", self.name),
            _ => self.name.clone(),
        }
    }
}

/// Why no suggestions came.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The key was refused (401, 403).
    Key,
    /// Too many requests, or this month's free credits are used up (429).
    Limit,
    /// The service answered something else, or could not be reached.
    Service(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Key => f.write_str("Mapy.com refused the API key"),
            Error::Limit => f.write_str("Mapy.com's limit is reached for now"),
            Error::Service(why) => write!(f, "Mapy.com: {why}"),
        }
    }
}

/// The text to ask about, or `None` when it is too short to suggest
/// anything useful, or holds a link (a call with its passcode, a page),
/// which is no place and must not leave the machine.
pub fn query_of(typed: &str) -> Option<String> {
    let words: Vec<&str> = typed.split_whitespace().collect();
    let query = words.join(" ");
    if query.chars().count() < MIN_QUERY_CHARS || words.iter().any(|w| is_link(w)) {
        return None;
    }
    Some(query.chars().take(MAX_QUERY_CHARS).collect())
}

/// A word that is an address on the web: with a scheme, `www.`, or a
/// host followed by a path or a query (`zoom.us/j/1?pwd=…`).
fn is_link(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    if lower.contains("://") || lower.starts_with("www.") {
        return true;
    }
    let host_end = lower.find(['/', '?']).unwrap_or(lower.len());
    let host = &lower[..host_end];
    host_end < lower.len()
        && host.contains('.')
        && host
            .rsplit('.')
            .next()
            .is_some_and(|tld| tld.len() >= 2 && tld.chars().all(|c| c.is_ascii_alphabetic()))
}

/// The API's language for a POSIX locale (`cs_CZ.UTF-8`), English when it
/// has none of its own for it.
pub fn language(locale: Option<&str>) -> &'static str {
    let code = locale
        .and_then(|l| l.split(['_', '.', '@']).next())
        .map(str::to_ascii_lowercase);
    LANGUAGES
        .iter()
        .find(|l| code.as_deref() == Some(**l))
        .copied()
        .unwrap_or("en")
}

/// The user's language for place names, from the environment.
pub fn user_language() -> &'static str {
    let locale = ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|v| std::env::var(v).ok().filter(|s| !s.is_empty() && s != "C"));
    language(locale.as_deref())
}

/// The suggest request for `query` in `lang`.
pub fn suggest_url(query: &str, lang: &str) -> String {
    let params = form_urlencoded::Serializer::new(String::new())
        .append_pair("query", query)
        .append_pair("lang", lang)
        .append_pair("limit", &LIMIT.to_string())
        .finish();
    format!("{SUGGEST_URL}?{params}")
}

/// The places in a suggest answer, in its order; entries without a name
/// are left out.
pub fn parse(body: &Value) -> Vec<Place> {
    let text = |item: &Value, key: &str| {
        item.get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    body.get("items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(Place {
                        name: text(item, "name")?,
                        label: text(item, "label").unwrap_or_default(),
                        location: text(item, "location"),
                        zip: text(item, "zip"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Reads an answer: its places, or why there are none.
pub fn read(status: u16, body: &str) -> Result<Vec<Place>, Error> {
    match status {
        200 => serde_json::from_str::<Value>(body)
            .map(|v| parse(&v))
            .map_err(|_| Error::Service("an answer it could not read".into())),
        401 | 403 => Err(Error::Key),
        429 => Err(Error::Limit),
        other => Err(Error::Service(format!("status {other}"))),
    }
}

/// Asks Mapy.com for places matching `query`, off the calling thread.
pub async fn suggest(key: &str, query: &str, lang: &str) -> Result<Vec<Place>, Error> {
    let reply = http::get_with_header(suggest_url(query, lang), "X-Mapy-Api-Key", key.to_owned())
        .await
        .map_err(|e| Error::Service(e.to_string()))?;
    read(reply.status, &reply.body)
}

/// The suggestions under the location field, and the one chosen with the
/// arrows.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Suggestions {
    pub places: Vec<Place>,
    pub at: Option<usize>,
}

impl Suggestions {
    pub fn new(places: Vec<Place>) -> Self {
        Self { places, at: None }
    }

    /// `↑` (`by` < 0) or `↓`: the next one, round; the first `↓` takes
    /// the first, the first `↑` the last. False when there is none.
    pub fn step(&mut self, by: isize) -> bool {
        let n = self.places.len() as isize;
        if n == 0 {
            return false;
        }
        let next = match self.at {
            Some(at) => (at as isize + by).rem_euclid(n),
            None if by < 0 => n - 1,
            None => 0,
        };
        self.at = Some(next as usize);
        true
    }

    /// The chosen place.
    pub fn chosen(&self) -> Option<&Place> {
        self.places.get(self.at?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The example answer from the API's OpenAPI description.
    fn answer() -> Value {
        json!({"items": [{
            "name": "Týnská ulička 610/7",
            "label": "Adresa",
            "position": {"lon": 14.42212, "lat": 50.08861},
            "type": "regional.address",
            "location": "Praha 1 - Staré Město, Česko",
            "regionalStructure": [{"name": "610/7", "type": "regional.address"}],
            "zip": "15000",
            "bbox": [14.22, 49.94, 14.70, 50.17]
        }, {
            "name": "Rudolfinum",
            "label": "Koncertní sál",
            "position": {"lon": 14.415, "lat": 50.09},
            "type": "poi",
            "regionalStructure": [{"name": "Praha", "type": "regional.municipality"}]
        }, {
            "label": "nameless",
            "position": {"lon": 0, "lat": 0},
            "type": "poi",
            "regionalStructure": []
        }]})
    }

    #[test]
    fn an_answer_reads_as_places_with_the_text_for_the_field() {
        let places = parse(&answer());
        assert_eq!(places.len(), 2, "a nameless entry is left out");
        assert_eq!(
            places[0].text(),
            "Týnská ulička 610/7, Praha 1 - Staré Město, Česko"
        );
        assert_eq!(places[0].zip.as_deref(), Some("15000"));
        assert_eq!(
            places[1].text(),
            "Rudolfinum",
            "no locality: the name alone"
        );
        assert_eq!(places[1].label, "Koncertní sál");
    }

    #[test]
    fn statuses_say_why_nothing_came() {
        assert_eq!(read(200, &answer().to_string()).map(|p| p.len()), Ok(2));
        assert_eq!(read(401, ""), Err(Error::Key));
        assert_eq!(read(403, ""), Err(Error::Key));
        assert_eq!(read(429, ""), Err(Error::Limit));
        assert!(matches!(read(500, ""), Err(Error::Service(_))));
        assert!(matches!(read(200, "<html>"), Err(Error::Service(_))));
        assert_eq!(read(200, "{}"), Ok(Vec::new()));
    }

    #[test]
    fn only_a_place_worth_asking_about_is_asked() {
        assert_eq!(query_of("  Dejvická   1 "), Some("Dejvická 1".into()));
        assert_eq!(query_of("Pr"), None, "too short");
        assert_eq!(query_of("https://teams.microsoft.com/l/x"), None, "a link");
        assert_eq!(
            query_of("Zoom zoom.us/j/123?pwd=abc"),
            None,
            "a call's passcode"
        );
        assert_eq!(query_of("meet.google.com/abc-defg-hij"), None);
        assert_eq!(query_of("www.rudolfinum.cz"), None);
        assert_eq!(
            query_of("Vítězná 1/2, Praha").as_deref(),
            Some("Vítězná 1/2, Praha"),
            "a house number with a slash is an address"
        );
        assert_eq!(query_of("Café 3.5/5").as_deref(), Some("Café 3.5/5"));
        assert_eq!(query_of(&"a".repeat(400)).map(|q| q.len()), Some(150));
    }

    #[test]
    fn the_request_carries_the_query_and_never_the_key() {
        let url = suggest_url("Václavské náměstí 1, Praha", "cs");
        assert_eq!(
            url,
            "https://api.mapy.com/v1/suggest?query=V%C3%A1clavsk%C3%A9+n%C3%A1m%C4%9Bst%C3%AD+1%2C+Praha&lang=cs&limit=6"
        );
        assert!(!url.contains("apikey"));
    }

    #[test]
    fn the_language_follows_the_locale() {
        assert_eq!(language(Some("cs_CZ.UTF-8")), "cs");
        assert_eq!(language(Some("de_DE@euro")), "de");
        assert_eq!(language(Some("ja_JP.UTF-8")), "en", "not offered: English");
        assert_eq!(language(None), "en");
    }

    #[test]
    fn the_arrows_go_round_the_suggestions() {
        let mut s = Suggestions::new(parse(&answer()));
        assert!(s.chosen().is_none());
        assert!(s.step(1));
        assert_eq!(
            s.chosen().map(|p| p.name.as_str()),
            Some("Týnská ulička 610/7")
        );
        s.step(1);
        s.step(1);
        assert_eq!(s.at, Some(0), "round");
        let mut up = Suggestions::new(parse(&answer()));
        up.step(-1);
        assert_eq!(up.at, Some(1), "the first ↑ takes the last");
        assert!(!Suggestions::default().step(1), "none to choose");
    }
}
