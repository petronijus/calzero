//! The settings window's content without a window: its sections, the rows
//! of each, what a row shows and what a change does to the preferences.
//! The Calendars section lists the calendars themselves; its rows come
//! from the calendar list, not from here.

use jiff::civil::{Date, Weekday, date};

use super::calls::Calls;
use super::clock::Clock;
use super::dates::{DateFormat, Region};
use super::prefs::{
    AutoMeet, BarAhead, CallProvider, DEFAULT_LENGTHS, MeetingAlert, Prefs, SNOOZES, TRIMS, Theme,
    WORK_ENDS, WORK_STARTS, WorkDays,
};

/// The date the format is shown with: a day that cannot be a month.
const DATE_SHOWN: Date = date(2026, 12, 16);

/// A section, in the list on the left.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Section {
    General,
    Calendars,
    Notifications,
    Conferencing,
    Away,
    Accounts,
    Shortcuts,
    About,
}

impl Section {
    pub const ALL: [Section; 8] = [
        Section::General,
        Section::Calendars,
        Section::Notifications,
        Section::Conferencing,
        Section::Away,
        Section::Accounts,
        Section::Shortcuts,
        Section::About,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Section::General => "General",
            Section::Calendars => "Calendars",
            Section::Notifications => "Notifications",
            Section::Conferencing => "Conferencing",
            Section::Away => "Out of office",
            Section::Accounts => "Accounts",
            Section::Shortcuts => "Shortcuts",
            Section::About => "About",
        }
    }

    /// One line under the section's title.
    pub fn description(self) -> &'static str {
        match self {
            Section::General => "How the calendar looks and what new events are like.",
            Section::Calendars => {
                "Each calendar's colour, whether it shows, and the reminders its events get \
                 by default."
            }
            Section::Notifications => {
                "Reminders, the alert before a meeting with a call, and invitations, on the \
                 desktop."
            }
            Section::Conferencing => {
                "The call a meeting gets. An event is a meeting once it has a guest."
            }
            Section::Away => "Days away as Google's own out of office, and what it starts with.",
            Section::Accounts => "The Google accounts calzero reads and writes.",
            Section::Shortcuts => "Every action has a key.",
            Section::About => "Which calzero this is.",
        }
    }

    /// The section after this one (`forward`) or before, round.
    pub fn step(self, forward: bool) -> Section {
        let n = Self::ALL.len();
        let at = Self::ALL.iter().position(|s| *s == self).unwrap_or(0);
        let next = if forward {
            (at + 1) % n
        } else {
            (at + n - 1) % n
        };
        Self::ALL[next]
    }

    /// The rows it has; the Calendars section's come from the calendar
    /// list.
    pub fn rows(self) -> &'static [Row] {
        match self {
            Section::General => &[
                Row::Region,
                Row::WeekStart,
                Row::Clock,
                Row::Dates,
                Row::Theme,
                Row::Weekends,
                Row::Declined,
                Row::Motion,
                Row::DefaultLength,
                Row::StartLate,
                Row::EndEarly,
                Row::WorkShown,
                Row::WorkStart,
                Row::WorkEnd,
                Row::WorkDays,
                Row::Art,
                Row::Browser,
            ],
            Section::Calendars => &[],
            Section::Notifications => &[
                Row::Reminders,
                Row::MeetingAlert,
                Row::AlertSound,
                Row::Snooze,
                Row::Invites,
                Row::BarAhead,
            ],
            Section::Conferencing => &[Row::CallProvider, Row::AutoMeet, Row::MicrosoftAccount],
            Section::Away => &[
                Row::OpenAway,
                Row::AwayOffer,
                Row::AwayNew,
                Row::AwayExisting,
            ],
            Section::Accounts => &[Row::OpenAccounts, Row::OwnClients],
            Section::Shortcuts => &[Row::OpenShortcuts],
            Section::About => &[Row::OpenAbout, Row::UpdateCheck, Row::UpdateInstall],
        }
    }
}

