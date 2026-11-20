//! Settings (`Ctrl+,`): the first day of the week, the clock, how long a
//! new event is, how much later a new meeting starts and how much earlier
//! it ends, which new meetings get a Google Meet call, the theme,
//! declined events, weekends and whether dialogs and panels move. `↑`/`↓`
//! choose a row, `←`/`→` (or `Enter`, `Space`) change it, `Esc` closes.
//! A change applies at once and is stored with the other preferences.

use calzero::view::clock::Clock;
use calzero::view::prefs::{AutoMeet, DEFAULT_LENGTHS, TRIMS, Theme};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::Weekday;

use super::calendar::CalendarView;
use super::style::palette;
use super::widgets;

/// The key context of the dialog.
pub const SETTINGS_CONTEXT: &str = "Settings";

/// The rows, in order.
const ROWS: usize = 10;

/// The open dialog: the chosen row.
pub struct SettingsDialog {
    pub at: usize,
    pub focus: FocusHandle,
    back: FocusHandle,
}

impl CalendarView {
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.question_pending(cx) {
            return;
        }
        if self.settings.is_some() {
            self.close_settings(window, cx);
            return;
        }
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.current_focus(window));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.settings = Some(SettingsDialog { at: 0, focus, back });
        cx.notify();
    }

    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = self.settings.take() {
            window.focus(&s.back, cx);
            self.depart(|d| &mut d.settings, s, cx);
            cx.notify();
        }
    }

    pub(super) fn settings_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.settings {
            s.at = (s.at as isize + by).rem_euclid(ROWS as isize) as usize;
            cx.notify();
        }
    }

    /// Changes the chosen row's value, forward or back.
    pub(super) fn settings_change(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(at) = self.settings.as_ref().map(|s| s.at) else {
            return;
        };
        match at {
            0 => {
                self.prefs.week_start = if self.prefs.week_start == Weekday::Monday {
                    Weekday::Sunday
                } else {
                    Weekday::Monday
                };
                self.apply_week_start(cx);
            }
            1 => {
                self.prefs.clock = match self.prefs.clock {
                    Clock::H24 => Clock::H12,
                    Clock::H12 => Clock::H24,
                };
                self.apply_look(cx);
            }
            2 => {
                let i = DEFAULT_LENGTHS
                    .iter()
                    .position(|m| *m == self.prefs.default_minutes)
                    .unwrap_or(1) as isize;
                let n = DEFAULT_LENGTHS.len() as isize;
                let next = (i + if forward { 1 } else { -1 }).rem_euclid(n);
                self.prefs.default_minutes = DEFAULT_LENGTHS[next as usize];
            }
            3 => self.prefs.start_late = step_trim(self.prefs.start_late, forward),
            4 => self.prefs.end_early = step_trim(self.prefs.end_early, forward),
            5 => {
                let all = AutoMeet::ALL;
                let i = all
                    .iter()
                    .position(|m| *m == self.prefs.auto_meet)
                    .unwrap_or(0) as isize;
                let n = all.len() as isize;
                self.prefs.auto_meet =
                    all[(i + if forward { 1 } else { -1 }).rem_euclid(n) as usize];
            }
            6 => {
                self.prefs.theme = match self.prefs.theme {
                    Theme::Dark => Theme::Light,
                    Theme::Light => Theme::Dark,
                };
                self.apply_look(cx);
            }
            7 => {
                self.prefs.show_declined = !self.prefs.show_declined;
                self.reload(cx);
            }
            8 => {
                self.prefs.hidden_days.toggle_weekends();
                let p = self.period.with_hidden(self.prefs.hidden_days);
                self.set_period(p, cx);
            }
            _ => {
                self.prefs.motion = !self.prefs.motion;
                cx.notify();
            }
        }
        self.prefs_changed(cx);
    }

    /// The theme and clock of the settings, for everything drawn next.
    pub(super) fn apply_look(&mut self, cx: &mut Context<Self>) {
        super::style::set_look(self.prefs.theme, self.prefs.clock, cx);
        cx.notify();
    }

    /// The period again, its weeks starting on the day the settings say.
    pub(super) fn apply_week_start(&mut self, cx: &mut Context<Self>) {
        if self.period.week_start() == self.prefs.week_start {
            return;
        }
        // Today when it is shown, else the middle of what is: the same
        // days stay in sight.
        let days = self.period.days();
        let anchor = if self.period.contains(self.today) {
            self.today
        } else {
            days.get(days.len() / 2)
                .copied()
                .unwrap_or(self.period.start())
        };
        let p = calzero::view::period::Period::containing(
            self.period.kind(),
            anchor,
            self.prefs.week_start,
        )
        .with_hidden(self.prefs.hidden_days);
        self.set_period(p, cx);
    }
}

