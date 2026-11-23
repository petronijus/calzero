//! Settings (`Ctrl+,`, `G S`): a large dialog, its sections in a list on
//! the left (`calzero::view::settings`): General, Calendars,
//! Notifications, Conferencing, Accounts, Shortcuts, About.
//!
//! `↑`/`↓` choose a row, `←`/`→` (or `Enter`, `Space`) change it, `Tab` /
//! `Shift+Tab` or `1`–`7` change the section, `Esc` closes. `G C`, `G N`
//! and `G M` open Calendars, Notifications and Conferencing directly. A
//! change applies at once and is stored with the other preferences.
//!
//! Calendars lists every account's calendars; `Enter` opens one: shown,
//! colour, default calendar, and the reminders its events get by default,
//! typed as in an event (`10m, 1h email`, `none`) and sent to Google
//! (`calendarList.patch`) by `Enter`. `Esc` goes back to the list.

use calzero::store::CalendarKey;
use calzero::view::color::next_in_palette;
use calzero::view::panel::default_reminders_text;
use calzero::view::settings::{Effect, Link, Row, Section};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::data::CalendarChange;
use super::data::CalendarRow;
use super::style::{Palette, palette};
use super::widgets;

/// The key context of the dialog.
pub const SETTINGS_CONTEXT: &str = "Settings";

/// The key context of its reminders field.
pub const SETTINGS_FIELD_CONTEXT: &str = "SettingsField";

/// A row of a calendar's own settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CalendarSetting {
    Shown,
    Colour,
    Default,
    Reminders,
}

const CALENDAR_SETTINGS: [CalendarSetting; 4] = [
    CalendarSetting::Shown,
    CalendarSetting::Colour,
    CalendarSetting::Default,
    CalendarSetting::Reminders,
];

/// The open dialog.
pub struct SettingsDialog {
    pub section: Section,
    /// The chosen row of the section (in Calendars, a calendar).
    pub at: usize,
    /// Calendars: the calendar whose own settings are open.
    pub calendar: Option<CalendarKey>,
    /// The chosen row of that calendar's settings.
    pub calendar_at: usize,
    /// Its default reminders, as typed.
    pub reminders: Entity<InputState>,
    /// What the last change of a calendar said (an error, a note).
    pub message: Option<String>,
    pub focus: FocusHandle,
    back: FocusHandle,
    _subscription: Subscription,
}

impl super::motion::Leave for SettingsDialog {
    fn leave(&mut self) {
        self._subscription = Subscription::new(|| {});
    }
}

