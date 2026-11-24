//! Conferencing beyond one default: the user's own call links (a name and
//! a URL), the call each account and calendar prefers, what `E J` offers
//! for an event, and the one change that puts a call into an event, swaps
//! it for another or takes it out.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::panel::call_service;
use super::prefs::CallProvider;

/// The setting all of it is stored under, as JSON.
pub const KEY_CALLS: &str = "conferencing.calls";

/// A call link of the user's own (a Zoom room, a Jitsi address).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CustomLink {
    pub id: u32,
    pub name: String,
    pub url: String,
}

/// The user's own links, and the calls accounts and calendars prefer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Calls {
    pub links: Vec<CustomLink>,
    /// The id the next link gets: never one a removed link had.
    next_id: u32,
    /// By account address.
    accounts: BTreeMap<String, String>,
    /// By account address, then Google's calendar id.
    calendars: BTreeMap<String, BTreeMap<String, String>>,
}

/// `url` as a link that can be a call: `https`, with a host, and nothing
/// that makes a browser read another host than the one shown.
pub fn valid_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty()
        && !host.contains(['\\', '@', '%'])
        && !url.contains(|c: char| c.is_whitespace() || c.is_control() || "\"'<>)]".contains(c))
        // Text ends a link before these.
        && !url.ends_with(['.', ',', ';'])
}

impl Calls {
    /// Anything unreadable is nothing set.
    pub fn load(setting: Option<&str>) -> Self {
        setting
            .and_then(|s| serde_json::from_str::<Self>(s).ok())
            .map(|mut calls| {
                calls.links.retain(|l| valid_url(&l.url));
                calls
            })
            .unwrap_or_default()
    }

    pub fn to_setting(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn link(&self, id: u32) -> Option<&CustomLink> {
        self.links.iter().find(|l| l.id == id)
    }

    /// Adds a link, or (`id`) changes one; `Err` says what is wrong.
    pub fn put_link(&mut self, id: Option<u32>, name: &str, url: &str) -> Result<(), String> {
        let (name, url) = (name.trim(), url.trim());
        if name.is_empty() {
            return Err("the link needs a name".into());
        }
        if !valid_url(url) {
            return Err(format!("`{url}` is not a https:// address"));
        }
        if self
            .links
            .iter()
            .any(|l| Some(l.id) != id && l.name.eq_ignore_ascii_case(name))
        {
            return Err(format!("there is a link named {name} already"));
        }
        if self.links.iter().any(|l| Some(l.id) != id && l.url == url) {
            return Err("that address is in the list already".into());
        }
        match id.and_then(|id| self.links.iter_mut().find(|l| l.id == id)) {
            Some(link) => {
                link.name = name.to_owned();
                link.url = url.to_owned();
            }
            None => {
                let id = self
                    .next_id
                    .max(self.links.iter().map(|l| l.id + 1).max().unwrap_or(0));
                self.next_id = id + 1;
                self.links.push(CustomLink {
                    id,
                    name: name.to_owned(),
                    url: url.to_owned(),
                });
            }
        }
        Ok(())
    }

    /// What preferred the link falls back to the next default.
    pub fn remove_link(&mut self, id: u32) {
        self.links.retain(|l| l.id != id);
        let gone = CallProvider::Link(id).to_setting();
        self.accounts.retain(|_, p| *p != gone);
        for of_account in self.calendars.values_mut() {
            of_account.retain(|_, p| *p != gone);
        }
        self.calendars.retain(|_, m| !m.is_empty());
    }

    /// Every provider, in the order lists show them.
    pub fn providers(&self) -> Vec<CallProvider> {
        [CallProvider::Meet, CallProvider::Teams]
            .into_iter()
            .chain(self.links.iter().map(|l| CallProvider::Link(l.id)))
            .collect()
    }

    pub fn name(&self, p: CallProvider) -> String {
        match p {
            CallProvider::Meet => "Google Meet".into(),
            CallProvider::Teams => "Microsoft Teams".into(),
            CallProvider::Link(id) => self
                .link(id)
                .map_or_else(|| "A removed link".into(), |l| l.name.clone()),
        }
    }

    fn known(&self, setting: Option<&String>) -> Option<CallProvider> {
        setting
            .map(|s| CallProvider::from_setting(s))
            .filter(|p| self.providers().contains(p))
    }

    pub fn of_account(&self, account: &str) -> Option<CallProvider> {
        self.known(self.accounts.get(account))
    }

    pub fn of_calendar(&self, account: &str, calendar: &str) -> Option<CallProvider> {
        self.known(self.calendars.get(account)?.get(calendar))
    }

    pub fn set_account(&mut self, account: &str, p: Option<CallProvider>) {
        match p {
            Some(p) => self.accounts.insert(account.to_owned(), p.to_setting()),
            None => self.accounts.remove(account),
        };
    }

    pub fn set_calendar(&mut self, account: &str, calendar: &str, p: Option<CallProvider>) {
        let of_account = self.calendars.entry(account.to_owned()).or_default();
        match p {
            Some(p) => of_account.insert(calendar.to_owned(), p.to_setting()),
            None => of_account.remove(calendar),
        };
        self.calendars.retain(|_, m| !m.is_empty());
    }

    /// The call an event of the calendar prefers: the calendar's own, else
    /// its account's, else `general`; Google Meet for a link that is gone.
    pub fn preferred(&self, account: &str, calendar: &str, general: CallProvider) -> CallProvider {
        self.of_calendar(account, calendar)
            .or_else(|| self.of_account(account))
            .unwrap_or_else(|| self.standing(general))
    }

    /// `p`, or Google Meet when it is a link that is gone.
    pub fn standing(&self, p: CallProvider) -> CallProvider {
        if self.providers().contains(&p) {
            p
        } else {
            CallProvider::Meet
        }
    }

    /// The choice after `now` (or before), round: none of its own first.
    pub fn step(&self, now: Option<CallProvider>, forward: bool) -> Option<CallProvider> {
        let all: Vec<Option<CallProvider>> = std::iter::once(None)
            .chain(self.providers().into_iter().map(Some))
            .collect();
        let n = all.len();
        let at = all.iter().position(|p| *p == now).unwrap_or(0);
        all[(at + if forward { 1 } else { n - 1 }) % n]
    }

    /// As [`Self::step`], among the providers alone.
    pub fn step_provider(&self, now: CallProvider, forward: bool) -> CallProvider {
        let all = self.providers();
        let n = all.len();
        let at = all.iter().position(|p| *p == now).unwrap_or(0);
        all[(at + if forward { 1 } else { n - 1 }) % n]
    }
}

/// A choice of the list `E J` opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallChoice {
    Add(CallProvider),
    Remove,
}