/// The next of [`TRIMS`] after `now`, forward or back.
fn step_trim(now: i64, forward: bool) -> i64 {
    let i = TRIMS.iter().position(|m| *m == now).unwrap_or(0) as isize;
    let n = TRIMS.len() as isize;
    TRIMS[(i + if forward { 1 } else { -1 }).rem_euclid(n) as usize]
}

/// The dialog, over the views.
pub fn render(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let s = view.settings.as_ref()?;
    let p = palette();
    let prefs = &view.prefs;
    let rows: [(&str, String); ROWS] = [
        (
            "Week starts on",
            if prefs.week_start == Weekday::Sunday {
                "Sunday"
            } else {
                "Monday"
            }
            .into(),
        ),
        (
            "Clock",
            match prefs.clock {
                Clock::H24 => "24 hours (14:30)",
                Clock::H12 => "12 hours (2:30 pm)",
            }
            .into(),
        ),
        (
            "New events last",
            format!("{} minutes", prefs.default_minutes),
        ),
        (
            "Meetings start",
            match prefs.start_late {
                0 => "On time".into(),
                m => format!("{m} minutes late"),
            },
        ),
        (
            "Meetings end",
            match prefs.end_early {
                0 => "On time".into(),
                m => format!("{m} minutes early"),
            },
        ),
        (
            "Google Meet",
            match prefs.auto_meet {
                AutoMeet::Every => "Added to every meeting",
                AutoMeet::WorkOnly => "Added on work accounts",
                AutoMeet::Off => "Added by hand (E J)",
            }
            .into(),
        ),
        (
            "Theme",
            match prefs.theme {
                Theme::Dark => "Dark",
                Theme::Light => "Light",
            }
            .into(),
        ),
        (
            "Declined events",
            if prefs.show_declined {
                "Shown"
            } else {
                "Hidden"
            }
            .into(),
        ),
        (
            "Weekends",
            if prefs.hidden_days.contains(Weekday::Saturday)
                && prefs.hidden_days.contains(Weekday::Sunday)
            {
                "Hidden"
            } else {
                "Shown"
            }
            .into(),
        ),
        ("Animations", if prefs.motion { "On" } else { "Off" }.into()),
    ];
    let list: Vec<Div> = rows
        .into_iter()
        .enumerate()
        .map(|(i, (label, value))| {
            div()
                .flex()
                .items_center()
                .gap_3()
                .px_2()
                .py_1()
                .rounded(px(4.0))
                .cursor_pointer()
                .when(i == s.at, |e| e.bg(p.selection))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, _, cx| {
                        cx.stop_propagation();
                        if let Some(s) = &mut v.settings {
                            s.at = i;
                        }
                        v.settings_change(true, cx);
                    }),
                )
                .child(div().w(px(160.0)).text_color(p.muted).child(label))
                .child(div().flex_1().child(value))
                .child(div().text_color(p.muted).child("← →"))
        })
        .collect();
    Some(
        widgets::modal(&s.focus, SETTINGS_CONTEXT, cx)
            .child(
                widgets::panel(&p)
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Settings"))
                    .children(list)
                    .child(
                        div()
                            .pt_2()
                            .text_color(p.muted)
                            .text_size(px(11.0))
                            .child("↑↓ choose · ←→ or Enter change · Esc closes"),
                    )
                    .child(div().text_color(p.muted).text_size(px(11.0)).child(format!(
                        "calzero {} · About: Ctrl+Shift+I",
                        calzero::version::THIS.version
                    ))),
            )
            .into_any_element(),
    )
}