/// A row of a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    /// The week's start, the clock and the date format at once.
    Region,
    WeekStart,
    Clock,
    Dates,
    Theme,
    Weekends,
    Declined,
    WorkShown,
    WorkStart,
    WorkEnd,
    WorkDays,
    Art,
    Browser,
    Motion,
    DefaultLength,
    StartLate,
    EndEarly,
    Reminders,
    MeetingAlert,
    AlertSound,
    Snooze,
    Invites,
    BarAhead,
    CallProvider,
    AutoMeet,
    MicrosoftAccount,
    OpenAccounts,
    /// The user's own OAuth clients (`crate::clients`).
    OwnClients,
    OpenAway,
    AwayOffer,
    AwayNew,
    AwayExisting,
    OpenShortcuts,
    OpenAbout,
    UpdateCheck,
    UpdateInstall,
}

/// What a change needs from the window besides storing the preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// Nothing more.
    Stored,
    /// The theme, the clock or the dates: everything is drawn again.
    Look,
    /// The look, and the weeks may start on another day.
    Region,
    /// The weeks start on another day.
    WeekStart,
    /// Weekends shown or hidden: the period changes.
    HiddenDays,
    /// Declined events in or out: the events load again.
    Reload,
    /// A newer calzero that was only offered may install itself now.
    Updates,
    /// Opens another dialog.
    Open(Link),
    /// The browser links open in steps to the next installed one (or
    /// back): the window knows which are installed.
    Browser { forward: bool },
}

/// A dialog a row opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    Accounts,
    /// The user's own OAuth clients: `Delete` removes them, once confirmed.
    Clients,
    Away,
    Shortcuts,
    About,
    /// Connect or disconnect the Microsoft account used for Teams.
    Microsoft,
}

