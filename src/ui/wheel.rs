//! The mouse wheel, smooth everywhere: a notch arrives as a jump of three
//! lines, so it is taken before anything sees it and handed to whatever is
//! under the mouse as a run of small pixel scrolls, one a frame
//! ([`calzero::view::glide`]). Lists, dialogs, fields and the hours all
//! scroll smoothly without knowing. A touchpad's pixels pass untouched, as
//! does a notch where the view pages (sideways over the days, the month),
//! which the pan animates, and everything with motion off.
//!
//! Over the days a pinch makes the hours taller or shorter, and so does the
//! wheel with Ctrl (on macOS Cmd too); the time under the mouse stays there
//! ([`HourZoom`]).

use std::time::{Duration, Instant};

use calzero::view::density::{Density, Pinch, Room};
use calzero::view::glide::{Glide, NOTCH_LINES, Notches};
use calzero::view::pan::SNAP_AFTER;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style;

/// How far the mouse may go from its last notch before what is left of the
/// glide is dropped: it would scroll something else.
const STRAY_PX: f32 = 32.0;

/// How much taller a notch makes the hours.
const ZOOM_NOTCH: f32 = 1.15;
/// How far fingers scroll a touchpad, with Ctrl, for hours e times as tall.
const ZOOM_FOLD_PX: f32 = 250.0;
/// The zoom's glide counts thousandths of such a fold: it hands out whole
/// numbers.
const FOLD: f32 = 1000.0;
/// The zoom rests this long before it is stored: a gesture is one change.
const ZOOM_RESTS: Duration = Duration::from_millis(400);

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

/// The hours' height as fingers and the wheel change it.
#[derive(Default)]
pub struct HourZoom {
    /// What the notches still have to zoom.
    glide: Glide,
    /// Where the mouse is: the time there stays.
    at: Pixels,
    /// The height changed since the last frame, by the mouse.
    moved: bool,
    /// The same, by the mouse or a key: what is dragged goes along. Not
    /// when the all-day lane or the window changed it, which the drag
    /// itself may have caused.
    zoomed: bool,
    pinch: Pinch,
    /// The fingers scrolling a touchpad: whether they zoom, and when they
    /// last moved.
    fingers: Option<(bool, Instant)>,
    /// Stores the zoom once it rests; none while it is stored.
    save: Option<Task<()>>,
    /// What there was for the hours in the last frame.
    room: Option<Room>,
    /// The window's height in the last frame, and the days' in it: what is
    /// between them is the toolbar and the bars that come and go under it.
    heights: Option<(f32, f32)>,
}

/// Whether a scroll with `modifiers` zooms: Ctrl everywhere, as calzero's
/// keys, and on macOS Cmd, as other apps there.
fn zooms(modifiers: &Modifiers, cx: &App) -> bool {
    modifiers.control || modifiers.secondary(cx)
}