impl CalendarView {
    /// `Ctrl+,`: the dialog at General, or closed again.
    pub(super) fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.settings.is_some() {
            self.close_settings(window, cx);
            return;
        }
        self.open_settings_at(Section::General, window, cx);
    }

    /// The dialog at `section` (from `G C`, the command menu); open
    /// already, it goes there.
    pub(super) fn open_settings_at(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(s) = &mut self.settings {
            s.section = section;
            s.at = 0;
            s.calendar = None;
            s.message = None;
            window.focus(&s.focus.clone(), cx);
            cx.notify();
            return;
        }
        if self.form_or_question_open(cx) {
            return;
        }
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.current_focus(window));
        let focus = cx.focus_handle();
        let reminders =
            cx.new(|cx| InputState::new(window, cx).placeholder("10m, 1h email · none"));
        let sub = cx.subscribe_in(&reminders, window, |v, _, e: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = e {
                v.settings_save_reminders(window, cx);
            }
        });
        window.focus(&focus, cx);
        self.settings = Some(SettingsDialog {
            section,
            at: 0,
            calendar: None,
            calendar_at: 0,
            reminders,
            message: None,
            focus,
            back,
            _subscription: sub,
        });
        cx.notify();
    }

    /// The dialog at calendar `key`'s own settings (from its menu).
    pub(super) fn open_calendar_settings(
        &mut self,
        key: CalendarKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(at) = self.snapshot.rows.iter().position(|r| r.key == key) else {
            return;
        };
        self.open_settings_at(Section::Calendars, window, cx);
        if let Some(s) = &mut self.settings {
            s.at = at;
            self.settings_change(true, window, cx);
        }
    }

    /// `Esc`: out of the reminders field, then out of a calendar, then
    /// closed.
    pub(super) fn close_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.settings {
            if !s.focus.is_focused(window) {
                window.focus(&s.focus.clone(), cx);
                cx.notify();
                return;
            }
            if s.calendar.take().is_some() {
                s.message = None;
                cx.notify();
                return;
            }
        }
        if let Some(s) = self.settings.take() {
            window.focus(&s.back, cx);
            self.depart(|d| &mut d.settings, s, cx);
            cx.notify();
        }
    }

    /// `Tab` / `Shift+Tab`.
    pub(super) fn settings_section(&mut self, forward: bool, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.settings {
            s.section = s.section.step(forward);
            s.at = 0;
            s.calendar = None;
            s.message = None;
            cx.notify();
        }
    }

    /// How many rows `↑`/`↓` go through now.
    fn settings_rows(&self) -> usize {
        let Some(s) = &self.settings else {
            return 0;
        };
        match (s.section, s.calendar) {
            (Section::Calendars, Some(_)) => CALENDAR_SETTINGS.len(),
            (Section::Calendars, None) => self.snapshot.rows.len(),
            (section, _) => section.rows().len(),
        }
    }

    pub(super) fn settings_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let n = self.settings_rows() as isize;
        if let Some(s) = &mut self.settings
            && n > 0
        {
            let at = if s.calendar.is_some() {
                &mut s.calendar_at
            } else {
                &mut s.at
            };
            *at = (*at as isize + by).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    /// Changes the chosen row, forward or back; in the calendar list,
    /// opens the chosen calendar.
    pub(super) fn settings_change(
        &mut self,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(s) = &self.settings else {
            return;
        };
        let (section, at, calendar, calendar_at) = (s.section, s.at, s.calendar, s.calendar_at);
        if section == Section::Calendars {
            match calendar {
                Some(key) => self.calendar_change(key, calendar_at, forward, window, cx),
                None if forward => {
                    if let Some(row) = self.snapshot.rows.get(at) {
                        let (key, text) = (row.key, default_reminders_text(&row.default_reminders));
                        if let Some(s) = &mut self.settings {
                            s.calendar = Some(key);
                            s.calendar_at = 0;
                            s.message = None;
                            s.reminders
                                .clone()
                                .update(cx, |f, cx| f.set_value(text, window, cx));
                        }
                        cx.notify();
                    }
                }
                None => {}
            }
            return;
        }
        let Some(row) = section.rows().get(at).copied() else {
            return;
        };
        match row.change(&mut self.prefs, forward) {
            Effect::Stored => cx.notify(),
            Effect::Look => self.apply_look(cx),
            Effect::WeekStart => self.apply_week_start(cx),
            Effect::HiddenDays => {
                let p = self.period.with_hidden(self.prefs.hidden_days);
                self.set_period(p, cx);
            }
            Effect::Reload => self.reload(cx),
            Effect::Open(Link::Microsoft) => {
                // Stays in the settings window; its message shows progress.
                self.microsoft_link(cx);
                return;
            }
            Effect::Open(link) => {
                if let Some(s) = self.settings.take() {
                    window.focus(&s.back, cx);
                    self.depart(|d| &mut d.settings, s, cx);
                }
                match link {
                    Link::Accounts => self.open_accounts(window, cx),
                    Link::Shortcuts => self.open_commands(true, window, cx),
                    Link::About => self.open_about(window, cx),
                    Link::Microsoft => {}
                }
                return;
            }
        }
        self.prefs_changed(cx);
    }

    /// Enter on the Microsoft account row: connect an account, or disconnect
    /// the one connected.
    fn microsoft_link(&mut self, cx: &mut Context<Self>) {
        if self.microsoft.is_some() {
            self.disconnect_microsoft(cx);
        } else {
            self.connect_microsoft(cx);
        }
    }

    /// Shows `text` in the settings window, if it is open.
    fn ms_message(&mut self, text: impl Into<String>, cx: &mut Context<Self>) {
        if let Some(s) = &mut self.settings {
            s.message = Some(text.into());
        }
        cx.notify();
    }

    /// Persists the connected Microsoft account (or its removal) to the
    /// store, off the UI thread.
    fn remember_microsoft(&self, account: Option<String>, cx: &mut Context<Self>) {
        if let Some(library) = &self.library {
            let library = library.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = library.remember_microsoft(account.as_deref());
                })
                .detach();
        }
    }

    /// Opens the Microsoft consent page and waits for the connection.
    fn connect_microsoft(&mut self, cx: &mut Context<Self>) {
        if self.ms_busy {
            self.ms_message("A Microsoft connection is already under way.", cx);
            return;
        }
        if !self.ms_ops.configured() {
            self.ms_message(
                "This build has no Microsoft app, so Teams conferencing is off.",
                cx,
            );
            return;
        }
        let (cancel, cancelled) = async_channel::bounded::<()>(1);
        match self.ms_ops.start_connect(None, cancelled) {
            Ok(pending) => {
                cx.open_url(&pending.url);
                self.ms_busy = true;
                self.ms_connect_cancel = Some(cancel);
                self.ms_connect_seq += 1;
                let seq = self.ms_connect_seq;
                self.ms_message("Opening the browser — finish the sign-in there.", cx);
                let finish = pending.finish;
                cx.spawn(async move |this, cx| {
                    let result = cx.background_executor().spawn(finish).await;
                    let _ = this.update(cx, |v, cx| v.microsoft_connected(seq, result, cx));
                })
                .detach();
            }
            Err(e) => self.ms_message(e, cx),
        }
    }

    /// A connection attempt ended; the one the dialog still waits for updates
    /// it.
    fn microsoft_connected(
        &mut self,
        seq: u64,
        result: Result<String, String>,
        cx: &mut Context<Self>,
    ) {
        if seq != self.ms_connect_seq {
            return;
        }
        self.ms_busy = false;
        self.ms_connect_cancel = None;
        match result {
            Ok(account) => {
                self.microsoft = Some(account.clone());
                self.remember_microsoft(Some(account.clone()), cx);
                self.ms_message(format!("Connected as {account}."), cx);
            }
            Err(e) => self.ms_message(format!("Not connected: {e}"), cx),
        }
    }

    /// Forgets the connected Microsoft account.
    fn disconnect_microsoft(&mut self, cx: &mut Context<Self>) {
        if self.ms_busy {
            self.ms_message("A Microsoft connection is already under way.", cx);
            return;
        }
        let Some(account) = self.microsoft.clone() else {
            return;
        };
        self.ms_busy = true;
        self.ms_connect_cancel = None;
        self.ms_connect_seq += 1;
        let seq = self.ms_connect_seq;
        self.ms_message("Disconnecting…", cx);
        let forget = self.ms_ops.disconnect(account);
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(forget).await;
            let _ = this.update(cx, |v, cx| v.microsoft_disconnected(seq, result, cx));
        })
        .detach();
    }

    /// A disconnect ended.
    fn microsoft_disconnected(
        &mut self,
        seq: u64,
        result: Result<(), String>,
        cx: &mut Context<Self>,
    ) {
        if seq != self.ms_connect_seq {
            return;
        }
        self.ms_busy = false;
        match result {
            Ok(()) => {
                self.microsoft = None;
                self.remember_microsoft(None, cx);
                self.ms_message("Disconnected.", cx);
            }
            Err(e) => self.ms_message(format!("Could not disconnect: {e}"), cx),
        }
    }

    /// A change to calendar `key`'s own row `at`.
    fn calendar_change(
        &mut self,
        key: CalendarKey,
        at: usize,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.snapshot.rows.iter().find(|r| r.key == key).cloned() else {
            return;
        };
        match CALENDAR_SETTINGS.get(at) {
            Some(CalendarSetting::Shown) => self.toggle_calendar_shown(key, cx),
            Some(CalendarSetting::Colour) => {
                let next = if forward {
                    Some(next_in_palette(row.color_override.as_deref()).to_owned())
                } else {
                    None
                };
                self.set_calendar_color(key, next, cx);
            }
            Some(CalendarSetting::Default) => {
                let message = if row.is_default {
                    None
                } else if row.can_write {
                    self.change_calendar(CalendarChange::Default(key), cx);
                    None
                } else {
                    Some(format!(
                        "{} takes no new events: it cannot be the default",
                        row.name
                    ))
                };
                if let Some(s) = &mut self.settings {
                    s.message = message;
                }
                cx.notify();
            }
            Some(CalendarSetting::Reminders) => {
                if let Some(s) = &self.settings {
                    let field = s.reminders.clone();
                    field.update(cx, |f, cx| f.focus(window, cx));
                }
                cx.notify();
            }
            None => {}
        }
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

    /// `Enter` in the reminders field: they go to Google.
    fn settings_save_reminders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((key, text)) = self
            .settings
            .as_ref()
            .and_then(|s| Some((s.calendar?, s.reminders.read(cx).value().to_string())))
        else {
            return;
        };
        let message = match self.set_default_reminders(key, &text, cx) {
            Ok(()) => Some("Sending to Google…".into()),
            Err(why) => Some(why),
        };
        if let Some(s) = &mut self.settings {
            s.message = message;
            window.focus(&s.focus.clone(), cx);
        }
        cx.notify();
    }
}