impl Row {
    pub fn label(self) -> &'static str {
        match self {
            Row::Region => "Region",
            Row::WeekStart => "Week starts on",
            Row::Clock => "Clock",
            Row::Dates => "Dates",
            Row::Theme => "Theme",
            Row::Weekends => "Weekends",
            Row::Declined => "Declined events",
            Row::WorkShown => "Working hours",
            Row::WorkStart => "Work starts at",
            Row::WorkEnd => "Work ends at",
            Row::WorkDays => "Working days",
            Row::Art => "Illustrations",
            Row::Browser => "Links open in",
            Row::Motion => "Animations",
            Row::DefaultLength => "New events last",
            Row::StartLate => "Meetings start",
            Row::EndEarly => "Meetings end",
            Row::Reminders => "Event reminders",
            Row::MeetingAlert => "Upcoming meeting",
            Row::AlertSound => "Its sound",
            Row::Snooze => "Snooze for",
            Row::Invites => "Invitations",
            Row::BarAhead => "Next meeting in the bar",
            Row::CallProvider => "Default call",
            Row::AutoMeet => "Automatic call",
            Row::MicrosoftAccount => "Microsoft account",
            Row::OpenAccounts => "Accounts",
            Row::OwnClients => "Your own clients",
            Row::OpenAway => "Set out of office",
            Row::AwayOffer => "Offer it",
            Row::AwayNew => "New invitations",
            Row::AwayExisting => "Meetings already there",
            Row::OpenShortcuts => "Keyboard shortcuts",
            Row::OpenAbout => "Version and build",
            Row::UpdateCheck => "Updates",
            Row::UpdateInstall => "Install updates",
        }
    }

    /// What it is set to now.
    pub fn value(self, p: &Prefs) -> String {
        let on_off = |on: bool, yes: &str, no: &str| if on { yes } else { no }.to_owned();
        match self {
            Row::Region => Region::of(p.week_start, p.clock, p.dates)
                .map_or("Your own mix", Region::label)
                .into(),
            Row::WeekStart => on_off(p.week_start == Weekday::Sunday, "Sunday", "Monday"),
            Row::Clock => match p.clock {
                Clock::H24 => "24 hours (14:30)",
                Clock::H12 => "12 hours (2:30 pm)",
            }
            .into(),
            Row::Dates => p.dates.write(DATE_SHOWN),
            Row::Theme => match p.theme {
                Theme::Dark => "Dark",
                Theme::Light => "Light",
            }
            .into(),
            Row::Weekends => on_off(
                p.hidden_days.contains(Weekday::Saturday)
                    && p.hidden_days.contains(Weekday::Sunday),
                "Hidden",
                "Shown",
            ),
            Row::Declined => on_off(p.show_declined, "Shown", "Hidden"),
            Row::WorkShown => on_off(p.work_shown, "The rest is shaded", "Not shown"),
            Row::WorkStart => p
                .clock
                .time((p.work_start / 60) as i8, (p.work_start % 60) as i8),
            Row::WorkEnd => p
                .clock
                .time((p.work_end / 60) as i8, (p.work_end % 60) as i8),
            Row::WorkDays => p.work_days.label().into(),
            Row::Art => on_off(p.art, "Over events of a known kind", "Off"),
            // The chosen browser's name is the window's to fill in.
            Row::Browser => "The system's default".into(),
            Row::Motion => on_off(p.motion, "On", "Off"),
            Row::DefaultLength => format!("{} minutes", p.default_minutes),
            Row::StartLate => match p.start_late {
                0 => "On time".into(),
                m => format!("{m} minutes late"),
            },
            Row::EndEarly => match p.end_early {
                0 => "On time".into(),
                m => format!("{m} minutes early"),
            },
            Row::Reminders => on_off(p.reminders, "Shown on the desktop", "Not shown"),
            Row::MeetingAlert => match p.meeting_alert {
                MeetingAlert::Off => "No notification".into(),
                MeetingAlert::Before(0) => "At the start, with Join".into(),
                MeetingAlert::Before(m) => format!("{m} min before, with Join"),
            },
            Row::AlertSound => on_off(p.alert_sound, "A chime", "Silent"),
            Row::Snooze => format!("{} minutes", p.snooze_minutes),
            Row::Invites => on_off(
                p.invite_notifications,
                "Shown, to answer Yes / No / Maybe",
                "Not shown",
            ),
            Row::BarAhead => match p.bar_ahead {
                BarAhead::Within(m) if m < 60 => format!("When it starts within {m} minutes"),
                BarAhead::Within(60) => "When it starts within an hour".into(),
                BarAhead::Within(m) => format!("When it starts within {} hours", m / 60),
                BarAhead::Always => "Always (the next 18 hours)".into(),
            },
            Row::CallProvider => match p.call_provider {
                CallProvider::Meet => "Google Meet",
                CallProvider::Teams => "Microsoft Teams",
                // Its name is the window's to fill in.
                CallProvider::Link(_) => "A link of yours",
            }
            .into(),
            Row::AutoMeet => match p.auto_meet {
                AutoMeet::Every => "Added to every new meeting",
                AutoMeet::WorkOnly => "Added on work accounts",
                AutoMeet::Off => "Added by hand (E J)",
            }
            .into(),
            // The connected account, when there is one, is filled in by the
            // window (it knows what is connected); this is the fallback.
            Row::MicrosoftAccount => "Not connected · Enter to connect".into(),
            Row::OpenAccounts => "Add, sign in again, sign out · Enter (A)".into(),
            // The ones there are are filled in by the window.
            Row::OwnClients => "None".into(),
            Row::OpenAway => "Enter (Shift+O)".into(),
            Row::AwayOffer => on_off(
                p.away_offer,
                "When an event is named vacation, day off, …",
                "Never",
            ),
            Row::AwayNew => on_off(p.away_new, "Google declines them", "Left to answer"),
            Row::AwayExisting => on_off(p.away_existing, "Ticked to decline", "Kept unless ticked"),
            Row::OpenShortcuts => "Every key, by what it does · Enter (?)".into(),
            Row::OpenAbout => "Enter (Ctrl+Shift+I)".into(),
            Row::UpdateCheck if !crate::update::enabled() => {
                "Come with the checkout (built from source)".into()
            }
            Row::UpdateCheck => on_off(p.update_check, "Looked for daily", "Not looked for"),
            // Where calzero cannot replace itself the window says who does.
            Row::UpdateInstall if !crate::update::enabled() => {
                "From the checkout (built from source)".into()
            }
            Row::UpdateInstall => on_off(
                p.update_install,
                "By themselves, for the next start",
                "Offered under the toolbar first",
            ),
        }
    }

    /// Other words for it, for searching the settings and the command
    /// menu: what people may call it.
    pub fn keywords(self) -> &'static str {
        match self {
            Row::Region => "locale language country format date time clock week",
            Row::WeekStart => "first day monday sunday calendar",
            Row::Clock => "time format 12 24 hour am pm",
            Row::Dates => "date format locale day month year order iso",
            Row::Theme => "dark light appearance colours colors mode",
            Row::Weekends => "saturday sunday hide days",
            Row::Declined => "rejected no rsvp hide",
            Row::WorkShown => "office hours shade business",
            Row::WorkStart => "office hours morning begin",
            Row::WorkEnd => "office hours evening finish",
            Row::WorkDays => "business week office",
            Row::Art => "pictures images artwork",
            Row::Browser => "browser web url chrome chromium firefox open",
            Row::Motion => "animation transitions reduce motion fade",
            Row::DefaultLength => "duration default minutes length new event",
            Row::StartLate => "trim buffer speedy meetings gap",
            Row::EndEarly => "trim buffer speedy meetings gap",
            Row::Reminders => "notifications alerts desktop",
            Row::MeetingAlert => "notification join before call upcoming",
            Row::AlertSound => "chime audio sound notification",
            Row::Snooze => "later remind again",
            Row::Invites => "invitations notifications rsvp answer",
            Row::BarAhead => "omarchy waybar panel next meeting",
            Row::CallProvider => "video call meet teams zoom conferencing",
            Row::AutoMeet => "automatic video call meet conferencing",
            Row::MicrosoftAccount => "teams office 365 outlook connect",
            Row::OpenAccounts => "google sign in out accounts",
            Row::OwnClients => "oauth client workspace internal app teams mapy api key import",
            Row::OpenAway => "out of office vacation holiday",
            Row::AwayOffer => "vacation holiday day off",
            Row::AwayNew => "decline invitations away",
            Row::AwayExisting => "decline meetings away",
            Row::OpenShortcuts => "keys keyboard bindings hotkeys",
            Row::OpenAbout => "version build",
            Row::UpdateCheck => "update upgrade new version release check github",
            Row::UpdateInstall => "automatic update upgrade new version silent background",
        }
    }

    /// A short explanation under the row, where one helps.
    pub fn hint(self) -> Option<&'static str> {
        match self {
            Row::Region => Some("Sets the first day of the week, the clock and the dates below."),
            Row::Dates => Some(
                "How dates are written and, with slashes, read. Date fields take tomorrow, \
                 fri or 5 Jan too.",
            ),
            Row::Reminders => Some(
                "Each event's own reminders, else its calendar's default (Calendars). \
                 E-mail reminders are Google's to send.",
            ),
            Row::WorkDays => Some("Times suggested by Meet with keep to the working hours too."),
            Row::Browser => Some(
                "Web links: a description's, Join, the event in Google Calendar, a place, \
                 signing in. Mail goes to the system's mail app.",
            ),
            Row::MeetingAlert => Some("Only meetings with a video call get it."),
            Row::UpdateCheck => {
                Some("Asks GitHub once a day which calzero is newest. Ctrl+Shift+U looks now.")
            }
            Row::UpdateInstall => Some(
                "A newer calzero is downloaded, its signature checked, and put in place while \
                 this one runs on. Nothing restarts by itself.",
            ),
            Row::BarAhead => Some(
                "Beside the calendar icon in the Omarchy bar; its panel lists the meetings \
                 ahead either way.",
            ),
            Row::StartLate | Row::EndEarly => {
                Some("A new event with guests is trimmed so meetings don't run back to back.")
            }
            Row::CallProvider => Some(
                "The call E J offers first. An account or a calendar (Calendars) can prefer another.",
            ),
            Row::AutoMeet => Some(
                "A new event gets its calendar's default call with its first guest; Google Meet when that is Teams with no account.",
            ),
            Row::MicrosoftAccount => {
                Some("A Microsoft 365 account, so E J can create Microsoft Teams meetings.")
            }
            Row::OwnClients => Some(
                "OAuth clients and keys used beside calzero's own: for a Workspace that blocks it, \
                 Teams meetings, address suggestions. calzero --import-clients <file> brings \
                 them into the keyring.",
            ),
            Row::AwayOffer => Some(
                "English, Czech and German names (dovolená, Urlaub, sick, …), all day or for hours. \
                 Only offered, under the toolbar: Shift+O opens it for that event, Alt+H hides it.",
            ),
            Row::AwayNew => Some("With the message; Google may e-mail their organisers."),
            Row::AwayExisting => {
                Some("Each is listed before anything is sent; free and all-day ones are kept.")
            }
            _ => None,
        }
    }

    /// Changes the row forward (`→`, `Enter`) or back (`←`); what the
    /// window has to do about it.
    pub fn change(self, p: &mut Prefs, forward: bool) -> Effect {
        match self {
            Row::Region => {
                let next = match Region::of(p.week_start, p.clock, p.dates) {
                    Some(now) => cycle(&Region::ALL, now, forward, 0),
                    // From a mix: the first, or the last.
                    None if forward => Region::ALL[0],
                    None => Region::ALL[Region::ALL.len() - 1],
                };
                (p.week_start, p.clock, p.dates) = next.sets();
                Effect::Region
            }
            Row::Dates => {
                p.dates = cycle(&DateFormat::ALL, p.dates, forward, 0);
                Effect::Look
            }
            Row::WeekStart => {
                p.week_start = if p.week_start == Weekday::Monday {
                    Weekday::Sunday
                } else {
                    Weekday::Monday
                };
                Effect::WeekStart
            }
            Row::Clock => {
                p.clock = match p.clock {
                    Clock::H24 => Clock::H12,
                    Clock::H12 => Clock::H24,
                };
                Effect::Look
            }
            Row::Theme => {
                p.theme = match p.theme {
                    Theme::Dark => Theme::Light,
                    Theme::Light => Theme::Dark,
                };
                Effect::Look
            }
            Row::Weekends => {
                p.hidden_days.toggle_weekends();
                Effect::HiddenDays
            }
            Row::Declined => {
                p.show_declined = !p.show_declined;
                Effect::Reload
            }
            Row::WorkShown => {
                p.work_shown = !p.work_shown;
                Effect::Stored
            }
            Row::WorkStart => {
                p.work_start = cycle(&WORK_STARTS, p.work_start, forward, 6);
                Effect::Stored
            }
            Row::WorkEnd => {
                p.work_end = cycle(&WORK_ENDS, p.work_end, forward, 10);
                Effect::Stored
            }
            Row::WorkDays => {
                p.work_days = cycle(&WorkDays::ALL, p.work_days, forward, 0);
                Effect::Stored
            }
            Row::Art => {
                p.art = !p.art;
                Effect::Stored
            }
            Row::Browser => Effect::Browser { forward },
            Row::Motion => {
                p.motion = !p.motion;
                Effect::Stored
            }
            Row::DefaultLength => {
                p.default_minutes = cycle(&DEFAULT_LENGTHS, p.default_minutes, forward, 1);
                Effect::Stored
            }
            Row::StartLate => {
                p.start_late = cycle(&TRIMS, p.start_late, forward, 0);
                Effect::Stored
            }
            Row::EndEarly => {
                p.end_early = cycle(&TRIMS, p.end_early, forward, 0);
                Effect::Stored
            }
            Row::Reminders => {
                p.reminders = !p.reminders;
                Effect::Stored
            }
            Row::MeetingAlert => {
                p.meeting_alert = cycle(&MeetingAlert::ALL, p.meeting_alert, forward, 2);
                Effect::Stored
            }
            Row::AlertSound => {
                p.alert_sound = !p.alert_sound;
                Effect::Stored
            }
            Row::Snooze => {
                p.snooze_minutes = cycle(&SNOOZES, p.snooze_minutes, forward, 1);
                Effect::Stored
            }
            Row::BarAhead => {
                p.bar_ahead = cycle(&BarAhead::ALL, p.bar_ahead, forward, 2);
                Effect::Stored
            }
            Row::Invites => {
                p.invite_notifications = !p.invite_notifications;
                Effect::Stored
            }
            Row::CallProvider => {
                // The window goes through the user's own links too.
                p.call_provider = Calls::default().step_provider(p.call_provider, forward);
                Effect::Stored
            }
            Row::AutoMeet => {
                p.auto_meet = cycle(&AutoMeet::ALL, p.auto_meet, forward, 0);
                Effect::Stored
            }
            Row::AwayOffer => {
                p.away_offer = !p.away_offer;
                Effect::Stored
            }
            Row::AwayNew => {
                p.away_new = !p.away_new;
                Effect::Stored
            }
            Row::AwayExisting => {
                p.away_existing = !p.away_existing;
                Effect::Stored
            }
            Row::MicrosoftAccount => Effect::Open(Link::Microsoft),
            Row::OpenAccounts => Effect::Open(Link::Accounts),
            Row::OwnClients => Effect::Open(Link::Clients),
            Row::OpenAway => Effect::Open(Link::Away),
            Row::OpenShortcuts => Effect::Open(Link::Shortcuts),
            Row::OpenAbout => Effect::Open(Link::About),
            Row::UpdateCheck => {
                p.update_check = !p.update_check;
                Effect::Stored
            }
            Row::UpdateInstall => {
                p.update_install = !p.update_install;
                Effect::Updates
            }
        }
    }
}