/// What `E J` offers: the preferred call first, then the others that can be
/// had; what the event has already is not offered again, and can be
/// removed (last, so `Enter` at once never takes a call away unless
/// nothing else can be done).
pub fn offers(
    calls: &Calls,
    preferred: CallProvider,
    has: Option<CallProvider>,
    meet: bool,
    teams: bool,
) -> Vec<CallChoice> {
    let can = |p: &CallProvider| match p {
        CallProvider::Meet => meet,
        CallProvider::Teams => teams,
        CallProvider::Link(_) => true,
    };
    let mut list: Vec<CallProvider> = calls.providers().into_iter().filter(can).collect();
    // A stable sort: the preferred one first, the rest as they were.
    list.sort_by_key(|p| *p != preferred);
    list.into_iter()
        .filter(|p| Some(*p) != has)
        .map(CallChoice::Add)
        .chain(has.map(|_| CallChoice::Remove))
        .collect()
}

/// Where the web addresses of `text` are, and the addresses: what stands
/// between blanks, quotes and markup, without a closing full stop.
fn addresses(text: &str) -> Vec<(std::ops::Range<usize>, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some(at) = text[from..].find("https://").map(|i| from + i) {
        let tail = &text[at..];
        let end = tail
            .find(|c: char| c.is_whitespace() || "\"'<>)]".contains(c))
            .unwrap_or(tail.len());
        let url = tail[..end].trim_end_matches(['.', ',', ';']);
        out.push((at..at + url.len(), url.replace("&amp;", "&")));
        from = at + end.max("https://".len());
    }
    out
}

/// The first of the user's own links in `text`, exactly as stored: another
/// address on the same host is somebody else's.
pub fn custom_in<'a>(text: &str, links: &'a [CustomLink]) -> Option<&'a CustomLink> {
    addresses(text)
        .iter()
        .find_map(|(_, url)| links.iter().find(|l| l.url == *url))
}

/// The Teams meeting in `text`: a link to join one, not to a channel, a
/// message or a file.
fn teams_meeting(text: &str) -> Option<String> {
    addresses(text).into_iter().map(|(_, url)| url).find(|url| {
        let path = url.splitn(4, '/').nth(3).unwrap_or_default();
        call_service(url) == Some("Microsoft Teams")
            && (path.starts_with("l/meetup-join/") || path.starts_with("meet/"))
    })
}

