//! Time zones beside the time grid: the primary zone (the one the views
//! are drawn in, closest to the grid) plus up to three more columns, each
//! with an optional label, and "travel" (`Z`): another zone made primary
//! for a while, never stored, `Esc` back home.
//!
//! The list is kept left to right; its last entry is the primary zone. The
//! entry [`LOCAL`] follows the system's zone, so a laptop that changes
//! zones takes the calendar with it; it is the whole list by default.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};

/// The most zones shown at once, the primary one included.
pub const MAX_ZONES: usize = 4;
/// The entry that stands for the system's zone, whatever it is.
pub const LOCAL: &str = "local";
pub const KEY_ZONES: &str = "view.time_zones";

/// One zone column.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZoneEntry {
    /// An IANA name (`America/New_York`) or [`LOCAL`].
    pub name: String,
    /// The user's label, shown instead of the zone's abbreviation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl ZoneEntry {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            label: None,
        }
    }
}

/// Why a change to the list was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZoneError {
    /// Already [`MAX_ZONES`] zones.
    Full,
    /// Not a zone in the time zone database.
    Unknown(String),
    /// The zone is in the list already.
    Duplicate(String),
    /// The last zone cannot go.
    LastOne,
}

impl std::fmt::Display for ZoneError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ZoneError::Full => write!(f, "at most {MAX_ZONES} time zones"),
            ZoneError::Unknown(n) => write!(f, "{n} is not a known time zone"),
            ZoneError::Duplicate(n) => write!(f, "{n} is shown already"),
            ZoneError::LastOne => f.write_str("the primary time zone stays"),
        }
    }
}

/// A column as drawn, left to right.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub entry: ZoneEntry,
    pub primary: bool,
    /// The zone travelled to.
    pub travel: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Zones {
    /// Left to right; the last is the primary zone. Never empty.
    entries: Vec<ZoneEntry>,
    /// The zone travelled to, primary while set.
    travel: Option<String>,
}

impl Default for Zones {
    fn default() -> Self {
        Self {
            entries: vec![ZoneEntry::new(LOCAL)],
            travel: None,
        }
    }
}

impl Zones {
    /// From the stored setting. Entries that are no longer zones (an old
    /// tz database) are dropped; nothing usable means the default.
    pub fn load(stored: Option<&str>) -> Self {
        let mut entries: Vec<ZoneEntry> = stored
            .and_then(|s| serde_json::from_str::<Vec<ZoneEntry>>(s).ok())
            .unwrap_or_default()
            .into_iter()
            .filter(|e| is_zone(&e.name))
            .collect();
        dedup(&mut entries);
        entries.truncate(MAX_ZONES);
        if entries.is_empty() {
            return Self::default();
        }
        Self {
            entries,
            travel: None,
        }
    }

    /// The setting value; travel is not part of it.
    pub fn to_setting(&self) -> String {
        serde_json::to_string(&self.entries).unwrap_or_else(|_| "[]".to_owned())
    }

    pub fn entries(&self) -> &[ZoneEntry] {
        &self.entries
    }

    /// The name of the zone the views are drawn in.
    pub fn primary(&self) -> &str {
        match &self.travel {
            Some(t) => t,
            None => &self.entries[self.entries.len() - 1].name,
        }
    }

    pub fn travelling(&self) -> Option<&str> {
        self.travel.as_deref()
    }

