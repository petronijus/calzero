//! The view preferences kept in the store's settings: density (see
//! [`super::density`]), declined events shown or not, and hidden days of
//! the week. Anything unreadable falls back to its default.

use jiff::civil::{Date, Weekday};

use super::clock::Clock;
use super::dates::DateFormat;
use super::density::{self, Density};

pub const KEY_SHOW_DECLINED: &str = "view.show_declined";
pub const KEY_HIDDEN_DAYS: &str = "view.hidden_days";
pub const KEY_SIDEBAR: &str = "view.sidebar";
pub const KEY_WEEK_START: &str = "view.week_start";
pub const KEY_CLOCK: &str = "view.clock";
pub const KEY_DATES: &str = "view.dates";
pub const KEY_THEME: &str = "view.theme";
pub const KEY_DEFAULT_MINUTES: &str = "event.default_minutes";
pub const KEY_START_LATE: &str = "event.meeting_start_late";
pub const KEY_END_EARLY: &str = "event.meeting_end_early";
pub const KEY_AUTO_MEET: &str = "event.auto_meet";
pub const KEY_CALL_PROVIDER: &str = "event.call_provider";
/// The connected Microsoft account's address (for Teams conferencing). Not
/// a preference of [`Prefs`] — it is connection state the window holds — but
/// its key lives here with the others. The refresh token is in the keyring.
pub const KEY_MS_ACCOUNT: &str = "conferencing.microsoft_account";
pub const KEY_PANEL_DOCKED: &str = "view.panel_docked";
pub const KEY_MOTION: &str = "view.motion";
pub const KEY_WORK_SHOWN: &str = "view.work_hours";
pub const KEY_WORK_START: &str = "view.work_start";
pub const KEY_WORK_END: &str = "view.work_end";
pub const KEY_WORK_DAYS: &str = "view.work_days";
pub const KEY_ART: &str = "view.illustrations";
pub const KEY_REMINDERS: &str = "notify.reminders";
pub const KEY_MEETING_ALERT: &str = "notify.meeting_alert";
pub const KEY_ALERT_SOUND: &str = "notify.sound";
pub const KEY_SNOOZE: &str = "notify.snooze_minutes";
pub const KEY_INVITES: &str = "notify.invites";
pub const KEY_BAR_AHEAD: &str = "notify.bar_ahead";

pub const KEY_AWAY_OFFER: &str = "away.offer";
pub const KEY_AWAY_NEW: &str = "away.decline_new";
pub const KEY_AWAY_EXISTING: &str = "away.decline_existing";
pub const KEY_UPDATE_CHECK: &str = "update.check";
pub const KEY_UPDATE_INSTALL: &str = "update.install";

/// Which new meetings (events with guests) get a call by themselves:
/// the one their calendar prefers.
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

/// The video-call provider a meeting gets when a call is added (`E J`):
/// Google Meet (Google's own, on a calendar that allows it) or Microsoft
/// Teams (through a connected Microsoft 365 account), or a link of the
/// user's own (its id in [`super::calls::Calls`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum CallProvider {
    #[default]
    Meet,
    Teams,
    Link(u32),
}

impl CallProvider {
    pub(crate) fn to_setting(self) -> String {
        match self {
            CallProvider::Meet => "meet".into(),
            CallProvider::Teams => "teams".into(),
            CallProvider::Link(id) => format!("link:{id}"),
        }
    }

    pub(crate) fn from_setting(s: &str) -> Self {
        match (s, s.strip_prefix("link:").and_then(|n| n.parse().ok())) {
            (_, Some(id)) => CallProvider::Link(id),
            ("teams", _) => CallProvider::Teams,
            _ => CallProvider::Meet,
        }
    }
}

/// How many minutes a new meeting can start late or end early.
pub const TRIMS: [i64; 3] = [0, 5, 10];

/// The lengths a new event can have by default, in minutes.
pub const DEFAULT_LENGTHS: [i64; 6] = [15, 30, 45, 60, 90, 120];

/// When a meeting with a call gets a notification of its own, with Join.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MeetingAlert {
    Off,
    /// This many minutes before it starts (0: at the start).
    Before(i64),
}