/// The call an event has that `E J` can swap or remove, and its link when
/// it is one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Current {
    pub provider: CallProvider,
    url: Option<String>,
}

/// The fields of an event a call is in.
#[derive(Debug, Clone, Copy)]
pub struct Place<'a> {
    pub location: &'a str,
    pub description: &'a str,
    /// Google's own call, made or being made.
    pub conference: bool,
}

pub fn current(place: Place, links: &[CustomLink]) -> Option<Current> {
    if place.conference {
        return Some(Current {
            provider: CallProvider::Meet,
            url: None,
        });
    }
    let found = |text: &str| {
        let teams = teams_meeting(text).map(|url| (CallProvider::Teams, url));
        teams.or_else(|| custom_in(text, links).map(|l| (CallProvider::Link(l.id), l.url.clone())))
    };
    found(place.location)
        .or_else(|| found(place.description))
        .map(|(provider, url)| Current {
            provider,
            url: Some(url),
        })
}

/// `text` without `url`: a line that is only it goes, elsewhere it goes
/// with the separator beside it. Text with markup is left as it is (a link
/// there is inside a tag).
fn without(text: &str, url: &str) -> String {
    if text.contains('<') {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut last_gone = false;
    for line in text.split_inclusive('\n') {
        let mut left = line.to_owned();
        last_gone = false;
        while let Some((at, _)) = addresses(&left).into_iter().find(|(_, u)| u == url) {
            let (before, after) = (left[..at.start].trim_end(), left[at.end..].to_owned());
            if before.is_empty() && after.trim().is_empty() {
                left.clear();
                last_gone = true;
                break;
            }
            let separator = |c: char| "/|·,;-".contains(c);
            left = if before.is_empty() {
                let rest = after.trim_start_matches([' ', '\t']);
                let rest = rest.strip_prefix(separator).unwrap_or(rest);
                rest.trim_start_matches([' ', '\t']).to_owned()
            } else {
                let before = before.strip_suffix(separator).unwrap_or(before);
                format!("{}{after}", before.trim_end())
            };
        }
        out.push_str(&left);
    }
    if last_gone {
        // The break before a last line that went.
        if out.ends_with('\n') {
            out.pop();
        }
        if out.ends_with('\r') {
            out.pop();
        }
    }
    out
}

/// Whether [`change`] can take the event's call out: not a link inside a
/// description with markup.
pub fn removable(place: Place, links: &[CustomLink]) -> bool {
    match current(place, links).and_then(|c| c.url) {
        None => true,
        Some(url) => [place.location, place.description]
            .iter()
            .all(|t| !addresses(&without(t, &url)).iter().any(|(_, u)| *u == url)),
    }
}

/// What a choice of `E J` does to an event's call.
#[derive(Debug, Clone, PartialEq)]
pub enum Intent {
    Remove,
    /// A Google Meet, made by this request (`conferenceData`).
    Meet(Value),
    Link(String),
    /// A Teams meeting still to be made: a [`Intent::Link`] then.
    Teams,
}

/// The one change that takes out the event's call and does `intent`:
/// `{"conferenceData": …}` of a Google Meet request, or a link (in an empty
/// location, else on a line of its own in the description, so a place is
/// never overwritten). Only the fields that change are named.
pub fn change(place: Place, links: &[CustomLink], intent: &Intent) -> Value {
    let (mut location, mut description) = (place.location.to_owned(), place.description.to_owned());
    let mut out = Map::new();
    match current(place, links) {
        Some(Current { url: Some(url), .. }) => {
            location = without(&location, &url);
            description = without(&description, &url);
        }
        Some(Current { url: None, .. }) => {
            out.insert("conferenceData".into(), Value::Null);
        }
        None => {}
    }
    match intent {
        Intent::Meet(data) => {
            out.insert("conferenceData".into(), data.clone());
        }
        Intent::Link(url) => {
            if location.trim().is_empty() {
                location = url.clone();
            } else if description.trim().is_empty() {
                description = url.clone();
            } else if description.contains('<') {
                let url = url.replace('&', "&amp;");
                description = format!("{}<br>{url}", description.trim_end());
            } else {
                description = format!("{}\n{url}", description.trim_end());
            }
        }
        Intent::Remove | Intent::Teams => {}
    }
    if location != place.location {
        out.insert("location".into(), location.into());
    }
    if description != place.description {
        out.insert("description".into(), description.into());
    }
    Value::Object(out)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const ZOOM: &str = "https://acme.example/room/1";
    const TEAMS: &str = "https://teams.microsoft.com/l/meetup-join/x";

    fn calls() -> Calls {
        let mut c = Calls::default();
        c.put_link(None, " Room ", ZOOM).unwrap();
        c
    }

    fn place<'a>(location: &'a str, description: &'a str) -> Place<'a> {
        Place {
            location,
            description,
            conference: false,
        }
    }

    #[test]
    fn links_are_named_https_addresses_and_no_two_are_the_same() {
        let mut c = calls();
        assert_eq!(c.links[0].name, "Room");
        for (name, url) in [
            ("", "https://a.example"),
            ("B", "http://a.example"),
            ("B", "https://"),
            ("B", "https://zoom.us@evil.example/1"),
            ("B", "https://a.example/ b"),
            ("room", "https://b.example"),
            ("B", ZOOM),
        ] {
            assert!(c.put_link(None, name, url).is_err(), "{name} {url}");
        }
        let id = c.links[0].id;
        c.put_link(Some(id), "Room", "https://b.example").unwrap();
        assert_eq!(c.links.len(), 1);
        assert_eq!(c.link(id).unwrap().url, "https://b.example");
        c.remove_link(id);
        c.put_link(None, "Other", ZOOM).unwrap();
        assert_ne!(c.links[0].id, id, "an id is never used again");
    }

    #[test]
    fn the_calendar_prefers_then_the_account_then_the_setting() {
        let mut c = calls();
        let room = CallProvider::Link(c.links[0].id);
        let of = |c: &Calls| c.preferred("a@x", "cal", CallProvider::Teams);
        assert_eq!(of(&c), CallProvider::Teams);
        c.set_account("a@x", Some(CallProvider::Meet));
        assert_eq!(of(&c), CallProvider::Meet);
        c.set_calendar("a@x", "cal", Some(room));
        assert_eq!(of(&c), room);
        assert_eq!(
            c.preferred("b@x", "cal", CallProvider::Teams),
            CallProvider::Teams
        );
        assert_eq!(Calls::load(Some(&c.to_setting())), c, "stored and read");
        c.remove_link(c.links[0].id);
        assert_eq!(
            of(&c),
            CallProvider::Meet,
            "a link that is gone is nobody's"
        );
        assert_eq!(c.preferred("b@x", "cal", room), CallProvider::Meet);
        assert_eq!(Calls::load(Some("odd")), Calls::default());
        assert_eq!(Calls::load(None), Calls::default());
    }

    #[test]
    fn the_choices_go_round() {
        let c = calls();
        let room = CallProvider::Link(c.links[0].id);
        let mut now = None;
        for want in [
            Some(CallProvider::Meet),
            Some(CallProvider::Teams),
            Some(room),
            None,
        ] {
            now = c.step(now, true);
            assert_eq!(now, want);
        }
        assert_eq!(c.step(None, false), Some(room));
        assert_eq!(c.step_provider(room, true), CallProvider::Meet);
    }

    #[test]
    fn the_preferred_call_is_offered_first_and_removal_last() {
        use CallChoice::{Add, Remove};
        use CallProvider::{Meet, Teams};
        let c = calls();
        let room = CallProvider::Link(c.links[0].id);
        assert_eq!(
            offers(&c, room, None, true, true),
            [Add(room), Add(Meet), Add(Teams)]
        );
        assert_eq!(
            offers(&c, Meet, Some(Meet), true, false),
            [Add(room), Remove]
        );
        assert_eq!(
            offers(&Calls::default(), Meet, Some(Meet), true, false),
            [Remove]
        );
    }

    #[test]
    fn only_the_stored_address_is_the_users_call() {
        let c = calls();
        assert!(custom_in(&format!("Join {ZOOM}."), &c.links).is_some());
        assert!(custom_in(&format!("<a href=\"{ZOOM}\">x</a>"), &c.links).is_some());
        assert!(custom_in(&format!("{ZOOM}23"), &c.links).is_none());
        assert!(custom_in("https://acme.example/room/2", &c.links).is_none());
    }

    #[test]
    fn a_call_goes_in_and_out_and_the_rest_stays() {
        let c = calls();
        let l = &c.links;
        fn put(p: Place) -> Value {
            change(p, &calls().links, &Intent::Link(ZOOM.into()))
        }
        fn out(p: Place) -> Value {
            change(p, &calls().links, &Intent::Remove)
        }
        assert_eq!(put(place("", "x")), json!({"location": ZOOM}));
        assert_eq!(
            put(place("Hall", "Agenda")),
            json!({"description": format!("Agenda\n{ZOOM}")})
        );
        assert_eq!(
            put(place("Hall", "<p>Agenda</p>")),
            json!({"description": format!("<p>Agenda</p><br>{ZOOM}")})
        );
        // Swapped: one change.
        assert_eq!(put(place(TEAMS, "x")), json!({"location": ZOOM}));
        assert_eq!(
            put(Place {
                conference: true,
                ..place("Hall", "")
            }),
            json!({"conferenceData": null, "description": ZOOM})
        );
        assert_eq!(
            change(place(ZOOM, ""), l, &Intent::Meet(json!({"a": 1}))),
            json!({"conferenceData": {"a": 1}, "location": ""})
        );
        // Out again.
        assert_eq!(out(place(ZOOM, "x")), json!({"location": ""}));
        assert_eq!(
            out(place("Hall", &format!("Agenda\n{ZOOM}"))),
            json!({"description": "Agenda"})
        );
        assert_eq!(
            out(place(&format!("Room 5 - 2nd floor / {TEAMS}"), "")),
            json!({"location": "Room 5 - 2nd floor"})
        );
        assert_eq!(
            out(place("Hall", &format!("- one\r\n\r\n{ZOOM}\r\n  - two"))),
            json!({"description": "- one\r\n\r\n  - two"})
        );
        assert_eq!(
            out(place("Hall", &format!("Backup: {ZOOM}"))),
            json!({"description": "Backup:"})
        );
        // Only the call goes: not a channel, nor another address it begins
        // or ends.
        let channel = "https://teams.microsoft.com/l/channel/19";
        assert_eq!(
            change(
                Place {
                    conference: true,
                    ..place(ZOOM, channel)
                },
                l,
                &Intent::Remove
            ),
            json!({"conferenceData": null})
        );
        assert_eq!(out(place("Hall", channel)), json!({}));
        assert_eq!(
            out(place(
                "Hall",
                &format!("{ZOOM}2 https://r.example/?u={ZOOM} {ZOOM}")
            )),
            json!({"description": format!("{ZOOM}2 https://r.example/?u={ZOOM}")})
        );
        // Escaped in markup, and still known there.
        let query = "https://a.example/r?a=1&copy=2";
        let html = change(place("Hall", "<p>x</p>"), l, &Intent::Link(query.into()));
        assert_eq!(
            html,
            json!({"description": "<p>x</p><br>https://a.example/r?a=1&amp;copy=2"})
        );
        let own = [CustomLink {
            id: 9,
            name: "Q".into(),
            url: query.into(),
        }];
        assert!(custom_in(html["description"].as_str().unwrap(), &own).is_some());
        // Markup is never cut into.
        let html = format!("Hi <a href=\"{ZOOM}\">here</a>");
        assert_eq!(out(place("", &html)), json!({}));
        assert!(!removable(place("", &html), l));
        assert!(removable(place(ZOOM, "<b>x</b>"), l));
        let with_meet = Place {
            conference: true,
            ..place("", &html)
        };
        assert!(removable(with_meet, l), "a Meet is, whatever the text says");
        // Somebody else's call stays in the location.
        assert_eq!(
            put(place("https://zoom.us/j/9", "")),
            json!({"description": ZOOM})
        );
        // A location that is an address and a foreign call is kept.
        assert_eq!(
            put(place("Room 5 / https://zoom.us/j/9", "")),
            json!({"description": ZOOM})
        );
        assert_eq!(put(place("  ", "notes")), json!({"location": ZOOM}));
        assert_eq!(
            put(place("Hall", &format!("Agenda\n{TEAMS}"))),
            json!({"description": format!("Agenda\n{ZOOM}")})
        );
        assert_eq!(
            out(place(TEAMS, &format!("Agenda\n{TEAMS}"))),
            json!({"location": "", "description": "Agenda"})
        );
        assert_eq!(out(place("Hall", "Agenda")), json!({}));
    }

    #[test]
    fn what_an_event_has_is_told_from_its_fields() {
        let c = calls();
        let room = CallProvider::Link(c.links[0].id);
        let of = |p| current(p, &c.links).map(|c| c.provider);
        let meet = Place {
            conference: true,
            ..place("", "")
        };
        assert_eq!(of(meet), Some(CallProvider::Meet));
        assert_eq!(of(place(TEAMS, "")), Some(CallProvider::Teams));
        assert_eq!(of(place("", ZOOM)), Some(room));
        assert_eq!(of(place("Hall", "")), None);
    }
}