/// The dialog, over the views.
pub fn render(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let s = view.settings.as_ref()?;
    let p = palette();
    let nav = Section::ALL
        .iter()
        .enumerate()
        .map(|(i, section)| {
            let section = *section;
            let on = section == s.section;
            div()
                .id(("settings-section", i))
                .flex()
                .items_center()
                .justify_between()
                .px_2()
                .py(px(5.0))
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|e| e.bg(p.hover))
                .when(on, |e| e.bg(p.selection).font_weight(FontWeight::SEMIBOLD))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();
                        v.open_settings_at(section, w, cx);
                    }),
                )
                .child(section.title())
                .child(
                    div()
                        .text_color(p.faint)
                        .text_size(px(10.0))
                        .child((i + 1).to_string()),
                )
        })
        .collect::<Vec<_>>();
    let body = match (s.section, s.calendar) {
        (Section::Calendars, Some(key)) => calendar_page(view, s, key, &p, cx),
        (Section::Calendars, None) => calendar_list(view, s, &p, cx),
        (section, _) => rows_page(view, s, section, &p, cx),
    };
    let keys = if s.calendar.is_some() {
        "↑↓ choose · ←→ or Enter change · Esc back to the calendars"
    } else {
        "↑↓ choose · ←→ or Enter change · Tab or 1–7 section · Esc closes"
    };
    Some(
        widgets::modal(&s.focus, SETTINGS_CONTEXT, cx)
            .child(
                widgets::panel(&p)
                    .w(px(820.0))
                    .h(px(560.0))
                    .p_0()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .child(
                                div()
                                    .w(px(190.0))
                                    .flex_none()
                                    .p_3()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .border_r_1()
                                    .border_color(p.border)
                                    .child(
                                        div()
                                            .pb_2()
                                            .text_size(px(14.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child("Settings"),
                                    )
                                    .children(nav),
                            )
                            .child(
                                div()
                                    .id("settings-body")
                                    .flex_1()
                                    .min_w_0()
                                    .p_4()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .overflow_y_scroll()
                                    .child(body),
                            ),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_2()
                            .flex()
                            .justify_between()
                            .border_t_1()
                            .border_color(p.border)
                            .text_color(p.muted)
                            .text_size(px(11.0))
                            .child(keys)
                            .child(format!(
                                "calzero {} · About: Ctrl+Shift+I",
                                calzero::version::THIS.version
                            )),
                    ),
            )
            .into_any_element(),
    )
}

