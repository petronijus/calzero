//! The event panel's logic, without a window: every field of an event as
//! the panel shows it ([`Details::of`]), and the change Google gets when
//! one field is edited (one patch per field, so an edit never sends back
//! fields the user did not touch).
//!
//! Lists Google replaces whole (`attendees`, reminder `overrides`) are
//! rebuilt from the stored JSON, so what the panel does not show (a
//! guest's comment, a room, a response) goes back as it was.

use jiff::civil::{Date, Time, Weekday};
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan};
use serde_json::{Map, Value, json};

use crate::event::EventTime;
use crate::recurrence::Recurrence;

/// The colours Google offers for an event (`colorId` 1 to 11), with the
/// names its own clients use.
pub const EVENT_COLORS: [(&str, &str, u32); 11] = [
    ("1", "Lavender", 0x7986cb),
    ("2", "Sage", 0x33b679),
    ("3", "Grape", 0x8e24aa),
    ("4", "Flamingo", 0xe67c73),
    ("5", "Banana", 0xf6bf26),
    ("6", "Tangerine", 0xf4511e),
    ("7", "Peacock", 0x039be5),
    ("8", "Graphite", 0x616161),
    ("9", "Blueberry", 0x3f51b5),
    ("10", "Basil", 0x0b8043),
    ("11", "Tomato", 0xd50000),
];

/// The RGB of an event colour id.
pub fn event_color(id: &str) -> Option<u32> {
    EVENT_COLORS.iter().find(|(i, _, _)| *i == id).map(|c| c.2)
}

/// One invited person (or room).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Guest {
    pub email: String,
    pub name: Option<String>,
    /// `needsAction`, `accepted`, `declined`, `tentative`.
    pub response: String,
    pub organizer: bool,
    /// The calendar the event is shown from.
    pub is_self: bool,
    pub optional: bool,
    pub resource: bool,
    /// The note they gave with their answer.
    pub comment: Option<String>,
}

/// Who sees the event's details.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visibility {
    Default,
    Public,
    Private,
}

impl Visibility {
    pub fn as_str(self) -> &'static str {
        match self {
            Visibility::Default => "default",
            Visibility::Public => "public",
            Visibility::Private => "private",
        }
    }

    /// The next one, for a key that cycles through them.
    pub fn next(self) -> Self {
        match self {
            Visibility::Default => Visibility::Public,
            Visibility::Public => Visibility::Private,
            Visibility::Private => Visibility::Default,
        }
    }
}

/// When the event reminds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reminders {
    /// The calendar's default reminders.
    Default,
    /// These, as `(method, minutes before)`; empty: none.
    These(Vec<(String, i64)>),
}

/// Every field of an event the panel shows.
#[derive(Debug, Clone, PartialEq)]
pub struct Details {
    pub title: String,
    pub description: String,
    pub location: String,
    pub guests: Vec<Guest>,
    /// The video call's join link: the event's call, else a call link in
    /// its location or description.
    pub join: Option<String>,
    /// The event has a call of its own (`conferenceData`, `hangoutLink`),
    /// not just a link in its text: only that one can be removed.
    pub conference: bool,
    /// A video call is being set up (Google answers it asynchronously).
    pub conference_pending: bool,
    pub reminders: Reminders,
    /// Shown as busy (`transparency` opaque).
    pub busy: bool,
    pub visibility: Visibility,
    pub color: Option<String>,
    /// `RRULE`/`RDATE`/`EXDATE` lines (a series' master).
    pub recurrence: Vec<String>,
    /// Attached links: `(title, url)`.
    pub links: Vec<(String, String)>,
    /// The event in Google Calendar.
    pub web: Option<String>,
}

