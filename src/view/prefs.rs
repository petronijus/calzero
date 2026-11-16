//! The view preferences kept in the store's settings: density (see
//! [`super::density`]), declined events shown or not, and hidden days of
//! the week. Anything unreadable falls back to its default.

use jiff::civil::{Date, Weekday};

use super::density::{self, Density};

pub const KEY_SHOW_DECLINED: &str = "view.show_declined";
pub const KEY_HIDDEN_DAYS: &str = "view.hidden_days";
pub const KEY_SIDEBAR: &str = "view.sidebar";

const WEEKDAYS: [Weekday; 7] = [
    Weekday::Monday,
    Weekday::Tuesday,
    Weekday::Wednesday,
    Weekday::Thursday,
    Weekday::Friday,
    Weekday::Saturday,
    Weekday::Sunday,
];

/// Days of the week the views leave out; never all seven.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct HiddenDays(u8);

impl HiddenDays {
    fn bit(day: Weekday) -> u8 {
        1 << day.to_monday_zero_offset()
    }

    pub fn contains(self, day: Weekday) -> bool {
        self.0 & Self::bit(day) != 0
    }

    /// Whether the views show `date`.
    pub fn shows(self, date: Date) -> bool {
        !self.contains(date.weekday())
    }

    /// Hides or shows `day`. Refuses to hide the last shown day.
    pub fn set(&mut self, day: Weekday, hidden: bool) -> bool {
        let next = if hidden {
            self.0 | Self::bit(day)
        } else {
            self.0 & !Self::bit(day)
        };
        if next == 0b111_1111 {
            return false;
        }
        let changed = next != self.0;
        self.0 = next;
        changed
    }

    /// Shift+Ctrl+E: hides Saturday and Sunday, or shows them when both
    /// are hidden.
    pub fn toggle_weekends(&mut self) {
        let hide = !(self.contains(Weekday::Saturday) && self.contains(Weekday::Sunday));
        self.set(Weekday::Saturday, hide);
        self.set(Weekday::Sunday, hide);
    }

    /// `sat,sun`; empty when none.
    pub fn to_setting(self) -> String {
        WEEKDAYS
            .iter()
            .filter(|d| self.contains(**d))
            .map(|d| short(*d))
            .collect::<Vec<_>>()
            .join(",")
    }

    /// Reads [`HiddenDays::to_setting`]; unknown names are skipped, and a
    /// value hiding every day hides none.
    pub fn from_setting(s: &str) -> Self {
        let mut out = Self::default();
        for name in s.split(',').map(str::trim) {
            if let Some(day) = WEEKDAYS.iter().find(|d| short(**d) == name) {
                out.0 |= Self::bit(*day);
            }
        }
        if out.0 == 0b111_1111 {
            return Self::default();
        }
        out
    }
}

/// `now` when it differs from `before` (the user changed it), else `stored`.
fn pick<T: PartialEq>(now: T, before: T, stored: T) -> T {
    if now != before { now } else { stored }
}

fn short(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "mon",
        Weekday::Tuesday => "tue",
        Weekday::Wednesday => "wed",
        Weekday::Thursday => "thu",
        Weekday::Friday => "fri",
        Weekday::Saturday => "sat",
        Weekday::Sunday => "sun",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefs {
    pub density: Density,
    /// Declined events show (struck through) or are left out.
    pub show_declined: bool,
    pub hidden_days: HiddenDays,
    /// The sidebar (mini month, calendar list) is open.
    pub sidebar: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            density: Density::default(),
            show_declined: true,
            hidden_days: HiddenDays::default(),
            sidebar: true,
        }
    }
}

impl Prefs {
    /// From the stored settings, read through `get` (`None`: never stored).
    pub fn load(get: impl Fn(&str) -> Option<String>) -> Self {
        Self {
            density: Density::load(
                get(density::KEY_HOURS).as_deref(),
                get(density::KEY_LANE).as_deref(),
            ),
            show_declined: get(KEY_SHOW_DECLINED).as_deref() != Some("0"),
            hidden_days: get(KEY_HIDDEN_DAYS)
                .map(|s| HiddenDays::from_setting(&s))
                .unwrap_or_default(),
            sidebar: get(KEY_SIDEBAR).as_deref() != Some("0"),
        }
    }

