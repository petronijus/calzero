//! The view preferences kept in the store's settings: density (see
//! [`super::density`]), declined events shown or not, and hidden days of
//! the week. Anything unreadable falls back to its default.

use jiff::civil::{Date, Weekday};

use super::clock::Clock;
use super::density::{self, Density};

pub const KEY_SHOW_DECLINED: &str = "view.show_declined";
pub const KEY_HIDDEN_DAYS: &str = "view.hidden_days";
pub const KEY_SIDEBAR: &str = "view.sidebar";
pub const KEY_WEEK_START: &str = "view.week_start";
pub const KEY_CLOCK: &str = "view.clock";
pub const KEY_THEME: &str = "view.theme";
pub const KEY_DEFAULT_MINUTES: &str = "event.default_minutes";
pub const KEY_START_LATE: &str = "event.meeting_start_late";
pub const KEY_END_EARLY: &str = "event.meeting_end_early";
pub const KEY_AUTO_MEET: &str = "event.auto_meet";
pub const KEY_PANEL_DOCKED: &str = "view.panel_docked";
pub const KEY_MOTION: &str = "view.motion";

/// Which new meetings (events with guests) get a Google Meet call by
/// themselves, where their calendar allows one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum AutoMeet {
    /// On every calendar.
    #[default]
    Every,
    /// Only on a Google Workspace (work) account's calendars.
    WorkOnly,
    /// Never; a call is added by hand (`E J`).
    Off,
}

impl AutoMeet {
    pub const ALL: [AutoMeet; 3] = [AutoMeet::Every, AutoMeet::WorkOnly, AutoMeet::Off];

    /// Whether a new meeting on a calendar of a Workspace account (`work`)
    /// or another one gets a call.
    pub fn adds(self, work: bool) -> bool {
        match self {
            AutoMeet::Every => true,
            AutoMeet::WorkOnly => work,
            AutoMeet::Off => false,
        }
    }

    fn as_setting(self) -> &'static str {
        match self {
            AutoMeet::Every => "all",
            AutoMeet::WorkOnly => "work",
            AutoMeet::Off => "off",
        }
    }

    fn from_setting(s: &str) -> Self {
        match s {
            "work" => AutoMeet::WorkOnly,
            "off" => AutoMeet::Off,
            _ => AutoMeet::Every,
        }
    }
}

/// How many minutes a new meeting can start late or end early.
pub const TRIMS: [i64; 3] = [0, 5, 10];

/// The lengths a new event can have by default, in minutes.
pub const DEFAULT_LENGTHS: [i64; 6] = [15, 30, 45, 60, 90, 120];

/// Light or dark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Dark,
    Light,
}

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
    /// The first day of a week (Monday or Sunday).
    pub week_start: Weekday,
    pub clock: Clock,
    pub theme: Theme,
    /// How long a new event is when nothing says (one of
    /// [`DEFAULT_LENGTHS`]).
    pub default_minutes: i64,
    /// A new meeting (an event with guests) starts this many minutes after
    /// its slot (one of [`TRIMS`]).
    pub start_late: i64,
    /// ... and ends this many minutes before its slot's end.
    pub end_early: i64,
    pub auto_meet: AutoMeet,
    /// The event panel sits at the right of the window, the days beside
    /// it; else it floats as a card next to the event, over the days.
    pub panel_docked: bool,
    /// Dialogs, menus and panels fade and slide in and out; off, they
    /// appear and go at once.
    pub motion: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            density: Density::default(),
            show_declined: true,
            hidden_days: HiddenDays::default(),
            sidebar: true,
            week_start: Weekday::Monday,
            clock: Clock::H24,
            theme: Theme::Dark,
            default_minutes: 30,
            start_late: 0,
            end_early: 0,
            auto_meet: AutoMeet::Every,
            panel_docked: false,
            motion: true,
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
            week_start: if get(KEY_WEEK_START).as_deref() == Some("sun") {
                Weekday::Sunday
            } else {
                Weekday::Monday
            },
            clock: get(KEY_CLOCK)
                .map(|s| Clock::from_setting(&s))
                .unwrap_or_default(),
            theme: if get(KEY_THEME).as_deref() == Some("light") {
                Theme::Light
            } else {
                Theme::Dark
            },
            default_minutes: get(KEY_DEFAULT_MINUTES)
                .and_then(|s| s.parse().ok())
                .filter(|m| DEFAULT_LENGTHS.contains(m))
                .unwrap_or(30),
            start_late: trim(get(KEY_START_LATE)),
            end_early: trim(get(KEY_END_EARLY)),
            auto_meet: get(KEY_AUTO_MEET)
                .map(|s| AutoMeet::from_setting(&s))
                .unwrap_or_default(),
            panel_docked: get(KEY_PANEL_DOCKED).as_deref() == Some("1"),
            motion: get(KEY_MOTION).as_deref() != Some("0"),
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
            week_start: pick(now.week_start, before.week_start, stored.week_start),
            clock: pick(now.clock, before.clock, stored.clock),
            theme: pick(now.theme, before.theme, stored.theme),
            default_minutes: pick(
                now.default_minutes,
                before.default_minutes,
                stored.default_minutes,
            ),
            start_late: pick(now.start_late, before.start_late, stored.start_late),
            end_early: pick(now.end_early, before.end_early, stored.end_early),
            auto_meet: pick(now.auto_meet, before.auto_meet, stored.auto_meet),
            panel_docked: pick(now.panel_docked, before.panel_docked, stored.panel_docked),
            motion: pick(now.motion, before.motion, stored.motion),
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
            (
                KEY_WEEK_START,
                if self.week_start == Weekday::Sunday {
                    "sun"
                } else {
                    "mon"
                }
                .to_owned(),
            ),
            (KEY_CLOCK, self.clock.as_setting().to_owned()),
            (
                KEY_THEME,
                match self.theme {
                    Theme::Dark => "dark",
                    Theme::Light => "light",
                }
                .to_owned(),
            ),
            (KEY_DEFAULT_MINUTES, self.default_minutes.to_string()),
            (KEY_START_LATE, self.start_late.to_string()),
            (KEY_END_EARLY, self.end_early.to_string()),
            (KEY_AUTO_MEET, self.auto_meet.as_setting().to_owned()),
            (
                KEY_PANEL_DOCKED,
                if self.panel_docked { "1" } else { "0" }.to_owned(),
            ),
            (KEY_MOTION, if self.motion { "1" } else { "0" }.to_owned()),
        ]
    }
}

/// A stored trim, one of [`TRIMS`]; anything else is none.
fn trim(stored: Option<String>) -> i64 {
    stored
        .and_then(|s| s.parse().ok())
        .filter(|m| TRIMS.contains(m))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::date;
    use std::collections::HashMap;

    #[test]
    fn auto_meet_follows_the_account_kind() {
        assert!(AutoMeet::Every.adds(false) && AutoMeet::Every.adds(true));
        assert!(!AutoMeet::WorkOnly.adds(false) && AutoMeet::WorkOnly.adds(true));
        assert!(!AutoMeet::Off.adds(true));
    }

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
            week_start: Weekday::Sunday,
            clock: Clock::H12,
            theme: Theme::Light,
            default_minutes: 45,
            start_late: 5,
            end_early: 10,
            auto_meet: AutoMeet::WorkOnly,
            panel_docked: true,
            motion: false,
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
