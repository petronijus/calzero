//! The menu of a calendar in the list (its three dots, a right click or
//! `O`), and the context menu of an event (right click): answering an invitation
//! (with or without a note), opening it, joining its call, its guests'
//! free/busy, duplicating and deleting. Every entry is a key command too
//! and does exactly what the key does, so the menu names the key; `↑`/`↓`
//! choose, `Enter` takes, `Esc` closes.

use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::data::CalendarRow;
use super::style::{self, palette};
use super::*;
use calzero::store::CalendarKey;

/// The key context of the open menu.
pub const MENU_CONTEXT: &str = "EventMenu";

/// How wide a menu is, and how high about an entry.
const WIDTH_PX: f32 = 220.0;
const ENTRY_PX: f32 = 26.0;

/// The open menu.
pub struct EventMenu {
    pub at: Point<Pixels>,
    pub entries: Vec<(&'static str, &'static str, Box<dyn Action>)>,
    pub chosen: usize,
    pub focus: FocusHandle,
    back: FocusHandle,
}

/// The entries for `o`: its answers only when the account is invited.
fn entries(o: &Occurrence, time_off: bool) -> Vec<(&'static str, &'static str, Box<dyn Action>)> {
    let mut list: Vec<(&'static str, &'static str, Box<dyn Action>)> = Vec::new();
    let invited = !o.edit.organizer_self && o.edit.guests > 0;
    if invited {
        list.push(("Going: yes", "E Y", Box::new(AnswerYes)));
        list.push(("Going: no", "E N", Box::new(AnswerNo)));
        list.push(("Going: maybe", "E M", Box::new(AnswerMaybe)));
        list.push(("Answer with a note…", "E ⇧Y", Box::new(AnswerYesNote)));
    }
    if time_off {
        list.push(("🌴 Set out of office…", "⇧O", Box::new(OpenAway)));
    }
    list.push(("Open", "Enter", Box::new(OpenEvent)));
    list.push(("Join the call", "Ctrl+J", Box::new(JoinCall)));
    if o.edit.guests > 0 {
        list.push(("Guests' free/busy", "E F", Box::new(GuestOverlay)));
    }
    list.push(("E-mail the guests", "E E", Box::new(MailGuests)));
    list.push(("Duplicate", "Ctrl+D", Box::new(DuplicateEvents)));
    list.push(("Export (ICS)", "E X", Box::new(ExportEvents)));
    list.push(("Open in Google Calendar", "E O", Box::new(OpenInGoogle)));
    list.push(("Delete", "Del", Box::new(DeleteEvents)));
    list
}

/// The entries for a calendar of the list: what it can have done to it.
fn calendar_entries(row: &CalendarRow) -> Vec<(&'static str, &'static str, Box<dyn Action>)> {
    let mut list: Vec<(&'static str, &'static str, Box<dyn Action>)> = vec![
        (
            if row.shown { "Hide" } else { "Show" },
            "Space",
            Box::new(ToggleCalendar),
        ),
        ("Colour…", "Alt+C", Box::new(CalendarColors)),
    ];
    if row.color_override.is_some() {
        list.push(("Google's colour", "⇧C", Box::new(ResetCalendarColor)));
    }
    if row.can_write && !row.is_default {
        list.push(("Make default", "Enter", Box::new(MakeDefaultCalendar)));
    }
    list.push(("Move up", "Alt+↑", Box::new(MoveCalendarUp)));
    list.push(("Move down", "Alt+↓", Box::new(MoveCalendarDown)));
    list.push(("Calendar settings…", "S", Box::new(CalendarSettings)));
    if row.can_unpin {
        list.push(("Remove from list…", "Del", Box::new(RemoveCalendar)));
    }
    list
}

impl CalendarView {
    /// A right click on event `key` at `at`: it becomes the selection
    /// (unless it is in it already), and its menu opens there.
    pub(super) fn open_event_menu(
        &mut self,
        key: EventKey,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(o) = self.shown(&key) else {
            return;
        };
        self.leave_card(&key, window, cx);
        if self.ask.is_some() {
            cx.notify();
            return;
        }
        // The clicked event is the one the single-event commands act on:
        // the last of the selection.
        if self.selection.contains(&o) {
            let mut keys: Vec<EventKey> = self
                .selection
                .keys()
                .iter()
                .filter(|k| **k != key)
                .cloned()
                .collect();
            keys.push(key);
            self.selection.set(keys);
        } else {
            self.selection.only(key);
        }
        // The event's own card, when it alone is meant, keeps the keyboard.
        let back = match &self.panel {
            Some(p)
                if !self.prefs.panel_docked
                    && matches!(self.selection.keys(), [only] if *only == p.key) =>
            {
                p.focus.clone()
            }
            _ => self.current_focus(window),
        };
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.menu = Some(EventMenu {
            at,
            entries: entries(&o, self.time_off(&o)),
            chosen: 0,
            focus,
            back,
        });
        cx.notify();
    }