    /// The columns left to right: the list, then the zone travelled to (a
    /// listed zone moves there while it is travelled to).
    pub fn columns(&self) -> Vec<Column> {
        let travel = self.travel.as_deref();
        let last = self.entries.len() - 1;
        let mut columns: Vec<Column> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, e)| Some(e.name.as_str()) != travel)
            .map(|(i, e)| Column {
                entry: e.clone(),
                primary: travel.is_none() && i == last,
                travel: false,
            })
            .collect();
        if let Some(t) = travel {
            let entry = self
                .entries
                .iter()
                .find(|e| e.name == t)
                .cloned()
                .unwrap_or_else(|| ZoneEntry::new(t));
            columns.push(Column {
                entry,
                primary: true,
                travel: true,
            });
        }
        columns
    }

    /// Adds a secondary zone, just left of the primary one.
    pub fn add(&mut self, name: &str) -> Result<(), ZoneError> {
        if !is_zone(name) {
            return Err(ZoneError::Unknown(name.to_owned()));
        }
        if self.entries.iter().any(|e| e.name == name) {
            return Err(ZoneError::Duplicate(name.to_owned()));
        }
        if self.entries.len() >= MAX_ZONES {
            return Err(ZoneError::Full);
        }
        let at = self.entries.len() - 1;
        self.entries.insert(at, ZoneEntry::new(name));
        Ok(())
    }

    /// Removes the entry at `index` (of [`Zones::entries`]); the primary
    /// zone's left neighbour becomes primary when it goes.
    pub fn remove(&mut self, index: usize) -> Result<(), ZoneError> {
        if self.entries.len() <= 1 {
            return Err(ZoneError::LastOne);
        }
        if index < self.entries.len() {
            self.entries.remove(index);
        }
        Ok(())
    }

    /// Makes the entry at `index` the primary zone (moves it right).
    pub fn make_primary(&mut self, index: usize) {
        if index < self.entries.len() {
            let e = self.entries.remove(index);
            self.entries.push(e);
        }
    }

    /// Moves the entry at `index` one place left or right; returns its new
    /// index.
    pub fn shift(&mut self, index: usize, right: bool) -> usize {
        let to = if right {
            index + 1
        } else {
            index.wrapping_sub(1)
        };
        if index < self.entries.len() && to < self.entries.len() {
            self.entries.swap(index, to);
            to
        } else {
            index
        }
    }

    /// Sets or (with an empty text) clears the label at `index`.
    pub fn rename(&mut self, index: usize, label: &str) {
        if let Some(e) = self.entries.get_mut(index) {
            let label = label.trim();
            e.label = (!label.is_empty()).then(|| label.to_owned());
        }
    }

    /// Makes `name` primary until [`Zones::travel_back`].
    pub fn travel(&mut self, name: &str) -> Result<(), ZoneError> {
        if !is_zone(name) {
            return Err(ZoneError::Unknown(name.to_owned()));
        }
        let home = &self.entries[self.entries.len() - 1].name;
        self.travel = (name != home).then(|| name.to_owned());
        Ok(())
    }

    /// Ends travel; returns whether there was any.
    pub fn travel_back(&mut self) -> bool {
        self.travel.take().is_some()
    }

    /// `stored`, with the list taken from `now` when the user changed it
    /// since `before` (while the store opened); travel always from `now`.
    pub fn overlay(stored: Self, before: &Self, now: Self) -> Self {
        let entries = if now.entries != before.entries {
            now.entries
        } else {
            stored.entries
        };
        Self {
            entries,
            travel: now.travel,
        }
    }
}

fn dedup(entries: &mut Vec<ZoneEntry>) {
    let mut seen = std::collections::HashSet::new();
    entries.retain(|e| seen.insert(e.name.clone()));
}

/// Whether `name` names a zone: [`LOCAL`] or one in the tz database.
pub fn is_zone(name: &str) -> bool {
    name == LOCAL || TimeZone::get(name).is_ok()
}

/// The zone `name` stands for; [`LOCAL`] is `system`.
pub fn resolve(name: &str, system: &TimeZone) -> Option<TimeZone> {
    if name == LOCAL {
        Some(system.clone())
    } else {
        TimeZone::get(name).ok()
    }
}

/// What a column's header says: its label, else the zone's abbreviation
/// at `at` ("CET", "EST"; an offset where the zone has no letters).
pub fn header(entry: &ZoneEntry, zone: &TimeZone, at: Timestamp) -> String {
    if let Some(label) = &entry.label {
        return label.clone();
    }
    let zoned = at.to_zoned(zone.clone());
    let abbreviation = zoned.strftime("%Z").to_string();
    if abbreviation.starts_with(['+', '-']) {
        format!("UTC{}", zoned.strftime("%:z"))
    } else {
        abbreviation
    }
}