impl Default for MeetingAlert {
    fn default() -> Self {
        MeetingAlert::Before(1)
    }
}

impl MeetingAlert {
    pub const ALL: [MeetingAlert; 6] = [
        MeetingAlert::Off,
        MeetingAlert::Before(0),
        MeetingAlert::Before(1),
        MeetingAlert::Before(2),
        MeetingAlert::Before(5),
        MeetingAlert::Before(10),
    ];

    /// Minutes before the start, or `None` when off.
    pub fn minutes(self) -> Option<i64> {
        match self {
            MeetingAlert::Off => None,
            MeetingAlert::Before(m) => Some(m),
        }
    }

    fn as_setting(self) -> String {
        match self {
            MeetingAlert::Off => "off".into(),
            MeetingAlert::Before(m) => m.to_string(),
        }
    }

    fn from_setting(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|a| a.as_setting() == s)
            .unwrap_or_default()
    }
}

/// How soon the next meeting must start for the bar (`calzero --next`) to
/// name it; the bar's panel lists the meetings ahead either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BarAhead {
    /// When it starts within this many minutes (or is on now).
    Within(i64),
    /// Whatever comes next, as far as the bar looks.
    Always,
}

impl Default for BarAhead {
    fn default() -> Self {
        BarAhead::Within(120)
    }
}

impl BarAhead {
    pub const ALL: [BarAhead; 6] = [
        BarAhead::Within(30),
        BarAhead::Within(60),
        BarAhead::Within(120),
        BarAhead::Within(240),
        BarAhead::Within(480),
        BarAhead::Always,
    ];

    /// The minutes within which the bar names the next meeting, or `None`
    /// for always.
    pub fn minutes(self) -> Option<i64> {
        match self {
            BarAhead::Within(m) => Some(m),
            BarAhead::Always => None,
        }
    }

    fn as_setting(self) -> String {
        match self {
            BarAhead::Within(m) => m.to_string(),
            BarAhead::Always => "always".into(),
        }
    }

    fn from_setting(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|a| a.as_setting() == s)
            .unwrap_or_default()
    }
}

/// The days worked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorkDays {
    #[default]
    MonFri,
    MonSat,
    SunThu,
    Every,
}

impl WorkDays {
    pub const ALL: [WorkDays; 4] = [
        WorkDays::MonFri,
        WorkDays::MonSat,
        WorkDays::SunThu,
        WorkDays::Every,
    ];

    pub fn contains(self, day: Weekday) -> bool {
        match self {
            WorkDays::MonFri => !matches!(day, Weekday::Saturday | Weekday::Sunday),
            WorkDays::MonSat => day != Weekday::Sunday,
            WorkDays::SunThu => !matches!(day, Weekday::Friday | Weekday::Saturday),
            WorkDays::Every => true,
        }
    }

    /// By the day of the week, Monday first.
    pub fn by_day(self) -> [bool; 7] {
        WEEKDAYS.map(|d| self.contains(d))
    }

    pub fn label(self) -> &'static str {
        match self {
            WorkDays::MonFri => "Monday to Friday",
            WorkDays::MonSat => "Monday to Saturday",
            WorkDays::SunThu => "Sunday to Thursday",
            WorkDays::Every => "Every day",
        }
    }

    fn as_setting(self) -> &'static str {
        match self {
            WorkDays::MonFri => "mon-fri",
            WorkDays::MonSat => "mon-sat",
            WorkDays::SunThu => "sun-thu",
            WorkDays::Every => "every",
        }
    }

    fn from_setting(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|d| d.as_setting() == s)
            .unwrap_or_default()
    }
}

/// When work can start and end, in minutes of the day: every start comes
/// before every end.
pub const WORK_STARTS: [i64; 13] = [
    360, 390, 420, 450, 480, 510, 540, 570, 600, 630, 660, 690, 720,
];
pub const WORK_ENDS: [i64; 19] = [
    780, 810, 840, 870, 900, 930, 960, 990, 1020, 1050, 1080, 1110, 1140, 1170, 1200, 1230, 1260,
    1290, 1320,
];