    /// The stored preferences, with each one the user changed since
    /// `before` (in `now`) taken from `now`: what applies when the store
    /// opens after the user already changed something.
    pub fn overlay(stored: Self, before: Self, now: Self) -> Self {
        Self {
            density: Density::overlay(stored.density, before.density, now.density),
            show_declined: pick(
                now.show_declined,
                before.show_declined,
                stored.show_declined,
            ),
            hidden_days: pick(now.hidden_days, before.hidden_days, stored.hidden_days),
            sidebar: pick(now.sidebar, before.sidebar, stored.sidebar),
        }
    }

    /// Every setting to store, as key and value.
    pub fn to_settings(&self) -> Vec<(&'static str, String)> {
        let (hours, lane) = self.density.to_settings();
        vec![
            (density::KEY_HOURS, hours),
            (density::KEY_LANE, lane.to_owned()),
            (
                KEY_SHOW_DECLINED,
                if self.show_declined { "1" } else { "0" }.to_owned(),
            ),
            (KEY_HIDDEN_DAYS, self.hidden_days.to_setting()),
            (KEY_SIDEBAR, if self.sidebar { "1" } else { "0" }.to_owned()),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use std::collections::HashMap;

    #[test]
    fn weekends_toggle_and_the_last_day_cannot_be_hidden() {
        let mut h = HiddenDays::default();
        h.toggle_weekends();
        assert!(h.contains(Weekday::Saturday) && h.contains(Weekday::Sunday));
        assert!(!h.shows(date(2026, 11, 21)));
        assert!(h.shows(date(2026, 11, 20)));
        h.toggle_weekends();
        assert_eq!(h, HiddenDays::default());
        // Only Saturday hidden: the toggle hides both.
        h.set(Weekday::Saturday, true);
        h.toggle_weekends();
        assert_eq!(h.to_setting(), "sat,sun");

        for day in &WEEKDAYS[..5] {
            assert!(h.set(*day, true) || *day == Weekday::Friday);
        }
        assert!(!h.contains(Weekday::Friday), "one day stays");
    }

    #[test]
    fn an_early_change_keeps_the_other_stored_settings() {
        let before = Prefs::default();
        let mut stored = Prefs {
            show_declined: false,
            ..Prefs::default()
        };
        stored.hidden_days.toggle_weekends();
        stored.density.zoom_out();
        // Before the store opened, the user zoomed in and closed the sidebar.
        let mut now = before;
        now.density.zoom_in();
        now.sidebar = false;
        let merged = Prefs::overlay(stored, before, now);
        assert_eq!(merged.density.hours_per_screen(), 10);
        assert!(!merged.sidebar);
        assert!(!merged.show_declined, "kept");
        assert_eq!(merged.hidden_days, stored.hidden_days, "kept");
        assert_eq!(merged.density.lane, stored.density.lane);
    }

    #[test]
    fn prefs_round_trip_and_bad_values_mean_the_defaults() {
        let mut p = Prefs {
            show_declined: false,
            sidebar: false,
            ..Prefs::default()
        };
        p.hidden_days.toggle_weekends();
        p.density.zoom_in();
        let stored: HashMap<&str, String> = p.to_settings().into_iter().collect();
        assert_eq!(Prefs::load(|k| stored.get(k).cloned()), p);

        let odd = |k: &str| match k {
            KEY_SHOW_DECLINED => Some("maybe".to_owned()),
            KEY_HIDDEN_DAYS => Some("mon,tue,wed,thu,fri,sat,sun".to_owned()),
            _ => Some("??".to_owned()),
        };
        assert_eq!(Prefs::load(odd), Prefs::default());
        assert_eq!(
            HiddenDays::from_setting("sun, blursday").to_setting(),
            "sun"
        );
    }
}