/// The time in `other` at each hour line of `primary`'s day `day`
/// (01:00 to 23:00): "14", or "14:30" in a zone off by a part of an hour.
/// A line that the primary zone skips (the hour lost to summer time) is
/// read as the moment after the gap, like every other wall-clock time.
pub fn hour_labels(
    day: Date,
    primary: &TimeZone,
    other: &TimeZone,
    clock: super::clock::Clock,
) -> Vec<String> {
    (1..24)
        .map(|hour| {
            // A skipped wall-clock time is read as the moment after the
            // gap (jiff's compatible disambiguation).
            let Ok(at) = day.at(hour, 0, 0, 0).to_zoned(primary.clone()) else {
                return String::new();
            };
            let there = at.with_time_zone(other.clone());
            match (clock, there.minute()) {
                (super::clock::Clock::H24, 0) => format!("{:02}", there.hour()),
                (super::clock::Clock::H12, 0) => clock.hour(there.hour()),
                _ => clock.time(there.hour(), there.minute()),
            }
        })
        .collect()
}

/// Zones whose name matches `query` (a city, a region, `utc`), best first:
/// the city equal to it, the city starting with it, then the name
/// containing it. At most `limit`.
pub fn search<'a>(
    query: &str,
    names: impl IntoIterator<Item = &'a str>,
    limit: usize,
) -> Vec<String> {
    let q: String = query
        .trim()
        .to_lowercase()
        .chars()
        .map(|c| if c == ' ' { '_' } else { c })
        .collect();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits: Vec<(u8, &str)> = names
        .into_iter()
        .filter_map(|name| {
            let lower = name.to_lowercase();
            let city = lower.rsplit('/').next().unwrap_or(&lower);
            let rank = if city == q || lower == q {
                0
            } else if city.starts_with(&q) {
                1
            } else if lower.contains(&q) {
                2
            } else {
                return None;
            };
            Some((rank, name))
        })
        .collect();
    hits.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.len().cmp(&b.1.len()))
            .then(a.1.cmp(b.1))
    });
    hits.dedup_by(|a, b| a.1 == b.1);
    hits.into_iter()
        .take(limit)
        .map(|(_, n)| n.to_owned())
        .collect()
}