/// How long a snoozed reminder waits, in minutes.
pub const SNOOZES: [i64; 6] = [1, 5, 10, 15, 30, 60];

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
    /// How dates are written and read.
    pub dates: DateFormat,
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
    /// Which provider a call added by hand (`E J`) uses.
    pub call_provider: CallProvider,
    /// The hours outside work are shaded in the grid.
    pub work_shown: bool,
    /// Work, in minutes of the day (of [`WORK_STARTS`], [`WORK_ENDS`]);
    /// suggested times keep to it too.
    pub work_start: i64,
    pub work_end: i64,
    pub work_days: WorkDays,
    /// An illustration over the card of an event of a known kind.
    pub art: bool,
    /// The event panel sits at the right of the window, the days beside
    /// it; else it floats as a card next to the event, over the days.
    pub panel_docked: bool,
    /// Dialogs, menus and panels fade and slide in and out; off, they
    /// appear and go at once.
    pub motion: bool,
    /// Event reminders show on the desktop.
    pub reminders: bool,
    /// The upcoming-meeting notification (meetings with a call).
    pub meeting_alert: MeetingAlert,
    /// The upcoming-meeting notification plays a sound.
    pub alert_sound: bool,
    /// How long Snooze waits (one of [`SNOOZES`]).
    pub snooze_minutes: i64,
    /// A new invitation shows on the desktop, to answer there.
    pub invite_notifications: bool,
    /// How soon the next meeting must be for the bar to name it.
    pub bar_ahead: BarAhead,
    /// A new event named as time off offers the out of office.
    pub away_offer: bool,
    /// An out of office starts with Google declining new invitations...
    pub away_new: bool,
    /// ... and with the invitations already there ticked to decline.
    pub away_existing: bool,
    /// An official build asks GitHub once a day for a newer calzero
    /// (`calzero::update`).
    pub update_check: bool,
    /// ... and installs it unasked, where calzero can replace itself; it
    /// runs from the next start.
    pub update_install: bool,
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
            dates: DateFormat::default(),
            theme: Theme::Dark,
            default_minutes: 30,
            start_late: 0,
            end_early: 0,
            auto_meet: AutoMeet::Every,
            call_provider: CallProvider::Meet,
            work_shown: true,
            work_start: 540,
            work_end: 1080,
            work_days: WorkDays::default(),
            art: true,
            panel_docked: false,
            motion: true,
            reminders: true,
            meeting_alert: MeetingAlert::default(),
            alert_sound: false,
            snooze_minutes: 5,
            invite_notifications: true,
            bar_ahead: BarAhead::default(),
            away_offer: true,
            away_new: true,
            away_existing: true,
            update_check: true,
            update_install: true,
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
            dates: get(KEY_DATES)
                .map(|s| DateFormat::from_setting(&s))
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
            call_provider: get(KEY_CALL_PROVIDER)
                .map(|s| CallProvider::from_setting(&s))
                .unwrap_or_default(),
            work_shown: get(KEY_WORK_SHOWN).as_deref() != Some("0"),
            work_start: one_of(get(KEY_WORK_START), &WORK_STARTS, 540),
            work_end: one_of(get(KEY_WORK_END), &WORK_ENDS, 1080),
            work_days: get(KEY_WORK_DAYS)
                .map(|s| WorkDays::from_setting(&s))
                .unwrap_or_default(),
            art: get(KEY_ART).as_deref() != Some("0"),
            panel_docked: get(KEY_PANEL_DOCKED).as_deref() == Some("1"),
            motion: get(KEY_MOTION).as_deref() != Some("0"),
            reminders: get(KEY_REMINDERS).as_deref() != Some("0"),
            meeting_alert: get(KEY_MEETING_ALERT)
                .map(|s| MeetingAlert::from_setting(&s))
                .unwrap_or_default(),
            alert_sound: get(KEY_ALERT_SOUND).as_deref() == Some("1"),
            snooze_minutes: get(KEY_SNOOZE)
                .and_then(|s| s.parse().ok())
                .filter(|m| SNOOZES.contains(m))
                .unwrap_or(5),
            invite_notifications: get(KEY_INVITES).as_deref() != Some("0"),
            bar_ahead: get(KEY_BAR_AHEAD)
                .map(|s| BarAhead::from_setting(&s))
                .unwrap_or_default(),
            away_offer: get(KEY_AWAY_OFFER).as_deref() != Some("0"),
            away_new: get(KEY_AWAY_NEW).as_deref() != Some("0"),
            away_existing: get(KEY_AWAY_EXISTING).as_deref() != Some("0"),
            update_check: get(KEY_UPDATE_CHECK).as_deref() != Some("0"),
            update_install: get(KEY_UPDATE_INSTALL).as_deref() != Some("0"),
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
            dates: pick(now.dates, before.dates, stored.dates),
            theme: pick(now.theme, before.theme, stored.theme),
            default_minutes: pick(
                now.default_minutes,
                before.default_minutes,
                stored.default_minutes,
            ),
            start_late: pick(now.start_late, before.start_late, stored.start_late),
            end_early: pick(now.end_early, before.end_early, stored.end_early),
            auto_meet: pick(now.auto_meet, before.auto_meet, stored.auto_meet),
            call_provider: pick(
                now.call_provider,
                before.call_provider,
                stored.call_provider,
            ),
            work_shown: pick(now.work_shown, before.work_shown, stored.work_shown),
            work_start: pick(now.work_start, before.work_start, stored.work_start),
            work_end: pick(now.work_end, before.work_end, stored.work_end),
            work_days: pick(now.work_days, before.work_days, stored.work_days),
            art: pick(now.art, before.art, stored.art),
            panel_docked: pick(now.panel_docked, before.panel_docked, stored.panel_docked),
            motion: pick(now.motion, before.motion, stored.motion),
            reminders: pick(now.reminders, before.reminders, stored.reminders),
            meeting_alert: pick(
                now.meeting_alert,
                before.meeting_alert,
                stored.meeting_alert,
            ),
            alert_sound: pick(now.alert_sound, before.alert_sound, stored.alert_sound),
            snooze_minutes: pick(
                now.snooze_minutes,
                before.snooze_minutes,
                stored.snooze_minutes,
            ),
            invite_notifications: pick(
                now.invite_notifications,
                before.invite_notifications,
                stored.invite_notifications,
            ),
            bar_ahead: pick(now.bar_ahead, before.bar_ahead, stored.bar_ahead),
            away_offer: pick(now.away_offer, before.away_offer, stored.away_offer),
            away_new: pick(now.away_new, before.away_new, stored.away_new),
            away_existing: pick(
                now.away_existing,
                before.away_existing,
                stored.away_existing,
            ),
            update_check: pick(now.update_check, before.update_check, stored.update_check),
            update_install: pick(
                now.update_install,
                before.update_install,
                stored.update_install,
            ),
        }
    }

    /// The parts of `day` to shade as not worked, in minutes; none when
    /// that is off.
    pub fn off_hours(&self, day: Date) -> Vec<(i64, i64)> {
        const DAY: i64 = 24 * 60;
        if !self.work_shown {
            Vec::new()
        } else if self.work_days.contains(day.weekday()) {
            vec![(0, self.work_start), (self.work_end, DAY)]
        } else {
            vec![(0, DAY)]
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
            (KEY_DATES, self.dates.as_setting().to_owned()),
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
            (KEY_CALL_PROVIDER, self.call_provider.to_setting()),
            (
                KEY_WORK_SHOWN,
                if self.work_shown { "1" } else { "0" }.to_owned(),
            ),
            (KEY_WORK_START, self.work_start.to_string()),
            (KEY_WORK_END, self.work_end.to_string()),
            (KEY_WORK_DAYS, self.work_days.as_setting().to_owned()),
            (KEY_ART, if self.art { "1" } else { "0" }.to_owned()),
            (
                KEY_PANEL_DOCKED,
                if self.panel_docked { "1" } else { "0" }.to_owned(),
            ),
            (KEY_MOTION, if self.motion { "1" } else { "0" }.to_owned()),
            (
                KEY_REMINDERS,
                if self.reminders { "1" } else { "0" }.to_owned(),
            ),
            (KEY_MEETING_ALERT, self.meeting_alert.as_setting()),
            (
                KEY_ALERT_SOUND,
                if self.alert_sound { "1" } else { "0" }.to_owned(),
            ),
            (KEY_SNOOZE, self.snooze_minutes.to_string()),
            (
                KEY_INVITES,
                if self.invite_notifications { "1" } else { "0" }.to_owned(),
            ),
            (KEY_BAR_AHEAD, self.bar_ahead.as_setting()),
            (
                KEY_AWAY_OFFER,
                if self.away_offer { "1" } else { "0" }.to_owned(),
            ),
            (
                KEY_AWAY_NEW,
                if self.away_new { "1" } else { "0" }.to_owned(),
            ),
            (
                KEY_AWAY_EXISTING,
                if self.away_existing { "1" } else { "0" }.to_owned(),
            ),
            (
                KEY_UPDATE_CHECK,
                if self.update_check { "1" } else { "0" }.to_owned(),
            ),
            (
                KEY_UPDATE_INSTALL,
                if self.update_install { "1" } else { "0" }.to_owned(),
            ),
        ]
    }
}