impl Details {
    /// Read leniently: a field that is missing or odd reads as empty.
    pub fn of(raw: &Value) -> Self {
        let text = |k: &str| {
            raw.get(k)
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned()
        };
        let flag = |v: &Value, k: &str| v.get(k).and_then(Value::as_bool) == Some(true);
        let guests = raw
            .get("attendees")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|a| {
                        Some(Guest {
                            email: a.get("email")?.as_str()?.to_owned(),
                            name: a
                                .get("displayName")
                                .and_then(Value::as_str)
                                .map(str::to_owned),
                            response: a
                                .get("responseStatus")
                                .and_then(Value::as_str)
                                .unwrap_or("needsAction")
                                .to_owned(),
                            organizer: flag(a, "organizer"),
                            is_self: flag(a, "self"),
                            optional: flag(a, "optional"),
                            resource: flag(a, "resource"),
                            comment: a
                                .get("comment")
                                .and_then(Value::as_str)
                                .map(str::trim)
                                .filter(|c| !c.is_empty())
                                .map(str::to_owned),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let conference = raw.get("conferenceData").filter(|c| !c.is_null());
        let has_conference = conference.is_some() || raw.get("hangoutLink").is_some();
        let join = raw
            .get("hangoutLink")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or_else(|| {
                conference?
                    .get("entryPoints")?
                    .as_array()?
                    .iter()
                    .find(|e| e.get("entryPointType").and_then(Value::as_str) == Some("video"))?
                    .get("uri")?
                    .as_str()
                    .map(str::to_owned)
            })
            // Anyone can send an event: only a web link is a call to open.
            .filter(|u| u.starts_with("https://"))
            .or_else(|| call_link(&text("location")))
            .or_else(|| call_link(&text("description")));
        let conference_pending = conference
            .and_then(|c| c.get("createRequest"))
            .and_then(|r| r.get("status"))
            .and_then(|s| s.get("statusCode"))
            .and_then(Value::as_str)
            == Some("pending");
        let reminders = match raw.get("reminders") {
            Some(r) if r.get("useDefault").and_then(Value::as_bool) == Some(false) => {
                Reminders::These(
                    r.get("overrides")
                        .and_then(Value::as_array)
                        .map(|list| {
                            list.iter()
                                .filter_map(|o| {
                                    Some((
                                        o.get("method")?.as_str()?.to_owned(),
                                        o.get("minutes")?.as_i64()?,
                                    ))
                                })
                                .collect()
                        })
                        .unwrap_or_default(),
                )
            }
            _ => Reminders::Default,
        };
        let links = raw
            .get("attachments")
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(|a| {
                        let url = a.get("fileUrl")?.as_str()?.to_owned();
                        let title = a
                            .get("title")
                            .and_then(Value::as_str)
                            .map(str::to_owned)
                            .unwrap_or_else(|| url.clone());
                        Some((title, url))
                    })
                    .collect()
            })
            .unwrap_or_default();
        Details {
            title: text("summary"),
            description: text("description"),
            location: text("location"),
            guests,
            join,
            conference: has_conference,
            conference_pending,
            reminders,
            busy: raw.get("transparency").and_then(Value::as_str) != Some("transparent"),
            visibility: match raw.get("visibility").and_then(Value::as_str) {
                Some("public") => Visibility::Public,
                Some("private" | "confidential") => Visibility::Private,
                _ => Visibility::Default,
            },
            color: raw
                .get("colorId")
                .and_then(Value::as_str)
                .map(str::to_owned),
            recurrence: raw
                .get("recurrence")
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            links,
            web: raw
                .get("htmlLink")
                .and_then(Value::as_str)
                .map(str::to_owned),
        }
    }

    /// The account's own answer, when it is invited.
    pub fn own_response(&self) -> Option<&str> {
        self.guests
            .iter()
            .find(|g| g.is_self)
            .map(|g| g.response.as_str())
    }

    /// How the people invited have answered, as the panel heads its guest
    /// list: "4 guests · 2 yes · 1 no · 1 awaiting" (rooms not counted;
    /// an answer nobody gave is left out). `None` without guests.
    pub fn answers_summary(&self) -> Option<String> {
        let people: Vec<&Guest> = self.guests.iter().filter(|g| !g.resource).collect();
        if people.is_empty() {
            return None;
        }
        let count = |r: &str| people.iter().filter(|g| g.response == r).count();
        let awaiting = people.len() - count("accepted") - count("declined") - count("tentative");
        let mut parts = vec![format!(
            "{} {}",
            people.len(),
            if people.len() == 1 { "guest" } else { "guests" }
        )];
        for (n, word) in [
            (count("accepted"), "yes"),
            (count("declined"), "no"),
            (count("tentative"), "maybe"),
            (awaiting, "awaiting"),
        ] {
            if n > 0 {
                parts.push(format!("{n} {word}"));
            }
        }
        Some(parts.join(" · "))
    }

    /// Everyone to e-mail: the guests but the account and rooms.
    pub fn mail_to(&self) -> Vec<&str> {
        self.guests
            .iter()
            .filter(|g| !g.is_self && !g.resource)
            .map(|g| g.email.as_str())
            .collect()
    }
}

/// Video call services whose links are recognised in an event's location
/// and description: `(host, name)`. A host matches itself and its
/// subdomains (`us02web.zoom.us`).
pub const CALL_SERVICES: [(&str, &str); 10] = [
    ("meet.google.com", "Google Meet"),
    ("zoom.us", "Zoom"),
    ("zoom.com", "Zoom"),
    ("teams.microsoft.com", "Microsoft Teams"),
    ("teams.live.com", "Microsoft Teams"),
    ("webex.com", "Webex"),
    ("whereby.com", "Whereby"),
    ("around.co", "Around"),
    ("bluejeans.com", "BlueJeans"),
    ("doxy.me", "doxy.me"),
];

/// The first video call link in `text` (a location, a description; HTML
/// descriptions too), when its host is one of [`CALL_SERVICES`].
pub fn call_link(text: &str) -> Option<String> {
    let mut rest = text;
    while let Some(at) = rest.find("https://") {
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']'))
            .unwrap_or(tail.len());
        let url = tail[..end].trim_end_matches(['.', ',', ';']);
        if call_service(url).is_some() {
            return Some(url.to_owned());
        }
        rest = &tail[end.max(8)..];
    }
    None
}

/// Where the location of an event takes you (`E G`, a click on it): a
/// video call or a web address in it as itself, anything else, an
/// address or a place's name, as a Google Maps search. `None` for an empty
/// location.
pub fn location_link(location: &str) -> Option<String> {
    let location = location.split_whitespace().collect::<Vec<_>>().join(" ");
    if location.is_empty() {
        return None;
    }
    if let Some(call) = call_link(&location) {
        return Some(call);
    }
    let is_web = |s: &str| s.starts_with("https://") || s.starts_with("http://");
    if is_web(&location) && !location.contains(' ') {
        return Some(location);
    }
    let query: String = form_urlencoded::byte_serialize(location.as_bytes()).collect();
    Some(format!(
        "https://www.google.com/maps/search/?api=1&query={query}"
    ))
}

/// A Microsoft Teams join link in `text`, if any.
pub fn teams_link(text: &str) -> Option<String> {
    let link = call_link(text)?;
    (call_service(&link) == Some("Microsoft Teams")).then_some(link)
}

/// The field change that puts a Teams join link into an event, or takes one
/// out again (`join` is `None`). The link goes into the location while that
/// is free (empty or already a call link), else onto its own line at the end
/// of the description, so a physical location is never overwritten. Removing
/// it clears whichever field held it and leaves the rest intact.
pub fn teams_call_change(location: &str, description: &str, join: Option<&str>) -> Value {
    // The location is free only when it is empty or holds nothing but a call
    // link; a location that mixes an address with a link keeps its address.
    let trimmed = location.trim();
    let only_a_call = call_link(location).as_deref() == Some(trimmed);
    match join {
        Some(url) => {
            if trimmed.is_empty() || only_a_call {
                json!({ "location": url })
            } else {
                let body = strip_teams_lines(description);
                let body = body.trim_end();
                let joined = if body.is_empty() {
                    url.to_owned()
                } else {
                    format!("{body}\n{url}")
                };
                json!({ "description": joined })
            }
        }
        None => {
            let mut change = serde_json::Map::new();
            if let Some(url) = teams_link(location) {
                let left = if only_a_call {
                    String::new()
                } else {
                    strip_call_link(location, &url)
                };
                change.insert("location".into(), left.into());
            }
            if teams_link(description).is_some() {
                let left = strip_teams_lines(description).trim_end().to_owned();
                change.insert("description".into(), left.into());
            }
            Value::Object(change)
        }
    }
}