/// Where a search of the settings can go: a section, or one of its rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Section(Section),
    Row(Section, Row),
}

impl Place {
    /// Every section and every row, in the settings' order.
    pub fn all() -> Vec<Place> {
        Section::ALL
            .iter()
            .flat_map(|&s| {
                std::iter::once(Place::Section(s))
                    .chain(s.rows().iter().map(move |&r| Place::Row(s, r)))
            })
            .collect()
    }

    pub fn section(self) -> Section {
        match self {
            Place::Section(s) | Place::Row(s, _) => s,
        }
    }

    /// What it is called.
    pub fn title(self) -> &'static str {
        match self {
            Place::Section(s) => s.title(),
            Place::Row(_, r) => r.label(),
        }
    }

    /// The words a search finds it by besides its title: its section,
    /// its explanation, other names for it.
    pub fn keywords(self) -> String {
        match self {
            Place::Section(s) => s.description().to_owned(),
            Place::Row(s, r) => {
                format!("{} {} {}", s.title(), r.hint().unwrap_or(""), r.keywords())
            }
        }
    }
}

/// The value after (or before) `now` in `all`, round; from the one at
/// `fallback` when `now` is not among them.
fn cycle<T: Copy + PartialEq>(all: &[T], now: T, forward: bool, fallback: usize) -> T {
    let n = all.len() as isize;
    let at = all.iter().position(|v| *v == now).unwrap_or(fallback) as isize;
    all[(at + if forward { 1 } else { -1 }).rem_euclid(n) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_section_but_calendars_has_rows_and_tab_goes_round() {
        for s in Section::ALL {
            assert_eq!(s.rows().is_empty(), s == Section::Calendars, "{s:?}");
            assert!(!s.description().is_empty());
        }
        assert_eq!(Section::About.step(true), Section::General);
        assert_eq!(Section::General.step(false), Section::About);
        assert_eq!(Section::General.step(true), Section::Calendars);
    }

    #[test]
    fn a_row_goes_round_its_values_both_ways() {
        let mut p = Prefs::default();
        assert_eq!(Row::MeetingAlert.value(&p), "1 min before, with Join");
        Row::MeetingAlert.change(&mut p, true);
        assert_eq!(p.meeting_alert, MeetingAlert::Before(2));
        for _ in 0..MeetingAlert::ALL.len() {
            Row::MeetingAlert.change(&mut p, true);
        }
        assert_eq!(p.meeting_alert, MeetingAlert::Before(2), "round");
        Row::MeetingAlert.change(&mut p, false);
        Row::MeetingAlert.change(&mut p, false);
        assert_eq!(p.meeting_alert, MeetingAlert::Before(0));
        assert_eq!(Row::MeetingAlert.value(&p), "At the start, with Join");
        Row::MeetingAlert.change(&mut p, false);
        assert_eq!(Row::MeetingAlert.value(&p), "No notification");

        assert_eq!(Row::BarAhead.value(&p), "When it starts within 2 hours");
        for value in [
            "When it starts within 4 hours",
            "When it starts within 8 hours",
            "Always (the next 18 hours)",
        ] {
            Row::BarAhead.change(&mut p, true);
            assert_eq!(Row::BarAhead.value(&p), value);
        }
        Row::BarAhead.change(&mut p, true);
        assert_eq!(Row::BarAhead.value(&p), "When it starts within 30 minutes");
        Row::BarAhead.change(&mut p, true);
        assert_eq!(Row::BarAhead.value(&p), "When it starts within an hour");

        Row::Snooze.change(&mut p, true);
        assert_eq!(p.snooze_minutes, 10);
        Row::Snooze.change(&mut p, false);
        Row::Snooze.change(&mut p, false);
        assert_eq!(p.snooze_minutes, 1);
    }

    #[test]
    fn a_change_says_what_the_window_does_about_it() {
        let mut p = Prefs::default();
        assert_eq!(Row::Theme.change(&mut p, true), Effect::Look);
        assert_eq!(p.theme, Theme::Light);
        assert_eq!(Row::Weekends.change(&mut p, true), Effect::HiddenDays);
        assert_eq!(Row::Weekends.value(&p), "Hidden");
        assert_eq!(Row::Declined.change(&mut p, true), Effect::Reload);
        assert_eq!(Row::WeekStart.change(&mut p, true), Effect::WeekStart);
        let before = p;
        assert_eq!(
            Row::Browser.change(&mut p, false),
            Effect::Browser { forward: false }
        );
        assert_eq!(p, before, "the window steps the browser");
        assert_eq!(p.week_start, Weekday::Sunday);
        let before = p;
        assert_eq!(
            Row::OpenAccounts.change(&mut p, true),
            Effect::Open(Link::Accounts)
        );
        assert_eq!(p, before, "a link changes nothing");
    }

    #[test]
    fn the_call_provider_switches_and_the_microsoft_row_opens_the_connect_flow() {
        let mut p = Prefs::default();
        assert_eq!(Row::CallProvider.value(&p), "Google Meet");
        assert_eq!(Row::CallProvider.change(&mut p, true), Effect::Stored);
        assert_eq!(p.call_provider, CallProvider::Teams);
        assert_eq!(Row::CallProvider.value(&p), "Microsoft Teams");
        let before = p;
        assert_eq!(
            Row::MicrosoftAccount.change(&mut p, true),
            Effect::Open(Link::Microsoft)
        );
        assert_eq!(p, before, "a link changes nothing");
    }

    #[test]
    fn a_region_sets_the_week_the_clock_and_the_dates() {
        let mut p = Prefs::default();
        assert_eq!(Row::Region.value(&p), "International");
        assert_eq!(Row::Dates.value(&p), "16 Dec 2026");
        assert_eq!(Row::Region.change(&mut p, true), Effect::Region);
        assert_eq!(Row::Region.value(&p), "Central Europe");
        assert_eq!(Row::Dates.value(&p), "16.12.2026");
        Row::Region.change(&mut p, false);
        Row::Region.change(&mut p, false);
        assert_eq!(Row::Region.value(&p), "United States");
        assert_eq!((p.week_start, p.clock), (Weekday::Sunday, Clock::H12));
        assert_eq!(Row::Dates.change(&mut p, true), Effect::Look);
        assert_eq!(Row::Dates.value(&p), "2026-12-16");
        assert_eq!(Row::Region.value(&p), "Your own mix");
        Row::Region.change(&mut p, true);
        assert_eq!(Row::Region.value(&p), "International");
    }

    #[test]
    fn working_hours_read_on_the_clock_and_change_by_half_hours() {
        let mut p = Prefs::default();
        assert_eq!(Row::WorkStart.value(&p), "09:00");
        Row::WorkStart.change(&mut p, false);
        assert_eq!(p.work_start, 510);
        p.clock = Clock::H12;
        assert_eq!(Row::WorkStart.value(&p), "8:30 am");
        assert_eq!(Row::WorkEnd.value(&p), "6:00 pm");
        p.work_start = 720;
        assert_eq!(Row::WorkStart.value(&p), "12:00 pm");
        Row::WorkDays.change(&mut p, true);
        assert_eq!(Row::WorkDays.value(&p), "Monday to Saturday");
        Row::WorkShown.change(&mut p, true);
        assert_eq!(Row::WorkShown.value(&p), "Not shown");
    }

    #[test]
    fn every_row_is_a_place_a_search_finds() {
        let all = Place::all();
        let rows: usize = Section::ALL.iter().map(|s| s.rows().len()).sum();
        assert_eq!(all.len(), rows + Section::ALL.len());
        assert_eq!(all[0], Place::Section(Section::General));
        assert_eq!(all[1], Place::Row(Section::General, Row::Region));
        let items: Vec<(String, String)> = all
            .iter()
            .map(|p| (p.title().to_owned(), p.keywords()))
            .collect();
        let items: Vec<(&str, &str)> = items
            .iter()
            .map(|(t, k)| (t.as_str(), k.as_str()))
            .collect();
        let first = |q: &str| all[crate::view::commands::rank(q, &items)[0]];
        assert_eq!(first("browser"), Place::Row(Section::General, Row::Browser));
        assert_eq!(first("links"), Place::Row(Section::General, Row::Browser));
        assert_eq!(first("dark"), Place::Row(Section::General, Row::Theme));
        assert_eq!(
            first("teams"),
            Place::Row(Section::Conferencing, Row::CallProvider)
        );
        assert_eq!(
            first("snooze"),
            Place::Row(Section::Notifications, Row::Snooze)
        );
        assert_eq!(first("out of office"), Place::Section(Section::Away));
        assert_eq!(
            Place::Row(Section::Away, Row::AwayNew).section(),
            Section::Away
        );
    }

    #[test]
    fn an_unknown_value_cycles_from_the_fallback() {
        let mut p = Prefs {
            default_minutes: 37,
            ..Prefs::default()
        };
        Row::DefaultLength.change(&mut p, true);
        assert_eq!(p.default_minutes, 45, "from 30, the second length");
    }
}