/// A stored number, one of `all`; anything else is `fallback`.
fn one_of(stored: Option<String>, all: &[i64], fallback: i64) -> i64 {
    stored
        .and_then(|s| s.parse().ok())
        .filter(|m| all.contains(m))
        .unwrap_or(fallback)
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

    const ROOM: density::Room = density::Room {
        screen: 960.0,
        grid: 900.0,
    };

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
        stored.density.zoom_out(ROOM);
        // Before the store opened, the user zoomed in and closed the sidebar.
        let mut now = before;
        now.density.zoom_in(ROOM);
        now.sidebar = false;
        let merged = Prefs::overlay(stored, before, now);
        assert_eq!(merged.density.zoom(), density::Zoom::Hours(10_000));
        assert!(!merged.sidebar);
        assert!(!merged.show_declined, "kept");
        assert_eq!(merged.hidden_days, stored.hidden_days, "kept");
        assert_eq!(merged.density.lane, stored.density.lane);
    }

    #[test]
    fn the_hours_outside_work_are_shaded() {
        let mut p = Prefs::default();
        let (friday, saturday) = (
            jiff::civil::date(2026, 11, 20),
            jiff::civil::date(2026, 11, 21),
        );
        assert_eq!(p.off_hours(friday), [(0, 540), (1080, 1440)]);
        assert_eq!(p.off_hours(saturday), [(0, 1440)]);
        p.work_days = WorkDays::SunThu;
        assert_eq!(p.off_hours(friday), [(0, 1440)]);
        assert_eq!(
            p.work_days.by_day(),
            [true, true, true, true, false, false, true]
        );
        assert!(WORK_STARTS.iter().max() < WORK_ENDS.iter().min());
        p.work_shown = false;
        assert!(p.off_hours(saturday).is_empty());
    }

    #[test]
    fn prefs_round_trip_and_bad_values_mean_the_defaults() {
        let mut p = Prefs {
            show_declined: false,
            sidebar: false,
            week_start: Weekday::Sunday,
            clock: Clock::H12,
            dates: DateFormat::DaySlash,
            theme: Theme::Light,
            default_minutes: 45,
            start_late: 5,
            end_early: 10,
            auto_meet: AutoMeet::WorkOnly,
            call_provider: CallProvider::Teams,
            work_shown: false,
            work_start: 480,
            work_end: 990,
            work_days: WorkDays::SunThu,
            art: false,
            panel_docked: true,
            motion: false,
            reminders: false,
            meeting_alert: MeetingAlert::Before(5),
            alert_sound: true,
            snooze_minutes: 15,
            invite_notifications: false,
            bar_ahead: BarAhead::Always,
            away_offer: false,
            away_new: false,
            away_existing: false,
            ..Prefs::default()
        };
        p.hidden_days.toggle_weekends();
        p.density.zoom_in(ROOM);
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
