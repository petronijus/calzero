//! Settings (`Ctrl+,`, `G S`): a large dialog, its sections in a list on
//! the left (`calzero::view::settings`): General, Calendars,
//! Notifications, Conferencing, Out of office, Accounts, Shortcuts,
//! About.
//!
//! `↑`/`↓` choose a row, `←`/`→` (or `Enter`, `Space`) change it, `Tab` /
//! `Shift+Tab` or `1`–`8` change the section, `Esc` closes. `G C`, `G N`
//! and `G M` open Calendars, Notifications and Conferencing directly. A
//! change applies at once and is stored with the other preferences.
//!
//! Calendars lists every account's calendars; `Enter` opens one: shown,
//! colour, default calendar, and the reminders its events get by default,
//! typed as in an event (`10m, 1h email`, `none`) and sent to Google
//! (`calendarList.patch`) by `Enter`. `Esc` goes back to the list.
//!
//! Conferencing goes on, under its preferences, with the call each account
//! prefers and the user's own call links: `Enter` edits one (a name, then
//! an address; `Enter` saves), `Delete` removes it.

use std::cell::Cell;
use std::rc::Rc;

use calzero::store::CalendarKey;
use calzero::view::color::next_in_palette;
use calzero::view::commands::rank;
use calzero::view::panel::default_reminders_text;
use calzero::view::prefs::CallProvider;
use calzero::view::settings::{Effect, Link, Place, Row, Section};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::data::CalendarChange;
use super::data::CalendarRow;
use super::style::{self, Palette, palette};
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
    Call,
}

const CALENDAR_SETTINGS: [CalendarSetting; 5] = [
    CalendarSetting::Shown,
    CalendarSetting::Colour,
    CalendarSetting::Default,
    CalendarSetting::Reminders,
    CalendarSetting::Call,
];

/// A row of the Conferencing section.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CallRow {
    Pref(Row),
    /// The call an account prefers.
    Account(String),
    Link(u32),
    AddLink,
}

/// A row of the Out of office section.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AwayRow {
    /// One that is set, by its place among them.
    Ahead(usize),
    Pref(Row),
    Text(AwayText),
}

/// What an out of office starts with, typed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AwayText {
    Title,
    Message,
}

fn away_rows(view: &CalendarView) -> Vec<AwayRow> {
    let ahead = (0..view.aways().count()).map(AwayRow::Ahead);
    let mut prefs = Section::Away.rows().iter().map(|r| AwayRow::Pref(*r));
    // Those set come after Set, so that a first Enter turns nothing off.
    let set = prefs.next();
    set.into_iter()
        .chain(ahead)
        .chain(prefs)
        .chain([AwayText::Title, AwayText::Message].map(AwayRow::Text))
        .collect()
}

fn call_rows(view: &CalendarView) -> Vec<CallRow> {
    let mut rows: Vec<CallRow> = Section::Conferencing
        .rows()
        .iter()
        .map(|r| CallRow::Pref(*r))
        .collect();
    let mut accounts: Vec<String> = Vec::new();
    for r in &view.snapshot.rows {
        if !accounts.contains(&r.account) {
            accounts.push(r.account.clone());
        }
    }
    rows.extend(accounts.into_iter().map(CallRow::Account));
    rows.extend(view.calls.links.iter().map(|l| CallRow::Link(l.id)));
    rows.push(CallRow::AddLink);
    rows
}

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
    /// The call link being typed: a new one (`Some(None)`) or that one.
    pub link: Option<Option<u32>>,
    pub link_name: Entity<InputState>,
    pub link_url: Entity<InputState>,
    /// The out of office's text being typed.
    pub typing: Option<AwayText>,
    pub text: Entity<InputState>,
    pub focus: FocusHandle,
    back: FocusHandle,
    /// The page's scroll, and the row last brought into view: a row the
    /// keyboard chooses below or above what shows scrolls in.
    scroll: ScrollHandle,
    revealed: Rc<Cell<Option<Spot>>>,
    /// The search of the settings (`/`, `Ctrl+F`), while it is open.
    pub find: Option<Find>,
    _subscriptions: Vec<Subscription>,
}

/// The search of the settings: its field, what it found, the chosen one.
pub struct Find {
    pub input: Entity<InputState>,
    hits: Vec<Hit>,
    at: usize,
    _subscription: Subscription,
}