/// A section's title and line, over its rows.
fn heading(title: &str, description: &str, p: &Palette) -> Div {
    div()
        .pb_2()
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.to_owned()),
        )
        .child(div().text_color(p.muted).child(description.to_owned()))
}

/// One row: label, value, the keys that change it; its hint under it.
fn row_line(
    id: (&'static str, usize),
    label: String,
    value: String,
    hint: Option<&'static str>,
    chosen: bool,
    p: &Palette,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .px_2()
        .py_1()
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(|e| e.bg(p.hover))
        .when(chosen, |e| e.bg(p.selection))
        .child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(170.0))
                        .flex_none()
                        .text_color(p.muted)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(value))
                .child(div().text_color(p.faint).child("← →")),
        )
        .when_some(hint, |e, hint| {
            e.child(
                div()
                    .pl(px(182.0))
                    .text_color(p.faint)
                    .text_size(px(11.0))
                    .child(hint),
            )
        })
}

/// A section made of preference rows.
fn rows_page(
    view: &CalendarView,
    s: &SettingsDialog,
    section: Section,
    p: &Palette,
    cx: &mut Context<CalendarView>,
) -> Div {
    let rows = section.rows().iter().enumerate().map(|(i, row)| {
        let row: Row = *row;
        row_line(
            ("settings-row", i),
            row.label().to_owned(),
            row_value(view, row),
            row.hint(),
            i == s.at,
            p,
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, _, w, cx| {
                cx.stop_propagation();
                if let Some(s) = &mut v.settings {
                    s.at = i;
                }
                v.settings_change(true, w, cx);
            }),
        )
    });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(heading(section.title(), section.description(), p))
        .children(rows)
        .when_some(s.message.clone(), |e, m| {
            e.child(div().pt_2().text_color(p.foreground).child(m))
        })
}

/// A row's value, with the live connection state filled in for the Microsoft
/// account row (which the library-side [`Row::value`] cannot know).
fn row_value(view: &CalendarView, row: Row) -> String {
    match row {
        Row::MicrosoftAccount => match &view.microsoft {
            Some(account) => format!("{account} · Enter to disconnect"),
            None if view.ms_busy => "Working…".to_owned(),
            None => "Not connected · Enter to connect".to_owned(),
        },
        _ => row.value(&view.prefs),
    }
}