/// `description` without any line that holds a Teams link.
fn strip_teams_lines(description: &str) -> String {
    description
        .lines()
        .filter(|line| teams_link(line).is_none())
        .collect::<Vec<_>>()
        .join("\n")
}

/// `text` without `url` and without any separator (`/`, `|`, `·`, …) left
/// standing alone once it is gone, keeping the words around it.
fn strip_call_link(text: &str, url: &str) -> String {
    text.replace(url, " ")
        .split_whitespace()
        .filter(|w| {
            !w.chars()
                .all(|c| matches!(c, '/' | '|' | ',' | ';' | '-' | '·'))
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The service a call link belongs to.
pub fn call_service(url: &str) -> Option<&'static str> {
    let authority = url
        .strip_prefix("https://")?
        .split(['/', '?', '#'])
        .next()?;
    // A link anyone can put in an invitation: nothing that makes a
    // browser read another host than the one shown (`\` is a `/` to a
    // browser, `@` ends a user part, `%` hides either).
    if authority.contains(['\\', '@', '%']) || authority.is_empty() {
        return None;
    }
    let host = authority.to_ascii_lowercase();
    CALL_SERVICES
        .iter()
        .find(|(h, _)| host == *h || host.ends_with(&format!(".{h}")))
        .map(|(_, name)| *name)
}

/// A person's initials for an avatar: the first letters of the first and
/// last word of the name, else of the address's local part (`jana.novak`
/// is "JN"); upper case, at most two.
pub fn initials(name: Option<&str>, email: &str) -> String {
    let source = name
        .filter(|n| !n.trim().is_empty())
        .unwrap_or_else(|| email.split('@').next().unwrap_or(email));
    let words: Vec<&str> = source
        .split(|c: char| c.is_whitespace() || c == '.' || c == '_' || c == '-')
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .collect();
    let first = |w: &str| {
        w.chars()
            .next()
            .map(|c| c.to_uppercase().collect::<String>())
    };
    match words.as_slice() {
        [] => "?".into(),
        [one] => first(one).unwrap_or_default(),
        [a, .., b] => format!(
            "{}{}",
            first(a).unwrap_or_default(),
            first(b).unwrap_or_default()
        ),
    }
}

/// A hue for someone's avatar, the same for the same address every time
/// (0.0 to 1.0).
pub fn avatar_hue(email: &str) -> f32 {
    let hash = email
        .to_ascii_lowercase()
        .bytes()
        .fold(2166136261u32, |h, b| {
            (h ^ u32::from(b)).wrapping_mul(16777619)
        });
    (hash % 360) as f32 / 360.0
}

/// What a call is known by beside its service's name: Google Meet's code
/// (`ecb-wfus-cpw`), a Zoom meeting's number; `None` for anything else.
pub fn meeting_code(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://")?;
    let (host, path) = rest.split_once('/')?;
    let path = path.split(['?', '#']).next().unwrap_or("");
    let host = host.to_ascii_lowercase();
    if host == "meet.google.com" {
        let code = path.trim_end_matches('/');
        return (!code.is_empty() && !code.contains('/')).then(|| code.to_owned());
    }
    if host == "zoom.us" || host.ends_with(".zoom.us") {
        let id = path.strip_prefix("j/")?.trim_end_matches('/');
        return (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_owned());
    }
    None
}

/// How long something lasts, as the panel says it beside the times:
/// "30 min", "1h", "1h 30m", "2 days".
pub fn duration_label(minutes: i64) -> String {
    let m = minutes.max(0);
    if m >= 24 * 60 && m % (24 * 60) == 0 {
        let d = m / (24 * 60);
        return format!("{d} day{}", if d == 1 { "" } else { "s" });
    }
    match (m / 60, m % 60) {
        (0, m) => format!("{m} min"),
        (h, 0) => format!("{h}h"),
        (h, m) => format!("{h}h {m}m"),
    }
}

impl Details {
    /// The guests as the panel lists them: the organiser first, then the
    /// others in their order, rooms last; the account's own entry apart
    /// (it has its answer buttons). Indices into `guests`.
    pub fn people_order(&self) -> (Vec<usize>, Option<usize>) {
        let me = self.guests.iter().position(|g| g.is_self);
        let mut rest: Vec<usize> = (0..self.guests.len()).filter(|&i| Some(i) != me).collect();
        rest.sort_by_key(|&i| {
            let g = &self.guests[i];
            (!g.organizer, g.resource)
        });
        (rest, me)
    }
}

/// The guest list with `email` marked optional (or required again).
pub fn guest_optional(raw: &Value, email: &str, optional: bool) -> Value {
    let mut list = attendees(raw);
    for a in &mut list {
        if same_email(a, email) {
            if optional {
                a["optional"] = json!(true);
            } else if let Some(m) = a.as_object_mut() {
                m.remove("optional");
            }
        }
    }
    json!({"attendees": list})
}

/// `{field: text}`; an empty text clears the field.
pub fn text_change(field: &str, text: &str) -> Value {
    let mut m = Map::new();
    m.insert(field.to_owned(), json!(text.trim()));
    Value::Object(m)
}

/// The guest list with `email` added (`None` when it is not an e-mail
/// address or is invited already). The others stay as they were.
pub fn guest_added(raw: &Value, email: &str) -> Option<Value> {
    guest_added_as(raw, email, None)
}

/// [`guest_added`] with the name the suggestion showed (Google shows its
/// own when it knows the address).
pub fn guest_added_as(raw: &Value, email: &str, name: Option<&str>) -> Option<Value> {
    let email = email.trim();
    if !crate::people::is_email(email) {
        return None;
    }
    let mut list = attendees(raw);
    if list.iter().any(|a| same_email(a, email)) {
        return None;
    }
    // A first guest: the organiser comes onto the list too, as Google's
    // own clients do, so the event is not one without its owner.
    if list.is_empty()
        && let Some(organizer) = raw
            .get("organizer")
            .and_then(|o| o.get("email"))
            .and_then(Value::as_str)
    {
        list.push(json!({"email": organizer, "organizer": true, "responseStatus": "accepted"}));
    }
    let mut guest = json!({"email": email});
    if let Some(n) = name.map(str::trim).filter(|n| !n.is_empty()) {
        guest["displayName"] = json!(n);
    }
    list.push(guest);
    Some(json!({"attendees": list}))
}

/// The guest list without `email`.
pub fn guest_removed(raw: &Value, email: &str) -> Value {
    let list: Vec<Value> = attendees(raw)
        .into_iter()
        .filter(|a| !same_email(a, email))
        .collect();
    json!({"attendees": list})
}

/// The account's answer (`accepted`, `declined`, `tentative`) with an
/// optional note, on its own attendee entry. `None` when it is not
/// invited.
pub fn answered(raw: &Value, response: &str, note: Option<&str>) -> Option<Value> {
    let mut list = attendees(raw);
    let me = list
        .iter_mut()
        .find(|a| a.get("self").and_then(Value::as_bool) == Some(true))?;
    me["responseStatus"] = json!(response);
    match note.map(str::trim) {
        Some(n) if !n.is_empty() => me["comment"] = json!(n),
        Some(_) => {
            if let Some(m) = me.as_object_mut() {
                m.remove("comment");
            }
        }
        None => {}
    }
    Some(json!({"attendees": list}))
}

/// A Google Meet call for the event; `request_id` names the request (a
/// new one each time). Needs `conferenceDataVersion=1` on the write.
pub fn meet_added(request_id: &str) -> Value {
    json!({"conferenceData": {"createRequest": {
        "requestId": request_id,
        "conferenceSolutionKey": {"type": "hangoutsMeet"},
    }}})
}

/// No video call.
pub fn meet_removed() -> Value {
    json!({"conferenceData": null})
}

/// Reminders from text: `default`, `none`, or a list like `10m, 1h
/// email, 1d` (popup unless `email` follows). `None` when it is not
/// readable.
pub fn reminders_from(text: &str) -> Option<Value> {
    let text = text.trim().to_ascii_lowercase();
    match text.as_str() {
        "" | "default" => return Some(json!({"reminders": {"useDefault": true}})),
        "none" => return Some(json!({"reminders": {"useDefault": false, "overrides": []}})),
        _ => {}
    }
    let mut overrides = Vec::new();
    for part in text.split(',') {
        let mut words = part.split_whitespace();
        let amount = words.next()?;
        let method = match words.next() {
            None | Some("popup") => "popup",
            Some("email" | "e-mail" | "mail") => "email",
            Some(_) => return None,
        };
        if words.next().is_some() {
            return None;
        }
        let (number, unit) = amount.split_at(amount.find(|c: char| !c.is_ascii_digit())?);
        let n: i64 = number.parse().ok()?;
        let minutes = match unit {
            "m" | "min" => n,
            "h" => n * 60,
            "d" => n * 60 * 24,
            "w" => n * 60 * 24 * 7,
            _ => return None,
        };
        // Google takes up to four weeks before, five reminders.
        if !(0..=40_320).contains(&minutes) {
            return None;
        }
        overrides.push(json!({"method": method, "minutes": minutes}));
    }
    if overrides.len() > 5 {
        return None;
    }
    Some(json!({"reminders": {"useDefault": false, "overrides": overrides}}))
}

/// Reminders as the panel writes them back into its field.
pub fn reminders_text(r: &Reminders) -> String {
    match r {
        Reminders::Default => "default".into(),
        Reminders::These(list) if list.is_empty() => "none".into(),
        Reminders::These(list) => list
            .iter()
            .map(|(method, minutes)| {
                let amount = match minutes {
                    m if m % (60 * 24 * 7) == 0 && *m > 0 => format!("{}w", m / (60 * 24 * 7)),
                    m if m % (60 * 24) == 0 && *m > 0 => format!("{}d", m / (60 * 24)),
                    m if m % 60 == 0 && *m > 0 => format!("{}h", m / 60),
                    m => format!("{m}m"),
                };
                if method == "email" {
                    format!("{amount} email")
                } else {
                    amount
                }
            })
            .collect::<Vec<_>>()
            .join(", "),
    }
}

/// A calendar's default reminders (its list entry's `defaultReminders`)
/// from what is typed, in the words of an event's reminders field:
/// `10m, 1h email`; `none` (or nothing) for none. `default` means nothing
/// for a calendar: `None`, as anything else that does not read.
pub fn default_reminders_from(text: &str) -> Option<Value> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("default") {
        return None;
    }
    if text.is_empty() {
        return Some(json!([]));
    }
    reminders_from(text)?
        .pointer("/reminders/overrides")
        .cloned()
}

/// A calendar's default reminders as the settings show them (and take
/// them back): `10m, 1h email`, `none`.
pub fn default_reminders_text(list: &Value) -> String {
    let parsed: Vec<(String, i64)> = list
        .as_array()
        .map(|l| {
            l.iter()
                .filter_map(|r| {
                    Some((
                        r.get("method")?.as_str()?.to_owned(),
                        r.get("minutes")?.as_i64()?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    reminders_text(&Reminders::These(parsed))
}

/// Whether Google attaches `url` to an event: only Google Drive files
/// (checked live, 2026-11-16: another link is accepted and dropped).
pub fn is_drive_link(url: &str) -> bool {
    let url = url.trim();
    !url.contains(' ')
        && ["https://docs.google.com/", "https://drive.google.com/"]
            .iter()
            .any(|p| url.starts_with(p))
}

/// A Google Drive file attached to the event (`attachments`; needs
/// `supportsAttachments=true` on the write). `None` for what is not a
/// Drive link (see [`is_drive_link`]) or is attached already.
pub fn link_added(raw: &Value, url: &str) -> Option<Value> {
    let url = url.trim();
    if !is_drive_link(url) {
        return None;
    }
    let mut list: Vec<Value> = raw
        .get("attachments")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if list
        .iter()
        .any(|a| a.get("fileUrl").and_then(Value::as_str) == Some(url))
    {
        return None;
    }
    list.push(json!({"fileUrl": url, "title": url}));
    Some(json!({"attachments": list}))
}

/// The links without `url`.
pub fn link_removed(raw: &Value, url: &str) -> Value {
    let list: Vec<Value> = raw
        .get("attachments")
        .and_then(Value::as_array)
        .map(|l| {
            l.iter()
                .filter(|a| a.get("fileUrl").and_then(Value::as_str) != Some(url))
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    json!({"attachments": list})
}

/// How the event repeats, as the panel offers it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Repeat {
    Never,
    Daily,
    /// On the start's weekday.
    Weekly,
    /// Monday to Friday.
    Weekdays,
    /// On the start's day of the month.
    Monthly,
    /// On the start's date.
    Yearly,
}

impl Repeat {
    pub const ALL: [Repeat; 6] = [
        Repeat::Never,
        Repeat::Daily,
        Repeat::Weekly,
        Repeat::Weekdays,
        Repeat::Monthly,
        Repeat::Yearly,
    ];

    pub fn label(self, start: Date) -> String {
        match self {
            Repeat::Never => "Does not repeat".into(),
            Repeat::Daily => "Every day".into(),
            Repeat::Weekly => format!("Every week on {}", start.strftime("%A")),
            Repeat::Weekdays => "Every weekday (Monday to Friday)".into(),
            Repeat::Monthly => format!("Every month on day {}", start.day()),
            Repeat::Yearly => format!("Every year on {}", start.strftime("%-d %B")),
        }
    }

    /// The `recurrence` it sets for an event starting on `start`.
    pub fn lines(self, start: Date) -> Vec<String> {
        let day = |w: Weekday| match w {
            Weekday::Monday => "MO",
            Weekday::Tuesday => "TU",
            Weekday::Wednesday => "WE",
            Weekday::Thursday => "TH",
            Weekday::Friday => "FR",
            Weekday::Saturday => "SA",
            Weekday::Sunday => "SU",
        };
        let rule = match self {
            Repeat::Never => return Vec::new(),
            Repeat::Daily => "FREQ=DAILY".to_owned(),
            Repeat::Weekly => format!("FREQ=WEEKLY;BYDAY={}", day(start.weekday())),
            Repeat::Weekdays => "FREQ=WEEKLY;BYDAY=MO,TU,WE,TH,FR".to_owned(),
            Repeat::Monthly => format!("FREQ=MONTHLY;BYMONTHDAY={}", start.day()),
            Repeat::Yearly => format!(
                "FREQ=YEARLY;BYMONTH={};BYMONTHDAY={}",
                start.month(),
                start.day()
            ),
        };
        vec![format!("RRULE:{rule}")]
    }

    /// Which preset `lines` is, for an event starting on `start`; `None`
    /// for a rule of its own (the panel shows it as text).
    pub fn of(lines: &[String], start: Date) -> Option<Self> {
        Repeat::ALL.into_iter().find(|r| r.lines(start) == lines)
    }
}

/// `recurrence` from a custom text: RFC 5545 lines, one per line or
/// separated by `;` before each `RRULE:`/`EXDATE`/`RDATE` name. `None`
/// when calzero cannot read them (so it never sends a rule it would not
/// show).
pub fn recurrence_from(text: &str) -> Option<Vec<String>> {
    let lines: Vec<String> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| {
            if l.contains(':') {
                l.to_owned()
            } else {
                format!("RRULE:{l}")
            }
        })
        .collect();
    if lines.is_empty() {
        return Some(Vec::new());
    }
    Recurrence::parse(&lines).ok()?;
    Some(lines)
}

/// The event's time with its day, start and end typed in the panel: a
/// date (`2026-11-17`), times `HH:MM` on the wall clock of `zone`. An end
/// at or before the start is on the next day. `None` when one does not
/// read.
pub fn time_from(
    day: &str,
    start: &str,
    end: &str,
    zone: &TimeZone,
    time: &EventTime,
    clock: super::clock::Clock,
) -> Option<EventTime> {
    use super::clock::{Typed, read};
    let day: Date = day.trim().parse().ok()?;
    match time {
        EventTime::Timed {
            start: was,
            start_zone,
            end_zone,
            ..
        } => {
            // On the 12-hour clock "5" is in the half of the day the start
            // was in, and an end the first "5" after the start.
            let start: Time = match read(start, clock)? {
                Typed::Exact(t) => t,
                Typed::Either { am, pm } => {
                    if was.to_zoned(zone.clone()).hour() >= 12 {
                        pm
                    } else {
                        am
                    }
                }
            };
            let end: Time = match read(end, clock)? {
                Typed::Exact(t) => t,
                Typed::Either { am, pm } => {
                    if am > start {
                        am
                    } else if pm > start {
                        pm
                    } else {
                        am
                    }
                }
            };
            let at = |d: Date, t: Time| -> Option<Timestamp> {
                Some(d.to_datetime(t).to_zoned(zone.clone()).ok()?.timestamp())
            };
            let s = at(day, start)?;
            let mut e = at(day, end)?;
            if e <= s {
                e = at(day.tomorrow().ok()?, end)?;
            }
            Some(EventTime::Timed {
                start: s,
                end: e,
                start_zone: start_zone.clone(),
                end_zone: end_zone.clone(),
            })
        }
        EventTime::AllDay { start, end } => {
            let days = start.until(*end).ok()?.get_days();
            Some(EventTime::AllDay {
                start: day,
                end: day.checked_add(i64::from(days.max(1)).days()).ok()?,
            })
        }
    }
}

/// The same instants in `zone` (an IANA name): the event keeps its time
/// and says it in another zone. `None` for a zone that does not exist or
/// an all-day event.
pub fn in_zone(time: &EventTime, zone: &str) -> Option<EventTime> {
    TimeZone::get(zone.trim()).ok()?;
    match time {
        EventTime::Timed { start, end, .. } => Some(EventTime::Timed {
            start: *start,
            end: *end,
            start_zone: Some(zone.trim().to_owned()),
            end_zone: Some(zone.trim().to_owned()),
        }),
        EventTime::AllDay { .. } => None,
    }
}

fn attendees(raw: &Value) -> Vec<Value> {
    raw.get("attendees")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

fn same_email(a: &Value, email: &str) -> bool {
    a.get("email")
        .and_then(Value::as_str)
        .is_some_and(|e| e.eq_ignore_ascii_case(email))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::clock::Clock;
    use jiff::civil::date;

    #[test]
    fn a_teams_call_goes_into_a_free_location_or_the_description_and_comes_back_out() {
        let url = "https://teams.microsoft.com/l/meetup-join/abc";
        // A free location holds the call.
        assert_eq!(
            teams_call_change("", "", Some(url)),
            json!({ "location": url })
        );
        assert_eq!(
            teams_call_change("  ", "notes", Some(url)),
            json!({ "location": url })
        );
        // A physical location is kept; the call goes to the description.
        assert_eq!(
            teams_call_change("Rudolfinum, Praha", "Agenda", Some(url)),
            json!({ "description": format!("Agenda\n{url}") })
        );
        // Adding again replaces the old link rather than stacking it.
        assert_eq!(
            teams_call_change(
                "Rudolfinum",
                "Agenda\nhttps://teams.microsoft.com/l/meetup-join/old",
                Some(url)
            ),
            json!({ "description": format!("Agenda\n{url}") })
        );
        // A location that mixes an address with a call link is kept: the
        // Teams link goes to the description instead.
        assert_eq!(
            teams_call_change("Room 5 / https://zoom.us/j/9", "", Some(url)),
            json!({ "description": url })
        );
        // Removing clears a location that was only the call.
        assert_eq!(
            teams_call_change(url, "Agenda", None),
            json!({ "location": "" })
        );
        assert_eq!(
            teams_call_change("Rudolfinum", &format!("Agenda\n{url}"), None),
            json!({ "description": "Agenda" })
        );
        // Removing a Teams link from a mixed location keeps the address.
        assert_eq!(
            teams_call_change(&format!("Room 5 / {url}"), "", None),
            json!({ "location": "Room 5" })
        );
        // When both fields hold a Teams link, both are cleared.
        assert_eq!(
            teams_call_change(url, &format!("Agenda\n{url}"), None),
            json!({ "location": "", "description": "Agenda" })
        );
        assert_eq!(teams_link(url).as_deref(), Some(url));
        assert_eq!(teams_link("https://meet.google.com/x"), None);
    }

    #[test]
    fn avatars_calls_and_lengths_read_as_the_panel_shows_them() {
        assert_eq!(initials(Some("Felix Schmidt"), "f@x"), "FS");
        assert_eq!(initials(Some("Anna Marie Kutikova"), "a@x"), "AK");
        assert_eq!(initials(None, "jana.novak@example.com"), "JN");
        assert_eq!(initials(Some("  "), "pat@example.com"), "P");
        assert_eq!(initials(Some("František"), "f@x"), "F");
        assert_eq!(avatar_hue("A@x"), avatar_hue("a@x"));
        assert!((0.0..1.0).contains(&avatar_hue("someone@example.com")));
        assert_eq!(
            meeting_code("https://meet.google.com/ecb-wfus-cpw?authuser=1").as_deref(),
            Some("ecb-wfus-cpw")
        );
        assert_eq!(
            meeting_code("https://us02web.zoom.us/j/8123456?pwd=x").as_deref(),
            Some("8123456")
        );
        assert_eq!(meeting_code("https://teams.microsoft.com/l/meetup"), None);
        assert_eq!(duration_label(30), "30 min");
        assert_eq!(duration_label(420), "7h");
        assert_eq!(duration_label(90), "1h 30m");
        assert_eq!(duration_label(2 * 24 * 60), "2 days");
        // The organiser first, rooms last, the account apart.
        let d = Details::of(&meeting());
        let (rest, me) = d.people_order();
        assert_eq!(me, Some(0));
        assert_eq!(
            rest.iter()
                .map(|&i| d.guests[i].email.as_str())
                .collect::<Vec<_>>(),
            ["a@x", "room@x"]
        );
    }

    #[test]
    fn the_answers_are_counted_rooms_left_out() {
        assert_eq!(
            Details::of(&meeting()).answers_summary().as_deref(),
            Some("2 guests · 1 yes · 1 maybe")
        );
        let mut more = meeting();
        more["attendees"].as_array_mut().unwrap().extend([
            json!({"email": "b@x", "responseStatus": "declined"}),
            json!({"email": "c@x"}),
        ]);
        assert_eq!(
            Details::of(&more).answers_summary().as_deref(),
            Some("4 guests · 1 yes · 1 no · 1 maybe · 1 awaiting")
        );
        assert_eq!(Details::of(&json!({})).answers_summary(), None);
    }

    fn meeting() -> Value {
        json!({
            "summary": "Review", "description": "notes", "location": "Room",
            "organizer": {"email": "me@x", "self": true},
            "attendees": [
                {"email": "me@x", "self": true, "organizer": true, "responseStatus": "accepted"},
                {"email": "a@x", "displayName": "Ann", "responseStatus": "tentative", "comment": "late"},
                {"email": "room@x", "resource": true, "responseStatus": "accepted"},
            ],
            "conferenceData": {"entryPoints": [
                {"entryPointType": "phone", "uri": "tel:1"},
                {"entryPointType": "video", "uri": "https://meet.google.com/abc"},
            ]},
            "reminders": {"useDefault": false, "overrides": [
                {"method": "popup", "minutes": 10}, {"method": "email", "minutes": 1440}]},
            "transparency": "transparent", "visibility": "private", "colorId": "5",
            "recurrence": ["RRULE:FREQ=WEEKLY;BYDAY=TU"],
            "attachments": [{"fileUrl": "https://docs.google.com/d/1", "title": "Agenda"}],
            "htmlLink": "https://calendar.google.com/event?eid=1",
        })
    }

    #[test]
    fn every_field_is_read() {
        let d = Details::of(&meeting());
        assert_eq!(
            (
                d.title.as_str(),
                d.description.as_str(),
                d.location.as_str()
            ),
            ("Review", "notes", "Room")
        );
        assert_eq!(d.guests.len(), 3);
        assert_eq!(d.guests[1].name.as_deref(), Some("Ann"));
        assert_eq!(d.own_response(), Some("accepted"));
        assert_eq!(d.mail_to(), ["a@x"]);
        assert_eq!(d.join.as_deref(), Some("https://meet.google.com/abc"));
        assert_eq!(
            d.reminders,
            Reminders::These(vec![("popup".into(), 10), ("email".into(), 1440)])
        );
        assert_eq!(reminders_text(&d.reminders), "10m, 1d email");
        assert!(!d.busy);
        assert_eq!(d.visibility, Visibility::Private);
        assert_eq!(d.color.as_deref(), Some("5"));
        assert_eq!(event_color("5"), Some(0xf6bf26));
        assert_eq!(
            d.links,
            [(
                "Agenda".to_owned(),
                "https://docs.google.com/d/1".to_owned()
            )]
        );
        let empty = Details::of(&json!({"attendees": "odd", "reminders": 3}));
        assert!(empty.guests.is_empty() && empty.busy && empty.reminders == Reminders::Default);
    }

    #[test]
    fn guests_change_one_at_a_time_and_keep_the_rest() {
        let raw = meeting();
        let added = guest_added(&raw, " b@y.cz ").unwrap();
        let list = added["attendees"].as_array().unwrap();
        assert_eq!(list.len(), 4);
        assert_eq!(list[1]["comment"], "late", "the others as they were");
        assert_eq!(list[3], json!({"email": "b@y.cz"}));
        assert_eq!(guest_added(&raw, "A@X"), None, "already invited");
        assert_eq!(guest_added(&raw, "not an address"), None);
        assert_eq!(
            guest_removed(&raw, "a@x")["attendees"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        // A first guest brings the organiser onto the list.
        let alone = json!({"organizer": {"email": "me@x", "self": true}});
        assert_eq!(
            guest_added(&alone, "b@y.cz").unwrap()["attendees"],
            json!([{"email": "me@x", "organizer": true, "responseStatus": "accepted"},
                {"email": "b@y.cz"}])
        );
    }

    #[test]
    fn an_answer_goes_on_the_accounts_own_entry() {
        let raw = meeting();
        let a = answered(&raw, "declined", Some("away")).unwrap();
        assert_eq!(a["attendees"][0]["responseStatus"], "declined");
        assert_eq!(a["attendees"][0]["comment"], "away");
        assert_eq!(a["attendees"][1]["responseStatus"], "tentative");
        assert_eq!(
            answered(&json!({"attendees": [{"email": "a@x"}]}), "accepted", None),
            None
        );
    }

    #[test]
    fn reminders_read_from_text() {
        assert_eq!(
            reminders_from("10m, 1h email, 2d"),
            Some(json!({"reminders": {"useDefault": false, "overrides": [
                {"method": "popup", "minutes": 10},
                {"method": "email", "minutes": 60},
                {"method": "popup", "minutes": 2880}]}}))
        );
        assert_eq!(
            reminders_from("default"),
            Some(json!({"reminders": {"useDefault": true}}))
        );
        assert_eq!(
            reminders_from("none"),
            Some(json!({"reminders": {"useDefault": false, "overrides": []}}))
        );
        assert_eq!(reminders_from("10 parsecs"), None);
        assert_eq!(reminders_from("5w"), None, "beyond four weeks");
        assert_eq!(reminders_from("1m,2m,3m,4m,5m,6m"), None, "five at most");
    }

    #[test]
    fn repeats_come_as_presets_or_checked_rules() {
        let tue = date(2026, 11, 17);
        assert_eq!(Repeat::Weekly.lines(tue), ["RRULE:FREQ=WEEKLY;BYDAY=TU"]);
        assert_eq!(Repeat::of(&meeting_rule(), tue), Some(Repeat::Weekly));
        assert_eq!(
            Repeat::Monthly.lines(tue),
            ["RRULE:FREQ=MONTHLY;BYMONTHDAY=17"]
        );
        assert_eq!(Repeat::Yearly.label(tue), "Every year on 17 November");
        assert_eq!(Repeat::Never.lines(tue), Vec::<String>::new());
        assert_eq!(
            recurrence_from("FREQ=WEEKLY;INTERVAL=2\nEXDATE;VALUE=DATE:20261201"),
            Some(vec![
                "RRULE:FREQ=WEEKLY;INTERVAL=2".to_owned(),
                "EXDATE;VALUE=DATE:20261201".to_owned()
            ])
        );
        assert_eq!(recurrence_from("FREQ=SOMETIMES"), None);
        assert_eq!(recurrence_from("  "), Some(Vec::new()));
    }

    fn meeting_rule() -> Vec<String> {
        vec!["RRULE:FREQ=WEEKLY;BYDAY=TU".into()]
    }

    #[test]
    fn times_typed_in_the_panel() {
        let z = TimeZone::get("Europe/Prague").unwrap();
        let at = |d: Date, h: i8, m: i8| d.at(h, m, 0, 0).to_zoned(z.clone()).unwrap().timestamp();
        let day = date(2026, 11, 17);
        let t = EventTime::Timed {
            start: at(day, 9, 0),
            end: at(day, 10, 0),
            start_zone: Some("Europe/Prague".into()),
            end_zone: None,
        };
        assert_eq!(
            time_from("2026-11-18", "22:30", "01:00", &z, &t, Clock::H24),
            Some(EventTime::Timed {
                start: at(date(2026, 11, 18), 22, 30),
                end: at(date(2026, 11, 19), 1, 0),
                start_zone: Some("Europe/Prague".into()),
                end_zone: None,
            }),
            "an end before the start is the next day"
        );
        assert_eq!(
            time_from("tomorrow", "9:00", "10:00", &z, &t, Clock::H24),
            None
        );
        // On the 12-hour clock: an afternoon meeting's end typed as "5" is
        // 17:00, not 05:00 the next morning.
        let afternoon = EventTime::Timed {
            start: at(day, 14, 30),
            end: at(day, 15, 30),
            start_zone: Some("Europe/Prague".into()),
            end_zone: None,
        };
        let EventTime::Timed { start, end, .. } =
            time_from("2026-11-17", "2:30 pm", "5", &z, &afternoon, Clock::H12).unwrap()
        else {
            panic!()
        };
        assert_eq!((start, end), (at(day, 14, 30), at(day, 17, 0)));
        // A bare start keeps the half of the day it was in.
        let EventTime::Timed { start, .. } =
            time_from("2026-11-17", "3", "4", &z, &afternoon, Clock::H12).unwrap()
        else {
            panic!()
        };
        assert_eq!(start, at(day, 15, 0));
        let all_day = EventTime::AllDay {
            start: day,
            end: date(2026, 11, 19),
        };
        assert_eq!(
            time_from("2026-12-01", "", "", &z, &all_day, Clock::H24),
            Some(EventTime::AllDay {
                start: date(2026, 12, 1),
                end: date(2026, 12, 3)
            })
        );
        let EventTime::Timed {
            start, start_zone, ..
        } = in_zone(&t, "Asia/Tokyo").unwrap()
        else {
            panic!()
        };
        assert_eq!(
            (start, start_zone.as_deref()),
            (at(day, 9, 0), Some("Asia/Tokyo"))
        );
        assert_eq!(in_zone(&t, "Mars/Base"), None);
    }

    #[test]
    fn links_meet_and_text_fields() {
        let raw = meeting();
        let added = link_added(&raw, "https://drive.google.com/file/d/2").unwrap();
        assert_eq!(added["attachments"].as_array().unwrap().len(), 2);
        assert_eq!(
            link_added(&raw, "https://docs.google.com/d/1"),
            None,
            "attached already"
        );
        assert_eq!(
            link_added(&raw, "https://example.com/a"),
            None,
            "Google drops it"
        );
        assert_eq!(link_added(&raw, "ftp://x"), None);
        assert_eq!(
            link_removed(&raw, "https://docs.google.com/d/1"),
            json!({"attachments": []})
        );
        assert_eq!(
            meet_added("r1"),
            json!({"conferenceData": {"createRequest": {"requestId": "r1",
                "conferenceSolutionKey": {"type": "hangoutsMeet"}}}})
        );
        assert_eq!(
            text_change("location", "  Hall "),
            json!({"location": "Hall"})
        );
    }

    #[test]
    fn call_links_are_found_in_location_and_description() {
        assert_eq!(
            call_link("Room 4 / https://us02web.zoom.us/j/123?pwd=x."),
            Some("https://us02web.zoom.us/j/123?pwd=x".into())
        );
        assert_eq!(
            call_link("<a href=\"https://teams.microsoft.com/l/meetup-join/19%3a\">Join</a>"),
            Some("https://teams.microsoft.com/l/meetup-join/19%3a".into())
        );
        assert_eq!(
            call_link("https://example.com/x https://meet.google.com/abc-defg-hij"),
            Some("https://meet.google.com/abc-defg-hij".into())
        );
        assert_eq!(call_link("https://notzoom.us/j/1"), None);
        assert_eq!(call_service("https://evil.example\\.zoom.us/j/1"), None);
        assert_eq!(call_service("https://zoom.us@evil.example/j/1"), None);
        assert_eq!(call_service("https://evil.example%2f.zoom.us/j/1"), None);
        let text_only = Details::of(&json!({"location": "https://zoom.us/j/9"}));
        assert!(text_only.join.is_some() && !text_only.conference);
        assert_eq!(call_link("no link"), None);
        assert_eq!(call_service("https://acme.webex.com/meet/x"), Some("Webex"));
        let raw =
            json!({"location": "https://zoom.us/j/9", "description": "https://meet.google.com/x"});
        assert_eq!(
            Details::of(&raw).join.as_deref(),
            Some("https://zoom.us/j/9")
        );
        let odd = json!({"hangoutLink": "file:///etc/passwd", "location": "https://zoom.us/j/9"});
        assert_eq!(
            Details::of(&odd).join.as_deref(),
            Some("https://zoom.us/j/9")
        );
        let raw =
            json!({"hangoutLink": "https://meet.google.com/a", "location": "https://zoom.us/j/9"});
        assert_eq!(
            Details::of(&raw).join.as_deref(),
            Some("https://meet.google.com/a")
        );
    }

    #[test]
    fn guests_turn_optional_and_back_and_notes_are_read() {
        let raw = json!({"attendees": [
            {"email": "a@x.cz", "responseStatus": "declined", "comment": " Ill "},
            {"email": "b@x.cz", "optional": true},
        ]});
        let d = Details::of(&raw);
        assert_eq!(d.guests[0].comment.as_deref(), Some("Ill"));
        assert_eq!(d.guests[1].comment, None);
        let opt = guest_optional(&raw, "A@x.cz", true);
        assert_eq!(opt["attendees"][0]["optional"], json!(true));
        assert_eq!(opt["attendees"][0]["comment"], json!(" Ill "));
        let req = guest_optional(&raw, "b@x.cz", false);
        assert!(req["attendees"][1].get("optional").is_none());
    }

    #[test]
    fn a_location_opens_its_call_its_page_or_the_map() {
        assert_eq!(location_link("  "), None);
        assert_eq!(
            location_link("Svatovítská 579/16,\n Praha 6").as_deref(),
            Some(
                "https://www.google.com/maps/search/?api=1&query=Svatov%C3%ADtsk%C3%A1+579%2F16%2C+Praha+6"
            )
        );
        assert_eq!(
            location_link("Microsoft Teams Meeting https://teams.microsoft.com/l/meetup-join/x")
                .as_deref(),
            Some("https://teams.microsoft.com/l/meetup-join/x"),
            "a call in the location is the call"
        );
        assert_eq!(
            location_link("https://example.com/venue").as_deref(),
            Some("https://example.com/venue")
        );
        assert!(
            location_link("Café https://example.com/menu")
                .unwrap()
                .starts_with("https://www.google.com/maps/"),
            "a page beside a place's name is not the place"
        );
    }

    #[test]
    fn a_calendars_default_reminders_read_and_write_as_text() {
        assert_eq!(
            default_reminders_from("10m, 1h email"),
            Some(json!([
                {"method": "popup", "minutes": 10},
                {"method": "email", "minutes": 60}
            ]))
        );
        assert_eq!(default_reminders_from("none"), Some(json!([])));
        assert_eq!(default_reminders_from(""), Some(json!([])));
        assert_eq!(default_reminders_from("default"), None);
        assert_eq!(default_reminders_from("soon"), None);
        let list =
            json!([{"method": "popup", "minutes": 30}, {"method": "email", "minutes": 1440}]);
        assert_eq!(default_reminders_text(&list), "30m, 1d email");
        assert_eq!(default_reminders_text(&json!([])), "none");
        assert_eq!(default_reminders_text(&Value::Null), "none");
        assert_eq!(
            default_reminders_from(&default_reminders_text(&list)),
            Some(list),
            "round trip"
        );
    }
}