/// A setting the search found.
struct Hit {
    target: Target,
    title: String,
    detail: String,
}

/// Where a found setting is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Place(Place),
    /// A calendar, by its row in the calendar list.
    Calendar(usize),
}

/// Which row is chosen: the section, the page (0 the section's, 1 a
/// calendar's own, 2 the search), the row.
type Spot = (Section, u8, usize);

impl SettingsDialog {
    fn place(&self) -> Spot {
        if let Some(f) = &self.find {
            return (self.section, 2, f.at);
        }
        match self.calendar {
            Some(_) => (self.section, 1, self.calendar_at),
            None => (self.section, 0, self.at),
        }
    }
}

/// Where `row` of `section` is on its page: the Conferencing and Out of
/// office pages have rows of their own among the preferences.
fn page_index(view: &CalendarView, section: Section, row: Row) -> Option<usize> {
    match section {
        Section::Conferencing => call_rows(view)
            .iter()
            .position(|r| matches!(r, CallRow::Pref(x) if *x == row)),
        Section::Away => away_rows(view)
            .iter()
            .position(|r| matches!(r, AwayRow::Pref(x) if *x == row)),
        _ => section.rows().iter().position(|r| *r == row),
    }
}

/// The label of the row at `at` of `section`'s page, for the tests.
#[cfg(test)]
pub(super) fn row_label_at(view: &CalendarView, section: Section, at: usize) -> Option<String> {
    match section {
        Section::Away => match away_rows(view).get(at)? {
            AwayRow::Pref(r) => Some(r.label().to_owned()),
            _ => None,
        },
        Section::Conferencing => match call_rows(view).get(at)? {
            CallRow::Pref(r) => Some(r.label().to_owned()),
            _ => None,
        },
        _ => section.rows().get(at).map(|r| r.label().to_owned()),
    }
}

/// What the search finds for `query`, best first: sections and rows by
/// their names, values, explanations and other names; calendars by name.
fn find_hits(view: &CalendarView, query: &str, cx: &App) -> Vec<Hit> {
    if query.trim().is_empty() {
        return Vec::new();
    }
    let mut all: Vec<(Hit, String)> = Place::all()
        .into_iter()
        .map(|place| {
            let (detail, value) = match place {
                Place::Section(s) => (s.description().to_owned(), String::new()),
                Place::Row(s, r) => {
                    let value = row_value(view, r, cx);
                    (format!("{} · {value}", s.title()), value)
                }
            };
            let hit = Hit {
                target: Target::Place(place),
                title: place.title().to_owned(),
                detail,
            };
            (hit, format!("{value} {}", place.keywords()))
        })
        .collect();
    all.extend(view.snapshot.rows.iter().enumerate().map(|(i, row)| {
        let hit = Hit {
            target: Target::Calendar(i),
            title: row.name.clone(),
            detail: format!("Calendars · {}", row.account),
        };
        let words = format!(
            "{} calendar colour color default reminders shown",
            row.account
        );
        (hit, words)
    }));
    let items: Vec<(&str, &str)> = all
        .iter()
        .map(|(h, words)| (h.title.as_str(), words.as_str()))
        .collect();
    let order = rank(query, &items);
    let mut all: Vec<Option<Hit>> = all.into_iter().map(|(h, _)| Some(h)).collect();
    order.into_iter().filter_map(|i| all[i].take()).collect()
}

