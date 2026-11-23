//! The mouse wheel, smooth everywhere: a notch arrives as a jump of three
//! lines, so it is taken before anything sees it and handed to whatever is
//! under the mouse as a run of small pixel scrolls, one a frame
//! ([`calzero::view::glide`]). Lists, dialogs, fields and the hours all
//! scroll smoothly without knowing. A touchpad's pixels pass untouched, as
//! does a notch where the view pages (sideways over the days, the month),
//! which the pan animates, and everything with motion off.

use calzero::view::glide::{Glide, Notches};
use gpui_kit::*;

use super::calendar::CalendarView;

/// How far the mouse may go from its last notch before what is left of the
/// glide is dropped: it would scroll something else.
const STRAY_PX: f32 = 32.0;

#[derive(Default)]
pub struct Wheel {
    glide: Glide,
    /// The last notch's event: where, with which modifiers.
    last: Option<ScrollEvent>,
    /// A small scroll of the glide's own is being dispatched.
    sending: bool,
    /// Notches that page.
    pub notches: Notches,
}

impl Wheel {
    /// Drops the glide: a key was pressed, and may open something else
    /// under the mouse.
    pub fn stop(&mut self) {
        self.glide.stop();
    }

    pub fn is_sending(&self) -> bool {
        self.sending
    }
}

/// The listener, as an element that takes no room.
pub fn listener(view: &Entity<CalendarView>) -> impl IntoElement {
    let view = view.downgrade();
    canvas(
        |_, _, _| (),
        move |_, _, window, _| {
            // A press holds what is under it still, for a click or a drag.
            let held = view.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    held.update(cx, |v, _| {
                        v.wheel.glide.stop();
                        v.hours_glide.stop();
                    })
                    .ok();
                }
            });
            let line = window.line_height();
            window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let taken = view.update(cx, |v, cx| v.take_wheel(e, line, window, cx));
                if taken.unwrap_or(false) {
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .size_0()
}

/// One frame of the glide: scrolls what is under the mouse and asks for the
/// next frame while there is more.
pub(super) fn frame(view: &Entity<CalendarView>, window: &mut Window, cx: &mut App) {
    let event = view.update(cx, |v, cx| {
        let event = v.glide_event(window, cx);
        v.wheel.sending = event.is_some();
        event
    });
    // Dispatching reaches the view again: not inside its update.
    if let Some(event) = event {
        window.dispatch_event(PlatformInput::Scroll(event), cx);
    }
    view.update(cx, |v, cx| {
        v.wheel.sending = false;
        if v.wheel.glide.is_moving() {
            v.glide_next_frame(window, cx);
        }
    });
}

impl CalendarView {
    /// Takes a notch over for the glide; whether it did.
    fn take_wheel(
        &mut self,
        e: &ScrollEvent,
        line: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.wheel.sending {
            return false;
        }
        let ScrollDelta::Lines(l) = e.delta else {
            // Fingers on a touchpad: they lead.
            self.wheel.glide.stop();
            return false;
        };
        if l.y.abs() <= l.x.abs() || !self.animates(cx) {
            return false;
        }
        let running = self.wheel.glide.is_moving();
        self.wheel
            .glide
            .push(l.y * f32::from(line), cx.background_executor().now());
        self.wheel.last = Some(e.clone());
        if !running {
            self.glide_next_frame(window, cx);
        }
        true
    }

    fn glide_next_frame(&self, window: &Window, cx: &mut Context<Self>) {
        let view = cx.weak_entity();
        window.on_next_frame(move |window, cx| {
            if let Some(view) = view.upgrade() {
                frame(&view, window, cx);
            }
        });
    }

    /// This frame's share of the glide as a scroll under the mouse.
    fn glide_event(&mut self, window: &Window, cx: &App) -> Option<ScrollEvent> {
        let last = self.wheel.last.as_ref()?;
        let at = window.mouse_position();
        let strayed = (at - last.position).magnitude() > f64::from(STRAY_PX);
        if strayed {
            self.wheel.glide.stop();
            return None;
        }
        let y = self
            .wheel
            .glide
            .step(1.0 / window.scale_factor(), cx.background_executor().now());
        (y != 0.0).then(|| ScrollEvent {
            position: at,
            delta: ScrollDelta::Pixels(point(px(0.0), px(y))),
            ..last.clone()
        })
    }

    /// Scrolls the hours by this frame's share of what the arrows asked.
    pub(super) fn step_hours(&mut self, window: &Window, cx: &App) {
        if !self.hours_glide.is_moving() {
            return;
        }
        let by = self
            .hours_glide
            .step(1.0 / window.scale_factor(), cx.background_executor().now());
        self.scroll_hours(by);
        if self.hours_glide.is_moving() {
            window.request_animation_frame();
        }
    }

    /// Moves the hours by `by` pixels (positive: earlier), within the day.
    pub(super) fn scroll_hours(&mut self, by: f32) {
        let offset = self.scroll.offset();
        let max = f32::from(self.scroll.max_offset().y).abs();
        let y = f32::from(offset.y) + by;
        if y > 0.0 || y < -max {
            self.hours_glide.stop();
        }
        self.scroll
            .set_offset(point(offset.x, px(y.clamp(-max, 0.0))));
    }
}
