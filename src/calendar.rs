//! Entries of an account's calendar list (`calendarList.list`).
//!
//! Like events, an entry keeps its whole JSON object (`raw`) next to the
//! fields calzero reads, so later versions can derive more from rows
//! already stored.

use std::fmt;

use serde::Deserialize;
use serde_json::Value;

/// What the account may do with a calendar (`accessRole`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessRole {
    /// Sees only free/busy blocks.
    FreeBusyReader,
    Reader,
    Writer,
    Owner,
}

impl AccessRole {
    pub fn as_str(self) -> &'static str {
        match self {
            AccessRole::FreeBusyReader => "freeBusyReader",
            AccessRole::Reader => "reader",
            AccessRole::Writer => "writer",
            AccessRole::Owner => "owner",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "freeBusyReader" => AccessRole::FreeBusyReader,
            "reader" => AccessRole::Reader,
            "writer" => AccessRole::Writer,
            "owner" => AccessRole::Owner,
            _ => return None,
        })
    }

    /// Events on the calendar can be created and edited.
    pub fn can_write(self) -> bool {
        matches!(self, AccessRole::Writer | AccessRole::Owner)
    }
}

/// One calendar in an account's list.
#[derive(Debug, Clone, PartialEq)]
pub struct CalendarEntry {
    pub id: String,
    /// The calendar's own title.
    pub summary: String,
    /// The account's private name for it, shown instead of `summary`.
    pub summary_override: Option<String>,
    /// The calendar's IANA zone, for events without a `timeZone`.
    pub time_zone: Option<String>,
    pub access_role: AccessRole,
    pub background_color: Option<String>,
    pub foreground_color: Option<String>,
    pub primary: bool,
    /// Hidden from the list in Google Calendar.
    pub hidden: bool,
    /// Shown in Google Calendar's grid.
    pub selected: bool,
    pub etag: Option<String>,
    pub raw: Value,
}

impl CalendarEntry {
    /// Whether events of the calendar may have a Google Meet call
    /// (`conferenceProperties.allowedConferenceSolutionTypes`); Google
    /// refuses the whole change otherwise.
    pub fn allows_meet(&self) -> bool {
        self.raw
            .pointer("/conferenceProperties/allowedConferenceSolutionTypes")
            .and_then(Value::as_array)
            .is_some_and(|t| t.iter().any(|v| v == "hangoutsMeet"))
    }

    pub fn from_google(raw: Value) -> Result<Self, ParseError> {
        let w: Wire = serde_json::from_value(raw.clone())
            .map_err(|e| ParseError::Shape(crate::event::shape_error(&e)))?;
        let access_role = AccessRole::parse(&w.access_role)
            .ok_or_else(|| ParseError::AccessRole(w.access_role.clone()))?;
        Ok(Self {
            summary: w.summary.unwrap_or_else(|| w.id.clone()),
            id: w.id,
            summary_override: w.summary_override,
            time_zone: w.time_zone.filter(|z| !z.is_empty()),
            access_role,
            background_color: w.background_color,
            foreground_color: w.foreground_color,
            primary: w.primary,
            hidden: w.hidden,
            selected: w.selected,
            etag: w.etag,
            raw,
        })
    }

    /// The name to show: the account's override, else the calendar's title.
    pub fn display_name(&self) -> &str {
        self.summary_override.as_deref().unwrap_or(&self.summary)
    }

    /// The address of the person whose calendar this is, for their
    /// portrait: a primary calendar's id is its owner's e-mail. `None` for
    /// calendars of no one in particular, whose ids are addresses on
    /// Google's calendar hosts (`…@group.calendar.google.com`, holidays,
    /// rooms under `…@resource.calendar.google.com`, imports).
    pub fn person(&self) -> Option<&str> {
        let (user, host) = self.id.rsplit_once('@')?;
        let host = host.to_ascii_lowercase();
        let calendar_host = host == "calendar.google.com" || host.ends_with(".calendar.google.com");
        (crate::people::is_email(&self.id) && !user.contains('#') && !calendar_host)
            .then_some(self.id.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// Not a calendar list entry (no `id`, wrong JSON types).
    Shape(String),
    /// An `accessRole` this version does not know.
    AccessRole(String),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Shape(e) => write!(f, "unexpected calendar list entry: {e}"),
            ParseError::AccessRole(r) => write!(f, "unknown access role `{r}`"),
        }
    }
}

impl std::error::Error for ParseError {}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Wire {
    id: String,
    summary: Option<String>,
    summary_override: Option<String>,
    time_zone: Option<String>,
    access_role: String,
    background_color: Option<String>,
    foreground_color: Option<String>,
    #[serde(default)]
    primary: bool,
    #[serde(default)]
    hidden: bool,
    #[serde(default)]
    selected: bool,
    etag: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_an_entry() {
        let v = json!({
            "kind": "calendar#calendarListEntry", "etag": "\"e\"",
            "id": "alex@example.com", "summary": "alex@example.com",
            "summaryOverride": "Personal", "timeZone": "Europe/Prague",
            "backgroundColor": "#9fe1e7", "foregroundColor": "#000000",
            "selected": true, "accessRole": "owner", "primary": true,
        });
        let c = CalendarEntry::from_google(v.clone()).unwrap();
        assert_eq!(c.display_name(), "Personal");
        assert_eq!(c.time_zone.as_deref(), Some("Europe/Prague"));
        assert!(c.primary && c.selected && !c.hidden);
        assert!(c.access_role.can_write());
        assert_eq!(c.raw, v);
    }

    #[test]
    fn a_person_is_an_address_off_googles_calendar_hosts() {
        let entry = |id: &str| {
            CalendarEntry::from_google(json!({"id": id, "accessRole": "reader"})).unwrap()
        };
        assert_eq!(
            entry("jana@work.example").person(),
            Some("jana@work.example")
        );
        for id in [
            "c_0123abc@group.calendar.google.com",
            "cs.czech#holiday@group.v.calendar.google.com",
            "c_1886@resource.calendar.google.com",
            "addressbook#contacts@group.v.calendar.google.com",
            "weird#id@example.com",
            "not an address",
        ] {
            assert_eq!(entry(id).person(), None, "{id}");
        }
    }

    #[test]
    fn defaults_and_errors() {
        let c =
            CalendarEntry::from_google(json!({"id": "x", "accessRole": "freeBusyReader"})).unwrap();
        assert_eq!(c.display_name(), "x");
        assert!(!c.access_role.can_write() && !c.primary);

        let e = CalendarEntry::from_google(json!({"id": "x", "accessRole": "god"})).unwrap_err();
        assert_eq!(e, ParseError::AccessRole("god".into()));
        assert!(CalendarEntry::from_google(json!({"accessRole": "owner"})).is_err());
    }

    #[test]
    fn access_role_round_trips() {
        for r in [
            AccessRole::FreeBusyReader,
            AccessRole::Reader,
            AccessRole::Writer,
            AccessRole::Owner,
        ] {
            assert_eq!(AccessRole::parse(r.as_str()), Some(r));
        }
    }
}