/// Over the chosen row: the first time it is drawn chosen, the page
/// scrolls the least that shows it whole. A wheel's scroll after that
/// stays.
fn reveal(s: &SettingsDialog) -> impl IntoElement {
    let scroll = s.scroll.clone();
    let revealed = s.revealed.clone();
    let place = s.place();
    canvas(
        move |row, window, _| {
            if revealed.replace(Some(place)) == Some(place) {
                return;
            }
            let page = scroll.bounds();
            let dy = if row.top() < page.top() {
                page.top() - row.top()
            } else if row.bottom() > page.bottom() {
                page.bottom() - row.bottom()
            } else {
                return;
            };
            if page.size.height > px(0.0) {
                let at = scroll.offset();
                scroll.set_offset(point(at.x, at.y + dy));
                window.refresh();
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl super::motion::Leave for SettingsDialog {
    fn leave(&mut self) {
        self._subscriptions.clear();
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
            s.link = None;
            s.typing = None;
            s.message = None;
            s.find = None;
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
        let link_name = cx.new(|cx| InputState::new(window, cx).placeholder("Name, Enter"));
        let link_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://… · Enter saves"));
        let name_sub = cx.subscribe_in(&link_name, window, |v, _, e: &InputEvent, window, cx| {
            if let (InputEvent::PressEnter { .. }, Some(s)) = (e, &v.settings) {
                let url = s.link_url.clone();
                url.update(cx, |f, cx| f.focus(window, cx));
            }
        });
        let url_sub = cx.subscribe_in(&link_url, window, |v, _, e: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = e {
                v.settings_save_link(window, cx);
            }
        });
        let text = cx.new(|cx| InputState::new(window, cx).placeholder("Enter saves"));
        let text_sub = cx.subscribe_in(&text, window, |v, _, e: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = e {
                v.settings_save_away_text(window, cx);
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
            link: None,
            link_name,
            link_url,
            typing: None,
            text,
            focus,
            back,
            scroll: ScrollHandle::new(),
            revealed: Rc::default(),
            find: None,
            _subscriptions: vec![sub, name_sub, url_sub, text_sub],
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
                // What was typed of a link or a text, or searched, is let
                // go.
                s.link = None;
                s.typing = None;
                s.message = None;
                s.find = None;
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
        self.dismiss_settings(window, cx);
    }

    /// `/` or `Ctrl+F`: the search of the settings, its field focused; in
    /// it, the text chosen to type over.
    pub(super) fn settings_find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = &mut self.settings else {
            return;
        };
        if let Some(f) = &s.find {
            let input = f.input.clone();
            input.update(cx, |i, cx| {
                i.focus(window, cx);
                i.select_all(window, cx);
            });
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Search the settings: browser, theme, Teams, a calendar…")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |v, input, e: &InputEvent, window, cx| match e {
                InputEvent::Change => {
                    let text = input.read(cx).value().to_string();
                    let hits = find_hits(v, &text, cx);
                    if let Some(f) = v.settings.as_mut().and_then(|s| s.find.as_mut()) {
                        f.hits = hits;
                        f.at = 0;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => v.settings_find_go(None, window, cx),
                _ => {}
            },
        );
        input.update(cx, |i, cx| i.focus(window, cx));
        s.find = Some(Find {
            input,
            hits: Vec::new(),
            at: 0,
            _subscription: sub,
        });
        cx.notify();
    }

    /// `↑`/`↓` in the search's field.
    pub(super) fn settings_find_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(f) = self.settings.as_mut().and_then(|s| s.find.as_mut())
            && !f.hits.is_empty()
        {
            let n = f.hits.len() as isize;
            f.at = (f.at as isize + by).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    /// `Enter` or a click on what the search found (`hit`, else the
    /// chosen one): the settings at it, the search closed.
    fn settings_find_go(
        &mut self,
        hit: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self
            .settings
            .as_ref()
            .and_then(|s| s.find.as_ref())
            .and_then(|f| f.hits.get(hit.unwrap_or(f.at)))
            .map(|h| h.target)
        else {
            return;
        };
        if let Some(s) = &mut self.settings {
            s.find = None;
        }
        match target {
            Target::Place(place) => self.open_settings_place(place, window, cx),
            Target::Calendar(i) => {
                self.open_settings_at(Section::Calendars, window, cx);
                if let Some(s) = &mut self.settings {
                    s.at = i;
                }
            }
        }
        cx.notify();
    }

    /// The settings at `place` (the command menu, the search): its
    /// section, the row chosen.
    pub(super) fn open_settings_place(
        &mut self,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_settings_at(place.section(), window, cx);
        if let Place::Row(section, row) = place
            && let Some(at) = page_index(self, section, row)
            && let Some(s) = &mut self.settings
        {
            s.at = at;
        }
        cx.notify();
    }

    /// Closed from wherever in them: what was typed and not saved is let go.
    pub(super) fn dismiss_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
            s.link = None;
            s.typing = None;
            s.message = None;
            s.find = None;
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
            (Section::Conferencing, _) => call_rows(self).len(),
            (Section::Away, _) => away_rows(self).len(),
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
        if section == Section::Conferencing
            && let Some(row) = call_rows(self).get(at).cloned()
            && self.call_row_change(row, forward, window, cx)
        {
            return;
        }
        let mut away = None;
        if section == Section::Away {
            match away_rows(self).get(at).copied() {
                Some(AwayRow::Text(text)) => {
                    if forward {
                        self.settings_edit_away_text(text, window, cx);
                    }
                    return;
                }
                Some(AwayRow::Ahead(i)) => {
                    let set = self.aways().nth(i).cloned();
                    if let Some(set) = set.filter(|_| forward) {
                        let series = set.master_id.is_some();
                        if series {
                            // Asked about, over no dialog.
                            self.dismiss_settings(window, cx);
                        }
                        let off = self.remove_away(set, window, cx);
                        if let Some(s) = self.settings.as_mut().filter(|_| off) {
                            s.message = Some(
                                "Turned off; meetings it declined stay declined. Ctrl+Z in the calendar undoes it for a moment."
                                    .into(),
                            );
                        }
                    }
                    return;
                }
                Some(AwayRow::Pref(row)) => away = Some(row),
                None => return,
            }
        }
        let Some(row) = away.or_else(|| section.rows().get(at).copied()) else {
            return;
        };
        match row.change(&mut self.prefs, forward) {
            Effect::Stored => cx.notify(),
            Effect::Updates => self.update_settings_changed(cx),
            Effect::Look => self.apply_look(cx),
            Effect::Region => {
                self.apply_look(cx);
                self.apply_week_start(cx);
            }
            Effect::WeekStart => self.apply_week_start(cx),
            Effect::HiddenDays => {
                let p = self.period.with_hidden(self.prefs.hidden_days);
                self.set_period(p, cx);
            }
            Effect::Reload => self.reload(cx),
            Effect::Browser { forward } => self.step_browser(forward, cx),
            Effect::Open(Link::Microsoft) => {
                // Stays in the settings window; its message shows progress.
                self.microsoft_link(cx);
                return;
            }
            Effect::Open(Link::Clients) => {
                self.remove_clients(forward, cx);
                return;
            }
            Effect::Open(link) => {
                if let Some(s) = self.settings.take() {
                    window.focus(&s.back, cx);
                    self.depart(|d| &mut d.settings, s, cx);
                }
                match link {
                    Link::Accounts => self.open_accounts(window, cx),
                    Link::Away => self.open_away(false, window, cx),
                    Link::Shortcuts => self.open_commands(true, window, cx),
                    Link::About => self.open_about(window, cx),
                    Link::Microsoft | Link::Clients => {}
                }
                return;
            }
        }
        self.prefs_changed(cx);
    }

    /// The next browser (or the one before) for links, stored off the UI
    /// thread. Before the store is open nothing changes.
    fn step_browser(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(library) = self.library.clone() else {
            return;
        };
        let links = cx.default_global::<super::links::Links>();
        links.chosen = calzero::browsers::step(&links.browsers, links.chosen.as_deref(), forward);
        library.want_browser(links.chosen.clone());
        self.save_settings(cx);
        cx.notify();
    }

    /// A change of a Conferencing row that is not only a preference; `false`
    /// when it is.
    fn call_row_change(
        &mut self,
        row: CallRow,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        match row {
            CallRow::Pref(Row::CallProvider) => {
                let now = self.calls.standing(self.prefs.call_provider);
                self.prefs.call_provider = self.calls.step_provider(now, forward);
                self.prefs_changed(cx);
            }
            CallRow::Pref(_) => return false,
            CallRow::Account(account) => {
                let next = self.calls.step(self.calls.of_account(&account), forward);
                self.change_calls(|c| c.set_account(&account, next), cx);
            }
            CallRow::Link(id) if forward => self.settings_edit_link(Some(id), window, cx),
            CallRow::AddLink if forward => self.settings_edit_link(None, window, cx),
            CallRow::Link(_) | CallRow::AddLink => {}
        }
        true
    }

    /// Changes the call links or defaults and stores them, off the UI
    /// thread. Before the store is open nothing changes: what it holds is
    /// not known yet.
    fn change_calls(
        &mut self,
        change: impl FnOnce(&mut calzero::view::calls::Calls),
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(library) = self.library.clone() else {
            self.ms_message("The calendar is still opening.", cx);
            return false;
        };
        change(&mut self.calls);
        library.want_calls(self.calls.clone());
        self.save_settings(cx);
        // An open event's call may be one of these.
        if let Some(p) = &mut self.panel
            && let Some(raw) = &p.raw
        {
            p.details = calzero::view::panel::Details::with_links(raw, &self.calls.links);
        }
        cx.notify();
        true
    }

    /// The fields of link `id`, or of a new one.
    fn settings_edit_link(&mut self, id: Option<u32>, window: &mut Window, cx: &mut Context<Self>) {
        let (name, url) = id
            .and_then(|id| self.calls.link(id))
            .map(|l| (l.name.clone(), l.url.clone()))
            .unwrap_or_default();
        if let Some(s) = &mut self.settings {
            s.link = Some(id);
            s.message = None;
            let (name_field, url_field) = (s.link_name.clone(), s.link_url.clone());
            url_field.update(cx, |f, cx| f.set_value(url, window, cx));
            name_field.update(cx, |f, cx| {
                f.set_value(name, window, cx);
                f.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// `Enter` in the link's address.
    fn settings_save_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, name, url)) = self.settings.as_ref().and_then(|s| {
            Some((
                s.link?,
                s.link_name.read(cx).value().to_string(),
                s.link_url.read(cx).value().to_string(),
            ))
        }) else {
            return;
        };
        let mut said = Ok(());
        if !self.change_calls(|c| said = c.put_link(id, &name, &url), cx) {
            return;
        }
        if let Some(s) = &mut self.settings {
            s.message = said.as_ref().err().cloned();
            if said.is_ok() {
                s.link = None;
                window.focus(&s.focus.clone(), cx);
            }
        }
        cx.notify();
    }

    /// The field of a text an out of office starts with.
    fn settings_edit_away_text(
        &mut self,
        which: AwayText,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = match which {
            AwayText::Title => self.away_texts.title.clone(),
            AwayText::Message => self.away_texts.message.clone(),
        };
        if let Some(s) = &mut self.settings {
            s.typing = Some(which);
            s.message = None;
            s.text.clone().update(cx, |f, cx| {
                f.set_value(now, window, cx);
                f.focus(window, cx);
            });
        }
        cx.notify();
    }

    /// `Enter` in it: stored off the UI thread. Before the store is open
    /// nothing changes: what it holds is not known yet.
    fn settings_save_away_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((which, text)) = self
            .settings
            .as_ref()
            .and_then(|s| Some((s.typing?, s.text.read(cx).value().trim().to_owned())))
        else {
            return;
        };
        let Some(library) = self.library.clone() else {
            self.ms_message("The calendar is still opening.", cx);
            return;
        };
        match which {
            AwayText::Title if text.is_empty() => {
                self.away_texts.title = calzero::view::away::TITLE.into();
            }
            AwayText::Title => self.away_texts.title = text,
            AwayText::Message => self.away_texts.message = text,
        }
        library.want_away_texts(self.away_texts.clone());
        self.save_settings(cx);
        if let Some(s) = &mut self.settings {
            s.typing = None;
            window.focus(&s.focus.clone(), cx);
        }
        cx.notify();
    }

    /// `Delete` on a call link's row, or on the user's own clients'.
    pub(super) fn settings_remove(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let on = self.settings.as_ref().map(|s| (s.section, s.at));
        if on.and_then(|(section, at)| section.rows().get(at)) == Some(&Row::OwnClients) {
            self.ask_to_remove_clients(cx);
            return;
        }
        let Some(at) = self
            .settings
            .as_ref()
            .filter(|s| s.section == Section::Conferencing)
            .map(|s| s.at)
        else {
            return;
        };
        if let Some(CallRow::Link(id)) = call_rows(self).get(at) {
            let id = *id;
            let was = self.calls.link(id).cloned();
            if self.change_calls(|c| c.remove_link(id), cx)
                && let Some(was) = was
            {
                if let Some(s) = &mut self.settings {
                    s.link = None;
                }
                self.ms_message(format!("{} ({}) was removed.", was.name, was.url), cx);
            }
        }
    }

    /// `Delete` on the row of the user's own OAuth clients: says what
    /// removing them does. `Enter` then does it ([`Self::remove_clients`]):
    /// another key, so one held down never answers its own question.
    fn ask_to_remove_clients(&mut self, cx: &mut Context<Self>) {
        let none = self.no_clients();
        self.ms_message(none.unwrap_or(REMOVE_CLIENTS), cx);
    }

    /// Why there are none of the user's own clients to show, if so.
    fn no_clients(&self) -> Option<&'static str> {
        let none = self.account_ops.clients().is_empty();
        none.then(|| match self.status.problems.contains_key(&None) {
            true => CLIENTS_UNREAD,
            false => NO_CLIENTS,
        })
    }

    /// `Enter` on that row: removes them once asked to, else says how to.
    fn remove_clients(&mut self, enter: bool, cx: &mut Context<Self>) {
        let asked = |s: &SettingsDialog| s.message.as_deref() == Some(REMOVE_CLIENTS);
        let asked = self.settings.as_ref().is_some_and(asked);
        if let Some(none) = self.no_clients() {
            self.ms_message(none, cx);
            return;
        }
        if !asked || !enter {
            self.ms_message(HOW_TO_CHANGE_CLIENTS, cx);
            return;
        }
        self.ms_message("Removing…", cx);
        let forget = self.account_ops.forget_clients();
        cx.spawn(async move |this, cx| {
            let done = cx.background_executor().spawn(forget).await;
            let _ = this.update(cx, |v, cx| match done {
                Ok(()) => {
                    v.ms_message("Removed.", cx);
                    v.clients_changed(cx);
                }
                Err(e) => v.ms_message(format!("Not removed: {e}"), cx),
            });
        })
        .detach();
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
                "No Microsoft app for Teams meetings: calzero --import-clients <file> brings yours.",
                cx,
            );
            return;
        }
        let (cancel, cancelled) = async_channel::bounded::<()>(1);
        match self.ms_ops.start_connect(None, cancelled) {
            Ok(pending) => {
                super::links::open(&pending.url, cx);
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
            Some(CalendarSetting::Call) => {
                let now = self.calls.of_calendar(&row.account, &row.calendar_id);
                let mut next = self.calls.step(now, forward);
                if next == Some(CallProvider::Meet) && !row.allows_meet {
                    next = self.calls.step(next, forward);
                }
                self.change_calls(|c| c.set_calendar(&row.account, &row.calendar_id, next), cx);
            }
            None => {}
        }
    }

    /// The theme, clock and dates of the settings, for everything drawn next.
    pub(super) fn apply_look(&mut self, cx: &mut Context<Self>) {
        super::style::set_look(self.prefs.theme, self.prefs.clock, self.prefs.dates, cx);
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
                .rounded(px(style::RADIUS_PX))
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
                        .text_size(px(style::TEXT_HINT_PX))
                        .child((i + 1).to_string()),
                )
        })
        .collect::<Vec<_>>();
    let body = match (s.section, s.calendar) {
        _ if s.find.is_some() => find_page(s, &p, cx),
        (Section::Calendars, Some(key)) => calendar_page(view, s, key, &p, cx),
        (Section::Calendars, None) => calendar_list(view, s, &p, cx),
        (Section::Conferencing, _) => calls_page(view, s, &p, cx),
        (Section::Away, _) => away_page(view, s, &p, cx),
        (section, _) => rows_page(view, s, section, &p, cx),
    };
    let keys = if s.find.is_some() {
        "Type to search · ↑↓ choose · Enter goes there · Esc back"
    } else if s.link.is_some() {
        "Enter goes on and saves · Esc lets go"
    } else if s.typing.is_some() {
        "Enter saves · Esc lets go"
    } else if s.section == Section::Conferencing {
        "↑↓ choose · ←→ or Enter change · Delete removes a link · Tab or 1–8 section · Esc closes"
    } else if s.calendar.is_some() {
        "↑↓ choose · ←→ or Enter change · Esc back to the calendars"
    } else {
        "↑↓ choose · ←→ or Enter change · Tab or 1–8 section · Esc closes"
    };
    Some(
        widgets::modal(&s.focus, SETTINGS_CONTEXT, cx, |v, w, cx| {
            v.dismiss_settings(w, cx)
        })
        .child(
            widgets::dialog(&p, &s.focus)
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
                                .child(widgets::heading("Settings").pb_2())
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
                                .track_scroll(&s.scroll)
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
                        .text_size(px(style::TEXT_SMALL_PX))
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
                .text_size(px(style::TEXT_TITLE_PX))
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
        .relative()
        .rounded(px(style::RADIUS_PX))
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
                    .text_size(px(style::TEXT_SMALL_PX))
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
            row_value(view, row, cx),
            row.hint(),
            i == s.at,
            p,
        )
        .when(i == s.at, |e| e.child(reveal(s)))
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

/// Out of office: its preferences, and the texts it starts with.
fn away_page(
    view: &CalendarView,
    s: &SettingsDialog,
    p: &Palette,
    cx: &mut Context<CalendarView>,
) -> Div {
    let section = Section::Away;
    let rows = away_rows(view).into_iter().enumerate().map(|(i, row)| {
        let (label, value, hint) = match row {
            AwayRow::Ahead(i) => (
                "🌴 Is set",
                view.aways()
                    .nth(i)
                    .map(|o| {
                        let account = view.row(o.cal).map(|r| r.account.clone());
                        format!(
                            "{} · {}",
                            calzero::view::away::Days::exactly(&o.time, &view.zone)
                                .label(view.prefs.clock, view.prefs.dates),
                            account.unwrap_or_default()
                        )
                    })
                    .unwrap_or_default(),
                Some("Enter or → turns it off; meetings it declined stay declined."),
            ),
            AwayRow::Pref(row) => (row.label(), row_value(view, row, cx), row.hint()),
            AwayRow::Text(AwayText::Title) => ("Title", view.away_texts.title.clone(), None),
            AwayRow::Text(AwayText::Message) => (
                "Message",
                match view.away_texts.message.as_str() {
                    "" => "No message".into(),
                    m => m.to_owned(),
                },
                Some("Declined invitations get it. Each out of office can say another."),
            ),
        };
        let edited = matches!(row, AwayRow::Text(t) if s.typing == Some(t));
        let line = row_line(
            ("settings-away", i),
            label.to_owned(),
            value,
            hint,
            i == s.at,
            p,
        )
        .when(i == s.at, |e| e.child(reveal(s)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, _, w, cx| {
                cx.stop_propagation();
                if let Some(s) = &mut v.settings {
                    s.at = i;
                }
                v.settings_change(true, w, cx);
            }),
        );
        div().child(line).when(edited, |e| {
            e.child(
                div()
                    .key_context(SETTINGS_FIELD_CONTEXT)
                    .pl(px(182.0))
                    .py_1()
                    .child(Input::new(&s.text)),
            )
        })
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

/// Conferencing: its preferences, the accounts' calls, the user's links.
fn calls_page(
    view: &CalendarView,
    s: &SettingsDialog,
    p: &Palette,
    cx: &mut Context<CalendarView>,
) -> Div {
    let section = Section::Conferencing;
    let rows = call_rows(view)
        .into_iter()
        .enumerate()
        .map(|(i, row)| {
            let (label, value, hint) = match &row {
                CallRow::Pref(row) => (
                    row.label().to_owned(),
                    row_value(view, *row, cx),
                    row.hint(),
                ),
                CallRow::Account(account) => (
                    account.clone(),
                    match view.calls.of_account(account) {
                        Some(c) => view.calls.name(c),
                        None => "The default call".into(),
                    },
                    None,
                ),
                CallRow::Link(id) => {
                    let link = view.calls.link(*id);
                    (
                        link.map(|l| l.name.clone()).unwrap_or_default(),
                        link.map(|l| l.url.clone()).unwrap_or_default(),
                        None,
                    )
                }
                CallRow::AddLink => (
                    "Add a call link".into(),
                    "Enter".into(),
                    Some("A name and an address of your own, as a Zoom room: E J offers it too."),
                ),
            };
            let edited = match (&row, s.link) {
                (CallRow::Link(id), Some(Some(e))) => *id == e,
                (CallRow::AddLink, Some(None)) => true,
                _ => false,
            };
            let line = row_line(("settings-call", i), label, value, hint, i == s.at, p)
                .when(i == s.at, |e| e.child(reveal(s)))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |v, _, w, cx| {
                        cx.stop_propagation();
                        if let Some(s) = &mut v.settings {
                            s.at = i;
                        }
                        v.settings_change(true, w, cx);
                    }),
                );
            div().child(line).when(edited, |e| {
                e.child(
                    div()
                        .key_context(SETTINGS_FIELD_CONTEXT)
                        .pl(px(182.0))
                        .py_1()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(Input::new(&s.link_name))
                        .child(Input::new(&s.link_url)),
                )
            })
        })
        .collect::<Vec<_>>();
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

/// What the row of the user's own clients says when there are none, when
/// `Enter` is pressed on the ones there are, and before it removes them.
const NO_CLIENTS: &str = "None here; calzero --import-clients <file> brings yours.";
const CLIENTS_UNREAD: &str = "Not known: the keyring could not be read.";
const HOW_TO_CHANGE_CLIENTS: &str =
    "calzero --import-clients <file> replaces them; Delete removes them.";
const REMOVE_CLIENTS: &str = "Accounts signed in with them stop syncing until they are imported \
                              again. Enter removes them.";

/// A row's value, with the live connection state filled in for the Microsoft
/// account row (which the library-side [`Row::value`] cannot know).
fn row_value(view: &CalendarView, row: Row, cx: &App) -> String {
    match row {
        Row::MicrosoftAccount => match &view.microsoft {
            Some(account) => format!("{account} · Enter to disconnect"),
            None if view.ms_busy => "Working…".to_owned(),
            None => "Not connected · Enter to connect".to_owned(),
        },
        Row::UpdateInstall => match view.updates_elsewhere() {
            Some(who) => who.into(),
            None => row.value(&view.prefs),
        },
        Row::OwnClients => match view.account_ops.clients().names() {
            names if names.is_empty() => match view.no_clients() {
                Some(CLIENTS_UNREAD) => CLIENTS_UNREAD.into(),
                _ => row.value(&view.prefs),
            },
            names => format!("{} · Delete removes them", names.join(", ")),
        },
        Row::CallProvider => view
            .calls
            .name(view.calls.standing(view.prefs.call_provider)),
        Row::Browser => match cx.try_global::<super::links::Links>() {
            Some(links) => calzero::browsers::name(&links.browsers, links.chosen.as_deref()),
            None => row.value(&view.prefs),
        },
        _ => row.value(&view.prefs),
    }
}

/// The search: its field, then what it found, best first.
fn find_page(s: &SettingsDialog, p: &Palette, cx: &mut Context<CalendarView>) -> Div {
    let Some(f) = &s.find else {
        return div();
    };
    let typed = !f.input.read(cx).value().trim().is_empty();
    let hits = f.hits.iter().enumerate().map(|(i, hit)| {
        div()
            .id(("settings-found", i))
            .relative()
            .flex()
            .flex_col()
            .px_2()
            .py_1()
            .rounded(px(style::RADIUS_PX))
            .cursor_pointer()
            .hover(|e| e.bg(p.hover))
            .when(i == f.at, |e| e.bg(p.selection).child(reveal(s)))
            .child(div().child(hit.title.clone()))
            .child(
                div()
                    .text_color(p.muted)
                    .text_size(px(style::TEXT_SMALL_PX))
                    .child(hit.detail.clone()),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    v.settings_find_go(Some(i), w, cx);
                }),
            )
    });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(heading(
            "Search",
            "Every section, row and calendar, by name, value or what it is for.",
            p,
        ))
        .child(
            div()
                .key_context(FIND_CONTEXT)
                .pb_2()
                .child(Input::new(&f.input)),
        )
        .children(hits)
        .when(typed && f.hits.is_empty(), |e| {
            e.child(
                div()
                    .px_2()
                    .text_color(p.muted)
                    .child("Nothing in the settings is called that."),
            )
        })
}

/// The key context around the search's field.
const FIND_CONTEXT: &str = "SettingsFind";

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
                    .text_size(px(style::TEXT_SMALL_PX))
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
                .rounded(px(style::RADIUS_PX))
                .relative()
                .cursor_pointer()
                .hover(|e| e.bg(p.hover))
                .when(i == s.at, |e| e.bg(p.selection).child(reveal(s)))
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
            CalendarSetting::Call => (
                "Default call",
                match view.calls.of_calendar(&row.account, &row.calendar_id) {
                    Some(c) => view.calls.name(c),
                    None => "Its account's".into(),
                }
                .into_any_element(),
                Some("The call E J offers first for its events."),
            ),
        };
        div()
            .id(("settings-calendar-row", i))
            .flex()
            .flex_col()
            .px_2()
            .py_1()
            .rounded(px(style::RADIUS_PX))
            .relative()
            .cursor_pointer()
            .hover(|e| e.bg(p.hover))
            .when(i == s.calendar_at, |e| e.bg(p.selection).child(reveal(s)))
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
                        .text_size(px(style::TEXT_SMALL_PX))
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
    widgets::dot(color.into())
}