/// Every zone name in the tz database, sorted.
pub fn available() -> Vec<String> {
    let mut names: Vec<String> = jiff::tz::db().available().map(|n| n.to_string()).collect();
    names.sort();
    names
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;

    fn tz(name: &str) -> TimeZone {
        TimeZone::get(name).unwrap()
    }

    #[test]
    fn the_default_is_the_system_zone_alone() {
        let z = Zones::default();
        assert_eq!(z.primary(), LOCAL);
        assert_eq!(Zones::load(None), z);
        assert_eq!(Zones::load(Some("not json")), z);
        assert_eq!(Zones::load(Some(r#"[{"name":"Mars/Olympus"}]"#)), z);
    }

    #[test]
    fn the_list_round_trips_with_labels() {
        let mut z = Zones::default();
        z.add("America/New_York").unwrap();
        z.rename(0, " NYC ");
        let back = Zones::load(Some(&z.to_setting()));
        assert_eq!(back, z);
        assert_eq!(back.entries()[0].label.as_deref(), Some("NYC"));
        assert_eq!(back.primary(), LOCAL, "new zones are secondary");
    }

    #[test]
    fn adding_stops_at_four_and_refuses_twins_and_nonsense() {
        let mut z = Zones::default();
        for n in ["Asia/Tokyo", "Europe/London", "America/New_York"] {
            z.add(n).unwrap();
        }
        assert_eq!(z.add("Asia/Kolkata"), Err(ZoneError::Full));
        let mut z = Zones::default();
        z.add("Asia/Tokyo").unwrap();
        assert_eq!(
            z.add("Asia/Tokyo"),
            Err(ZoneError::Duplicate("Asia/Tokyo".into()))
        );
        assert!(matches!(z.add("Nowhere/Town"), Err(ZoneError::Unknown(_))));
    }

    #[test]
    fn primary_reorder_and_remove() {
        let mut z = Zones::default();
        z.add("Asia/Tokyo").unwrap();
        z.add("Europe/London").unwrap();
        // Tokyo, London, local.
        z.make_primary(0);
        assert_eq!(z.primary(), "Asia/Tokyo");
        assert_eq!(z.shift(0, true), 1);
        assert_eq!(z.entries()[1].name, "Europe/London");
        assert_eq!(z.shift(0, false), 0, "stops at the left end");
        z.remove(2).unwrap();
        assert_eq!(z.primary(), "Europe/London", "its neighbour takes over");
        z.remove(0).unwrap();
        assert_eq!(z.remove(0), Err(ZoneError::LastOne));
    }

    #[test]
    fn travel_is_primary_for_a_while_and_never_stored() {
        let mut z = Zones::default();
        z.add("Asia/Tokyo").unwrap();
        z.travel("America/Los_Angeles").unwrap();
        assert_eq!(z.primary(), "America/Los_Angeles");
        let cols = z.columns();
        assert_eq!(cols.len(), 3);
        assert!(cols[2].travel && cols[2].primary);
        assert!(!cols[1].primary, "home is a column beside it");
        assert_eq!(Zones::load(Some(&z.to_setting())).travelling(), None);
        assert!(z.travel_back());
        assert!(!z.travel_back());
        assert_eq!(z.primary(), LOCAL);

        // Travelling to a listed zone moves its column, label and all.
        z.rename(0, "Tokyo office");
        z.travel("Asia/Tokyo").unwrap();
        let cols = z.columns();
        assert_eq!(cols.len(), 2);
        assert_eq!(cols[1].entry.label.as_deref(), Some("Tokyo office"));
        // Travelling home is no travel.
        z.travel(LOCAL).unwrap();
        assert_eq!(z.travelling(), None);
    }

    #[test]
    fn hour_labels_follow_offsets_and_summer_time() {
        let prague = tz("Europe/Prague");
        let ny = hour_labels(
            date(2026, 11, 18),
            &prague,
            &tz("America/New_York"),
            super::super::clock::Clock::H24,
        );
        assert_eq!(ny.len(), 23);
        assert_eq!(ny[8], "03", "09:00 in Prague");
        let india = hour_labels(
            date(2026, 11, 18),
            &prague,
            &tz("Asia/Kolkata"),
            super::super::clock::Clock::H24,
        );
        assert_eq!(india[8], "13:30");
        // 2026-03-29: Prague skips 02:00-03:00; New York changed already.
        let spring = hour_labels(
            date(2026, 3, 29),
            &prague,
            &tz("America/New_York"),
            super::super::clock::Clock::H24,
        );
        assert_eq!(spring[0], "20", "01:00 CET");
        assert_eq!(spring[1], "21", "02:00 is read as 03:00 CEST");
        assert_eq!(spring[2], "21", "03:00 CEST");
    }

    #[test]
    fn headers_say_the_label_or_the_abbreviation() {
        let at: Timestamp = "2026-11-18T10:00:00Z".parse().unwrap();
        let ny = ZoneEntry::new("America/New_York");
        assert_eq!(header(&ny, &tz("America/New_York"), at), "EST");
        let mut ny_named = ny.clone();
        ny_named.label = Some("NYC".into());
        assert_eq!(header(&ny_named, &tz("America/New_York"), at), "NYC");
        let dubai = ZoneEntry::new("Asia/Dubai");
        assert_eq!(header(&dubai, &tz("Asia/Dubai"), at), "UTC+04:00");
    }

    #[test]
    fn search_finds_cities_best_first() {
        let names = available();
        let names = || names.iter().map(String::as_str);
        assert_eq!(search("new york", names(), 3)[0], "America/New_York");
        assert_eq!(search("Prague", names(), 3)[0], "Europe/Prague");
        let lon = search("lon", names(), 5);
        assert!(lon.contains(&"Europe/London".to_owned()), "{lon:?}");
        assert!(search("  ", names(), 5).is_empty());
        assert!(search("xyzzy", names(), 5).is_empty());
    }

    #[test]
    fn a_change_made_while_the_store_opened_wins() {
        let before = Zones::default();
        let mut now = Zones::default();
        now.add("Asia/Tokyo").unwrap();
        let mut stored = Zones::default();
        stored.add("Europe/London").unwrap();
        assert_eq!(
            Zones::overlay(stored.clone(), &before, now.clone()).entries(),
            now.entries()
        );
        assert_eq!(
            Zones::overlay(stored.clone(), &before, before.clone()).entries(),
            stored.entries()
        );
    }
}