    /// The menu of calendar `key`, its corner at `at`: the row becomes the
    /// list's chosen one, which the entries' commands act on.
    pub(super) fn open_calendar_menu(
        &mut self,
        key: CalendarKey,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(row) = self.snapshot.rows.iter().find(|r| r.key == key) else {
            return;
        };
        if self.ask.is_some() {
            return;
        }
        let entries = calendar_entries(row);
        // As a click on the row: a `Del` meant for this calendar must not
        // delete the events selected in the grid, and a removal is asked
        // about anew.
        self.selection.clear();
        self.confirm_unpin = None;
        self.set_palette(None, cx);
        self.selected_calendar = Some(key);
        let size = window.viewport_size();
        let height = px(entries.len() as f32 * ENTRY_PX + 10.0);
        let at = point(
            at.x.min(size.width - px(WIDTH_PX + 8.0)).max(px(0.0)),
            at.y.min(size.height - height - px(8.0)).max(px(0.0)),
        );
        // A field beside the list keeps the keyboard afterwards.
        let back = window
            .focused(cx)
            .unwrap_or_else(|| self.current_focus(window));
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.menu = Some(EventMenu {
            at,
            entries,
            chosen: 0,
            focus,
            back,
        });
        cx.notify();
    }

    pub(super) fn menu_step(&mut self, by: isize, cx: &mut Context<Self>) {
        if let Some(m) = &mut self.menu {
            let n = m.entries.len() as isize;
            m.chosen = (m.chosen as isize + by).rem_euclid(n) as usize;
            cx.notify();
        }
    }

    /// `Enter` or a click: the entry's command, from where the keyboard
    /// was.
    pub(super) fn menu_take(
        &mut self,
        i: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(m) = self.menu.take() else {
            return;
        };
        window.focus(&m.back, cx);
        let action = m
            .entries
            .get(i.unwrap_or(m.chosen))
            .map(|(_, _, action)| action.boxed_clone());
        self.depart(|d| &mut d.menu, m, cx);
        if let Some(action) = action {
            window.dispatch_action(action, cx);
        }
        cx.notify();
    }

    pub(super) fn menu_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(m) = self.menu.take() {
            window.focus(&m.back, cx);
            self.depart(|d| &mut d.menu, m, cx);
            cx.notify();
        }
    }
}

/// The open menu, over everything.
pub fn render(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let m = view.menu.as_ref()?;
    let p = palette();
    let entries = m.entries.iter().enumerate().map(|(i, (label, key, _))| {
        div()
            .flex()
            .gap_3()
            .px_2()
            .py(px(3.0))
            .rounded(px(style::RADIUS_PX))
            .cursor_pointer()
            .when(i == m.chosen, |e| e.bg(p.selection))
            .hover(|e| e.bg(p.hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    cx.stop_propagation();
                    v.menu_take(Some(i), w, cx);
                }),
            )
            .child(div().flex_1().child(*label))
            .child(div().text_color(p.muted).child(*key))
    });
    Some(
        div()
            .absolute()
            .inset_0()
            .occlude()
            // A click beside the menu closes it.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, w, cx| v.menu_close(w, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|v, _, w, cx| v.menu_close(w, cx)),
            )
            .child(
                div()
                    .key_context(MENU_CONTEXT)
                    .track_focus(&m.focus)
                    .absolute()
                    .left(m.at.x)
                    .top(m.at.y)
                    .w(px(WIDTH_PX))
                    .p_1()
                    .flex()
                    .flex_col()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.edge)
                    .rounded(px(style::RADIUS_RAISED_PX))
                    .shadow(style::raised_shadow(&p))
                    .text_size(px(style::TEXT_PX))
                    .children(entries),
            )
            .into_any_element(),
    )
}
