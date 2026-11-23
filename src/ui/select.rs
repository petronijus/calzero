//! Selecting events on the grid (see `calzero::view::selection`): a click
//! selects an event alone, `Shift`/`Ctrl`-click adds or removes it, `X`
//! toggles the one under the mouse, `N` and `B` step to the next and
//! previous, `Ctrl+A` takes every event the period shows, `Shift`-drag on
//! empty grid draws a box, `Esc` lets go. A selected event is drawn filled.

use calzero::view::selection::{self, EventKey};
use gpui_kit::*;
use jiff::civil::Date;

use super::calendar::CalendarView;

/// A box being drawn with `Shift`-drag: the exact minute pressed and the
/// one the mouse is at.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BoxDrag {
    pub anchor: (Date, f64),
    pub current: (Date, f64),
    /// What was selected before, kept (the box adds to it).
    pub adds: bool,
}

impl CalendarView {
    /// A press on an event: selects it alone, or with `Shift`/`Ctrl` adds
    /// or removes it. The grid takes the keyboard, so `N`, `X` and the
    /// edits apply.
    pub(super) fn event_press(
        &mut self,
        key: EventKey,
        e: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.draft.is_some() {
            return;
        }
        // More than one is being chosen, or another: the floating card
        // closes (what was typed in it goes, and may ask).
        if (e.modifiers.shift || e.modifiers.control) && !self.prefs.panel_docked {
            self.close_panel(window, cx);
        } else {
            self.leave_card(&key, window, cx);
        }
        if e.modifiers.shift || e.modifiers.control {
            self.selection.toggle(key);
        } else if !self.selection.keys().contains(&key) {
            // A press on a selected event keeps the others: it may be the
            // start of moving them all.
            self.selection.only(key);
        }
        if self.ask.is_some() {
            cx.notify();
            return;
        }
        window.focus(&self.grid_focus(), cx);
        self.focus_floating_card(window, cx);
        // A double click opens its panel.
        if e.click_count >= 2 {
            self.open_selected(None, window, cx);
        }
        cx.notify();
    }

    /// The mouse is over `key`'s event, or over no event (`None`). Only
    /// remembered, for `X`: nothing is redrawn.
    pub(super) fn event_hover(&mut self, key: Option<&EventKey>, _cx: &mut Context<Self>) {
        if self.hovered.as_ref() != key {
            self.hovered = key.cloned();
        }
    }

    /// `X`: the event under the mouse in or out of the selection.
    pub(super) fn toggle_hovered(&mut self, cx: &mut Context<Self>) {
        if let Some(key) = self.hovered.clone() {
            self.selection.toggle(key);
            cx.notify();
        }
    }

    /// `N` (`forward`) and `B`: the next or previous event alone; the
    /// period follows when it is elsewhere.
    pub(super) fn step_selection(&mut self, forward: bool, cx: &mut Context<Self>) {
        let items = self.shown_items();
        let Some(key) = selection::step(&items, &self.selection, self.now, &self.zone, forward)
        else {
            return;
        };
        let day = items
            .iter()
            .find(|o| key.is(o))
            .map(|o| o.start(&self.zone).to_zoned(self.zone.clone()).date());
        drop(items);
        self.selection.only(key);
        if let Some(day) = day
            && !self.period.contains(day)
        {
            self.set_period(self.period.go_to(day), cx);
        }
        cx.notify();
    }

    /// `Ctrl+A`: every event on the days the period shows.
    pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
        let days = self.period.days();
        let (Some(&first), Some(&last)) = (days.first(), days.last()) else {
            return;
        };
        let keys = selection::on_days(&self.shown_items(), first, last, &self.zone);
        self.selection.set(keys);
        cx.notify();
    }

    /// `Esc` on the grid: hides the people's overlay, else closes an open
    /// event panel, else lets go of the selection; with nothing selected,
    /// comes back from travel.
    pub(super) fn escape_grid(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.hide_overlay(cx) {
            return;
        }
        // The event panel a click opened, the keyboard left in the grid:
        // it closes before the selection goes (its event stays selected).
        if self.panel.is_some() {
            self.close_panel(window, cx);
            return;
        }
        if self.selection.is_empty() {
            self.travel_back(cx);
        } else {
            self.selection.clear();
            cx.notify();
        }
    }

    /// The box follows the mouse; what it touches is selected as it goes.
    pub(super) fn box_to(&mut self, at: (Date, f64), cx: &mut Context<Self>) {
        let Some(drag) = &mut self.box_drag else {
            return;
        };
        if drag.current == at {
            return;
        }
        drag.current = at;
        let drag = *drag;
        let mut keys =
            selection::in_box(&self.shown_items(), drag.anchor, drag.current, &self.zone);
        if drag.adds {
            let mut kept = self.box_base.clone();
            kept.extend(keys);
            keys = kept.keys().to_vec();
        }
        self.selection.set(keys);
        cx.notify();
    }
}

/// A press on `o`'s element selects it (`Shift`/`Ctrl` add or remove),
/// a double click opens its panel; the mouse over it is remembered for
/// `X`. The month's events; the time grid adds dragging to the same.
pub(super) fn event_handlers(
    e: Div,
    o: &calzero::view::occurrence::Occurrence,
    cx: &mut Context<CalendarView>,
) -> Div {
    let (press, hover, menu) = (EventKey::of(o), EventKey::of(o), EventKey::of(o));
    e.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |v, ev: &MouseDownEvent, w, cx| {
            v.event_press(press.clone(), ev, w, cx);
            cx.stop_propagation();
        }),
    )
    .on_mouse_down(
        MouseButton::Right,
        cx.listener(move |v, ev: &MouseDownEvent, w, cx| {
            v.open_event_menu(menu.clone(), ev.position, w, cx);
            cx.stop_propagation();
        }),
    )
    .on_mouse_move(cx.listener(move |v, _: &MouseMoveEvent, _, cx| v.event_hover(Some(&hover), cx)))
}
