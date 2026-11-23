//! The context menu of an event (right click): answering an invitation
//! (with or without a note), opening it, joining its call, its guests'
//! free/busy, duplicating and deleting. Every entry is a key command too
//! and does exactly what the key does, so the menu names the key; `↑`/`↓`
//! choose, `Enter` takes, `Esc` closes.

use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::*;

/// The key context of the open menu.
pub const MENU_CONTEXT: &str = "EventMenu";

/// The open menu.
pub struct EventMenu {
    pub at: Point<Pixels>,
    pub entries: Vec<(&'static str, &'static str, Box<dyn Action>)>,
    pub chosen: usize,
    pub focus: FocusHandle,
    back: FocusHandle,
}

/// The entries for `o`: its answers only when the account is invited.
fn entries(o: &Occurrence) -> Vec<(&'static str, &'static str, Box<dyn Action>)> {
    let mut list: Vec<(&'static str, &'static str, Box<dyn Action>)> = Vec::new();
    let invited = !o.edit.organizer_self && o.edit.guests > 0;
    if invited {
        list.push(("Going: yes", "E Y", Box::new(AnswerYes)));
        list.push(("Going: no", "E N", Box::new(AnswerNo)));
        list.push(("Going: maybe", "E M", Box::new(AnswerMaybe)));
        list.push(("Answer with a note…", "E ⇧Y", Box::new(AnswerYesNote)));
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
            entries: entries(&o),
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
            .rounded(px(3.0))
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
                    .w(px(220.0))
                    .p_1()
                    .flex()
                    .flex_col()
                    .bg(p.surface)
                    .border_1()
                    .border_color(p.edge)
                    .rounded(px(6.0))
                    .shadow(style::raised_shadow(&p))
                    .text_size(px(12.0))
                    .children(entries),
            )
            .into_any_element(),
    )
}