/// Calendars: every account's calendars, by account.
fn calendar_list(
    view: &CalendarView,
    s: &SettingsDialog,
    p: &Palette,
    cx: &mut Context<CalendarView>,
) -> Div {
    let mut list = div().flex().flex_col().gap_1().child(heading(
        Section::Calendars.title(),
        Section::Calendars.description(),
        p,
    ));
    let mut account: Option<&str> = None;
    for (i, row) in view.snapshot.rows.iter().enumerate() {
        if account != Some(row.account.as_str()) {
            account = Some(row.account.as_str());
            list = list.child(
                div()
                    .pt_2()
                    .text_color(p.muted)
                    .text_size(px(11.0))
                    .child(row.account.clone()),
            );
        }
        let reminders = default_reminders_text(&row.default_reminders);
        let detail = format!(
            "{}{} · reminders {reminders}",
            if row.shown { "shown" } else { "hidden" },
            if row.is_default { " · default" } else { "" },
        );
        list = list.child(
            div()
                .id(("settings-calendar", i))
                .flex()
                .items_center()
                .gap_3()
                .px_2()
                .py_1()
                .rounded(px(4.0))
                .cursor_pointer()
                .hover(|e| e.bg(p.hover))
                .when(i == s.at, |e| e.bg(p.selection))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();
                        if let Some(s) = &mut v.settings {
                            s.at = i;
                        }
                        v.settings_change(true, w, cx);
                    }),
                )
                .child(swatch(row))
                .child(div().flex_1().min_w_0().child(row.name.clone()))
                .child(div().text_color(p.muted).child(detail))
                .child(div().text_color(p.faint).child("Enter")),
        );
    }
    list
}

/// One calendar's own settings.
fn calendar_page(
    view: &CalendarView,
    s: &SettingsDialog,
    key: CalendarKey,
    p: &Palette,
    cx: &mut Context<CalendarView>,
) -> Div {
    let Some(row) = view.snapshot.rows.iter().find(|r| r.key == key) else {
        return div().child("This calendar is gone.");
    };
    let rows = CALENDAR_SETTINGS.iter().enumerate().map(|(i, setting)| {
        let (label, value, hint): (&str, AnyElement, Option<&'static str>) = match setting {
            CalendarSetting::Shown => (
                "Shown",
                (if row.shown { "Yes" } else { "No, hidden" }).into_any_element(),
                None,
            ),
            CalendarSetting::Colour => (
                "Colour",
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(swatch(row))
                    .child(if row.color_override.is_some() {
                        "Your colour (← Google's)"
                    } else {
                        "Google's colour"
                    })
                    .into_any_element(),
                None,
            ),
            CalendarSetting::Default => (
                "Default calendar",
                (if row.is_default {
                    "Yes: new events go here"
                } else if row.can_write {
                    "No · Enter makes it the default"
                } else {
                    "No (it takes no new events)"
                })
                .into_any_element(),
                None,
            ),
            CalendarSetting::Reminders => (
                "Default reminders",
                div()
                    .key_context(SETTINGS_FIELD_CONTEXT)
                    .child(Input::new(&s.reminders))
                    .into_any_element(),
                Some(
                    "What its events with \"default\" reminders get. 10m, 1h email, 1d, \
                     none · Enter saves at Google",
                ),
            ),
        };
        div()
            .id(("settings-calendar-row", i))
            .flex()
            .flex_col()
            .px_2()
            .py_1()
            .rounded(px(4.0))
            .cursor_pointer()
            .hover(|e| e.bg(p.hover))
            .when(i == s.calendar_at, |e| e.bg(p.selection))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    if w.default_prevented() {
                        return;
                    }
                    cx.stop_propagation();
                    if let Some(s) = &mut v.settings {
                        s.calendar_at = i;
                    }
                    v.settings_change(true, w, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .w(px(170.0))
                            .flex_none()
                            .text_color(p.muted)
                            .child(label),
                    )
                    .child(div().flex_1().min_w_0().child(value)),
            )
            .when_some(hint, |e, hint| {
                e.child(
                    div()
                        .pl(px(182.0))
                        .text_color(p.faint)
                        .text_size(px(11.0))
                        .child(hint),
                )
            })
    });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(heading(
            &row.name,
            &format!("{} · {}", row.account, row.calendar_id),
            p,
        ))
        .children(rows)
        .when_some(s.message.clone(), |e, m| {
            e.child(div().pt_2().text_color(p.foreground).child(m))
        })
}

/// A calendar's colour dot.
fn swatch(row: &CalendarRow) -> Div {
    let color = row
        .color
        .map(|c| rgb(c.shown().to_u32()))
        .unwrap_or_else(|| rgb(0x888888));
    div().size(px(10.0)).rounded_full().bg(color)
}
