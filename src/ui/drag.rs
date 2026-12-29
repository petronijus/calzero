//! Dragging events that exist on the time grid: the body moves an event
//! (every selected one, by as much), the top and bottom edges move its
//! start and end. The drag snaps like a new event's (15 minutes, `Alt` an
//! hour, `Ctrl+Alt` five minutes) and shows where the events land while
//! it goes; letting go sends the change (`edit.rs`), with `Ctrl` held at
//! once to this instance and nobody told. A drag that started with `Alt`
//! leaves the events where they are and makes copies where it ends.

use calzero::event::EventTime;
use calzero::view::create::Snap;
use calzero::view::edit::{self, Grip};
use calzero::view::occurrence::Occurrence;
use calzero::view::selection::EventKey;
use gpui_kit::*;
use jiff::civil::Date;

use super::calendar::CalendarView;

/// How far the mouse moves before a press on an event becomes a drag.
const DRAG_SLOP_PX: f32 = 4.0;

/// A press on an event, and the drag it may become.
#[derive(Debug, Clone, PartialEq)]
pub struct EventDrag {
    pub key: EventKey,
    pub grip: Grip,
    /// The exact minute pressed and the one the mouse is at.
    pub from: (Date, f64),
    pub to: (Date, f64),
    pressed_y: Pixels,
    /// Where it was pressed: a click opens the event's panel there.
    pressed_at: Point<Pixels>,
    /// Past [`DRAG_SLOP_PX`]: a drag, not a click.
    pub moved: bool,
    pub snap: Snap,
    /// Started with `Alt`: copies, not a move.
    pub copies: bool,
    /// `Ctrl` is held to zoom the hours, not to change the event at once.
    ctrl_zoomed: bool,
}

impl CalendarView {
    /// A press on `key`'s event (its body or an edge) that may become a
    /// drag. The press has selected it already.
    pub(super) fn start_event_drag(&mut self, key: EventKey, grip: Grip, e: &MouseDownEvent) {
        if self.draft.is_some() || e.modifiers.shift || (e.modifiers.control && grip == Grip::Move)
        {
            return;
        }
        let Some(at) = self.minute_at_point(e.position) else {
            return;
        };
        self.event_drag = Some(EventDrag {
            key,
            grip,
            from: at,
            to: at,
            pressed_y: e.position.y,
            pressed_at: e.position,
            moved: false,
            snap: Snap::from_modifiers(e.modifiers.alt && e.modifiers.control, false),
            copies: e.modifiers.alt && !e.modifiers.control,
            ctrl_zoomed: false,
        });
    }

    /// The mouse moved with the button held: the events follow.
    pub(super) fn event_drag_to(&mut self, e: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(at) = self.minute_at_point(e.position) else {
            return;
        };
        let Some(drag) = &mut self.event_drag else {
            return;
        };
        let before = (drag.to, drag.moved, drag.snap);
        drag.to = at;
        let (alt, control) = (e.modifiers.alt, e.modifiers.control);
        drag.ctrl_zoomed &= control;
        // `Alt` made this a copy at the press; it snaps to hours only in a
        // move.
        drag.snap = if drag.copies {
            Snap::from_modifiers(alt && control, alt && control)
        } else {
            Snap::from_modifiers(alt, control)
        };
        drag.moved |=
            at.0 != drag.from.0 || (e.position.y - drag.pressed_y).abs() >= px(DRAG_SLOP_PX);
        if before != (drag.to, drag.moved, drag.snap) {
            cx.notify();
        }
    }

    /// The hours were zoomed with `Ctrl`: held on, it no longer means that
    /// a drag in progress changes its event at once, asking nothing.
    pub(super) fn ctrl_zooms(&mut self) {
        if let Some(drag) = &mut self.event_drag {
            drag.ctrl_zoomed = true;
        }
    }

    /// Where the drag in progress puts the events it carries (none until
    /// it is a drag).
    pub(super) fn drag_preview(&self, items: &[Occurrence]) -> Vec<(EventKey, EventTime)> {
        match self.event_drag.as_ref().filter(|d| d.moved) {
            Some(drag) => carried(drag, items, self.selection.keys(), &self.zone),
            None => Vec::new(),
        }
    }

    /// The button went up: a drag sends its change (or makes its copies);
    /// a click on an event's body opens its panel beside it (as the old
    /// app does). `Ctrl` held: at once, nobody told, unless it zoomed.
    pub(super) fn event_drag_release(
        &mut self,
        instant: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.event_drag.take() else {
            return;
        };
        // A question opened under the press: it is answered first.
        if self.ask.is_some() {
            cx.notify();
            return;
        }
        if !drag.moved {
            if drag.grip == Grip::Move && !drag.copies {
                self.open_panel_at(drag.key, drag.pressed_at, window, cx);
            }
            return;
        }
        let moves = carried(
            &drag,
            &self.shown_items(),
            self.selection.keys(),
            &self.zone,
        );
        if drag.copies {
            self.duplicate_to(moves, cx);
        } else {
            self.change_times(moves, instant && !drag.ctrl_zoomed, window, cx);
        }
        cx.notify();
    }
}

/// Where `drag` puts the grabbed event, and with a move of a selected
/// one, every other selected event by as much (only the grabbed one is
/// resized).
fn carried(
    drag: &EventDrag,
    items: &[Occurrence],
    selected: &[EventKey],
    zone: &jiff::tz::TimeZone,
) -> Vec<(EventKey, EventTime)> {
    let Some(grabbed) = items.iter().find(|o| drag.key.is(o)) else {
        return Vec::new();
    };
    let Some(to) = edit::dragged(
        &grabbed.time,
        drag.grip,
        drag.from,
        drag.to,
        drag.snap,
        zone,
    ) else {
        return Vec::new();
    };
    let mut out = vec![(drag.key.clone(), to.clone())];
    if drag.grip != Grip::Move || !selected.contains(&drag.key) {
        return out;
    }
    // As far on the wall clock as the grabbed one went.
    let by = match (&grabbed.time, &to) {
        (EventTime::Timed { start: was, .. }, EventTime::Timed { start: now, .. }) => {
            edit::WallShift::between(*was, *now, zone)
        }
        (EventTime::AllDay { start: was, .. }, EventTime::AllDay { start: now, .. }) => {
            edit::WallShift::between_days(*was, *now)
        }
        _ => return out,
    };
    for key in selected.iter().filter(|k| **k != drag.key) {
        if let Some(o) = items.iter().find(|o| key.is(o))
            && let Some(t) = edit::shifted(&o.time, by, zone)
        {
            out.push((key.clone(), t));
        }
    }
    out
}