/// Under the days: takes a pinch and the wheel with Ctrl over them before
/// anything scrolls, and measures how high they are.
pub fn zoom_layer(cx: &mut Context<CalendarView>) -> impl IntoElement {
    let view = cx.weak_entity();
    let measured = view.clone();
    canvas(
        move |bounds, window, cx| {
            let (all, days) = (window.viewport_size().height, bounds.size.height);
            let changed = measured.update(cx, |v, _| {
                let heights = Some((f32::from(all), f32::from(days)));
                std::mem::replace(&mut v.hour_zoom.heights, heights) != heights
            });
            if changed.unwrap_or(false) {
                // Drawn for another height: once more, for this one.
                let view = measured.clone();
                cx.defer(move |cx| {
                    view.update(cx, |_, cx| cx.notify()).ok();
                });
            }
            window.insert_hitbox(bounds, HitboxBehavior::Normal)
        },
        move |_, hitbox, window, _| {
            let (pinched, over) = (view.clone(), hitbox.clone());
            window.on_mouse_event(move |e: &PinchEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture && over.should_handle_scroll(window) {
                    pinched.update(cx, |v, cx| v.pinch_hours(e, cx)).ok();
                    cx.stop_propagation();
                }
            });
            window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                if phase != DispatchPhase::Capture {
                    return;
                }
                let zooms = view.update(cx, |v, cx| v.scroll_zooms(e, cx));
                if zooms.unwrap_or(false) && hitbox.should_handle_scroll(window) {
                    view.update(cx, |v, cx| v.wheel_zooms(e, cx)).ok();
                    cx.stop_propagation();
                }
            });
        },
    )
    .absolute()
    .inset_0()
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
                        v.hour_zoom.glide.stop();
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

    fn pinch_hours(&mut self, e: &PinchEvent, cx: &mut Context<Self>) {
        if e.phase == TouchPhase::Started {
            self.hour_zoom.pinch = Pinch::default();
        }
        let relative = cfg!(target_os = "macos");
        let factor = self.hour_zoom.pinch.factor(e.delta, relative);
        self.stop_glides();
        self.zoom_hours(factor, e.position.y, cx);
        if e.phase == TouchPhase::Ended && self.hour_zoom.save.take().is_some() {
            self.hour_zoom_rests(cx);
        }
    }

    /// What still glides stops: fingers or a new zoom lead.
    fn stop_glides(&mut self) {
        self.wheel.glide.stop();
        self.hours_glide.stop();
        self.hour_zoom.glide.stop();
    }

    /// Whether a scroll zooms. Fingers on a touchpad settle it as they
    /// begin: macOS goes on scrolling after them, and a key pressed
    /// meanwhile (Cmd+Tab) must not turn that into a zoom.
    fn scroll_zooms(&mut self, e: &ScrollEvent, cx: &App) -> bool {
        if self.wheel.sending {
            return false;
        }
        let asked = zooms(&e.modifiers, cx);
        if matches!(e.delta, ScrollDelta::Lines(_)) {
            return asked;
        }
        let now = cx.background_executor().now();
        let zooms = match self.hour_zoom.fingers {
            Some((zooms, last))
                if e.touch_phase != TouchPhase::Started
                    && now.saturating_duration_since(last) < SNAP_AFTER =>
            {
                zooms
            }
            _ => asked,
        };
        self.hour_zoom.fingers = Some((zooms, now));
        zooms
    }

    fn wheel_zooms(&mut self, e: &ScrollEvent, cx: &mut Context<Self>) {
        if e.modifiers.control {
            self.ctrl_zooms();
        }
        let folds = match e.delta {
            ScrollDelta::Pixels(d) => f32::from(d.y) / ZOOM_FOLD_PX,
            ScrollDelta::Lines(l) => l.y / NOTCH_LINES * ZOOM_NOTCH.ln(),
        };
        self.hour_zoom.at = e.position.y;
        if matches!(e.delta, ScrollDelta::Lines(_)) && self.animates(cx) {
            if !self.hour_zoom.glide.is_moving() {
                self.stop_glides();
            }
            let now = cx.background_executor().now();
            self.hour_zoom.glide.push(folds * FOLD, now);
            cx.notify();
        } else {
            self.stop_glides();
            self.zoom_hours(folds.exp(), e.position.y, cx);
        }
    }

    /// Where the days begin in the window, their headers first, as last
    /// drawn.
    pub(super) fn days_top(&self) -> Pixels {
        let above = self.hour_zoom.heights.map(|(window, days)| window - days);
        px(above.unwrap_or(style::TOOLBAR_PX))
    }

    /// A key's zoom: at once, and stored at once.
    pub(super) fn zoom_by_key(
        &mut self,
        zoom: impl FnOnce(&mut Density, Room) -> bool,
        cx: &mut Context<Self>,
    ) {
        self.ctrl_zooms();
        self.hour_zoom.glide.stop();
        // None before the hours were ever drawn: nothing to zoom.
        if let Some(room) = self.hour_zoom.room
            && zoom(&mut self.prefs.density, room)
        {
            self.hour_zoom.save = None;
            self.hour_zoom.zoomed = true;
            self.prefs_changed(cx);
        }
    }

    /// Zooms the hours by this frame's share of what the notches asked.
    pub(super) fn step_hour_zoom(&mut self, window: &Window, cx: &mut Context<Self>) {
        if !self.hour_zoom.glide.is_moving() {
            return;
        }
        let by = self
            .hour_zoom
            .glide
            .step(1.0, cx.background_executor().now());
        if by != 0.0 && !self.zoom_hours((by / FOLD).exp(), self.hour_zoom.at, cx) {
            self.hour_zoom.glide.stop();
        }
        if self.hour_zoom.glide.is_moving() {
            window.request_animation_frame();
        }
    }

    /// Makes the hours `factor` times as tall around the height `at` in the
    /// window; whether they could be.
    fn zoom_hours(&mut self, factor: f32, at: Pixels, cx: &mut Context<Self>) -> bool {
        let Some(room) = self.hour_zoom.room else {
            return false;
        };
        if !self.prefs.density.zoom_by(factor, room) {
            return false;
        }
        self.scroll_pending = None;
        self.hour_zoom.at = at;
        self.hour_zoom.moved = true;
        self.hour_zoom.zoomed = true;
        self.hour_zoom.save = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(ZOOM_RESTS).await;
            this.update(cx, |v, cx| v.hour_zoom_rests(cx)).ok();
        }));
        cx.notify();
        true
    }

    /// The gesture is over: what it left is kept.
    fn hour_zoom_rests(&mut self, cx: &mut Context<Self>) {
        self.settle_hour_zoom();
        self.prefs_changed(cx);
    }

    fn settle_hour_zoom(&mut self) {
        self.hour_zoom.save = None;
        if let Some(room) = self.hour_zoom.room {
            self.prefs.density.settle(room);
        }
    }

    /// The app ends: stores a zoom that has not rested yet, and waits for a
    /// preference changed a moment ago, whose own save may still be on its
    /// way.
    pub(super) fn keep_prefs(&mut self, cx: &App) -> Option<Task<()>> {
        let library = self.library.clone()?;
        if self.hour_zoom.save.is_some() {
            self.settle_hour_zoom();
            library.want_prefs(self.prefs);
        }
        Some(cx.background_executor().spawn(async move {
            // Nobody is left to tell.
            let _ = library.save_wanted();
        }))
    }

    /// The hour height for this frame, in a window `window_h` high with
    /// `lane_h` of it the all-day lane's. When it changed, the hours are
    /// scrolled so that the time under the mouse stays there, or, by a key
    /// or a resized window, the time on top.
    pub(super) fn fit_hours(
        &mut self,
        lane_h: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> f32 {
        let window_h = f32::from(window.viewport_size().height);
        let above = f32::from(self.days_top());
        let screen = window_h - style::TOOLBAR_PX - style::DAY_HEADER_PX;
        let grid = window_h - above - style::DAY_HEADER_PX - lane_h;
        let room = Room {
            screen: screen.max(1.0),
            grid: grid.max(1.0),
        };
        self.hour_zoom.room = Some(room);
        let hour_px = self.prefs.density.hour_px(room);
        let last = std::mem::replace(&mut self.last_hour_px, hour_px);
        let moved = std::mem::take(&mut self.hour_zoom.moved);
        let zoomed = std::mem::take(&mut self.hour_zoom.zoomed);
        if last > 0.0 && last != hour_px {
            let at = if moved {
                f32::from(self.hour_zoom.at - self.scroll.bounds().top()).clamp(0.0, room.grid)
            } else {
                0.0
            };
            let offset = self.scroll.offset();
            let y = at - (at - f32::from(offset.y)) * hour_px / last;
            let lowest = (room.grid - 24.0 * hour_px).min(0.0);
            self.scroll
                .set_offset(point(offset.x, px(y.clamp(lowest, 0.0))));
            if zoomed {
                // Once they are drawn there.
                cx.defer_in(window, |v, window, cx| v.drag_in_place(window, cx));
            }
        }
        hour_px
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
