//! Time zone columns beside the time grid, travel (`Z`, `Esc` back) and
//! the time zones dialog (`Shift+Z`). The list's logic is
//! `calzero::view::zones`; this maps it to elements and keys.
//!
//! Dialog keys: up/down select; Enter makes the selected zone primary, or
//! on "Add time zone…" opens the search; `R` renames (an empty label
//! brings the abbreviation back); Delete removes; `Alt+↑`/`Alt+↓` move it;
//! Esc closes. In the search, up/down pick a match and Enter takes it.

use std::rc::Rc;

use calzero::view::grid;
use calzero::view::zones::{self, Column, MAX_ZONES, header, hour_labels, resolve};
use gpui_kit::component::input::{Input, InputEvent, InputState, MoveDown, MoveUp};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::widgets;
use super::{ZONE_PICKER_CONTEXT, ZONES_CONTEXT};

/// Matches the search shows.
const MATCHES: usize = 8;

/// What the zone search is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PickerMode {
    Travel,
    Add,
    /// Renames the entry at this index (free text, no search).
    Rename(usize),
}

/// The zone search (or the label field), while it is open.
pub struct Picker {
    pub mode: PickerMode,
    pub input: Entity<InputState>,
    pub matches: Vec<String>,
    pub chosen: usize,
    pub error: Option<String>,
    /// Where the keyboard returns when it closes.
    back: FocusHandle,
    _subscription: Subscription,
}

impl super::motion::Leave for Picker {
    fn leave(&mut self) {
        self._subscription = Subscription::new(|| {});
    }
}

impl CalendarView {
    /// The columns as drawn, with their zones.
    pub(super) fn zone_columns(&self) -> Vec<(Column, TimeZone)> {
        self.zones
            .columns()
            .into_iter()
            .map(|c| {
                let tz = resolve(&c.entry.name, &self.system_zone)
                    .unwrap_or_else(|| self.system_zone.clone());
                (c, tz)
            })
            .collect()
    }

    /// The width of the hour columns left of the grid.
    pub(super) fn gutter_px(&self) -> f32 {
        style::GUTTER_PX * self.zones.columns().len() as f32
    }

    /// The zone list changed: the views follow the primary zone, and the
    /// list is stored (travel is not).
    pub(super) fn zones_changed(&mut self, store: bool, cx: &mut Context<Self>) {
        self.zone = resolve(self.zones.primary(), &self.system_zone)
            .unwrap_or_else(|| self.system_zone.clone());
        self.tick_clock(cx);
        self.reload(cx);
        if store {
            match self.library.clone() {
                Some(library) => {
                    library.want_zones(self.zones.clone());
                    self.save_settings(cx);
                }
                None => self.zones_touched = true,
            }
        }
        cx.notify();
    }

    pub(super) fn travel_back(&mut self, cx: &mut Context<Self>) {
        if self.zones.travel_back() {
            self.zones_changed(false, cx);
        } else {
            self.dismiss_errors(cx);
        }
    }

    /// Reads the zone names off the UI thread (a directory walk of the tz
    /// database), once.
    fn load_zone_names(&mut self, cx: &mut Context<Self>) {
        if self.zone_names.is_some() || self.loading_zone_names {
            return;
        }
        self.loading_zone_names = true;
        cx.spawn(async move |this, cx| {
            let names = cx
                .background_executor()
                .spawn(async { zones::available() })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.zone_names = Some(Rc::new(names));
                v.loading_zone_names = false;
                v.search_zones(cx);
            });
        })
        .detach();
    }

    // ── the dialog ─────────────────────────────────────────────────────

    pub(super) fn open_zones(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.zones_dialog.is_none() {
            self.zones_dialog = Some(self.zones.entries().len().saturating_sub(1));
            self.zones_message = None;
            self.zones_return = Some(self.current_focus(window));
        }
        window.focus(&self.zones_focus, cx);
        cx.notify();
    }

    /// Rows: the entries, then "Add time zone…".
    fn zone_rows(&self) -> usize {
        self.zones.entries().len() + 1
    }

    pub(super) fn zones_step(&mut self, down: bool, cx: &mut Context<Self>) {
        let rows = self.zone_rows();
        if let Some(at) = &mut self.zones_dialog {
            *at = if down {
                (*at + 1).min(rows - 1)
            } else {
                at.saturating_sub(1)
            };
            cx.notify();
        }
    }

    /// A click on a row selects it; "Add time zone…" opens the search.
    pub(super) fn zones_click(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.zones_dialog.is_none() || index >= self.zone_rows() {
            return;
        }
        self.zones_dialog = Some(index);
        if index == self.zones.entries().len() {
            self.zones_enter(window, cx);
        }
        cx.notify();
    }

    pub(super) fn zones_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(at) = self.zones_dialog else {
            return;
        };
        if at >= self.zones.entries().len() {
            if self.zones.entries().len() >= MAX_ZONES {
                self.zones_message = Some(zones::ZoneError::Full.to_string());
                cx.notify();
            } else {
                self.open_picker(PickerMode::Add, window, cx);
            }
            return;
        }
        self.zones.make_primary(at);
        self.zones_dialog = Some(self.zones.entries().len() - 1);
        self.zones_message = None;
        self.zones_changed(true, cx);
    }

    pub(super) fn zones_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.zones_dialog
            && at < self.zones.entries().len()
        {
            self.open_picker(PickerMode::Rename(at), window, cx);
        }
    }

    pub(super) fn zones_remove(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.zones_dialog else {
            return;
        };
        if at >= self.zones.entries().len() {
            return;
        }
        match self.zones.remove(at) {
            Ok(()) => {
                // The selection stays on a zone, not on "Add…".
                self.zones_dialog = Some(at.min(self.zones.entries().len() - 1));
                self.zones_message = None;
                self.zones_changed(true, cx);
            }
            Err(e) => {
                self.zones_message = Some(e.to_string());
                cx.notify();
            }
        }
    }

    pub(super) fn zones_shift(&mut self, right: bool, cx: &mut Context<Self>) {
        if let Some(at) = self.zones_dialog
            && at < self.zones.entries().len()
        {
            self.zones_dialog = Some(self.zones.shift(at, right));
            self.zones_changed(true, cx);
        }
    }

    pub(super) fn close_zones(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(at) = self.zones_dialog.take() {
            if let Some(back) = self.zones_return.take() {
                window.focus(&back, cx);
            }
            self.depart(|d| &mut d.zones, at, cx);
            cx.notify();
        }
    }

    // ── the search ─────────────────────────────────────────────────────

    pub(super) fn open_picker(
        &mut self,
        mode: PickerMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let placeholder = match mode {
            PickerMode::Travel => "Travel to: a city or zone (Tokyo, New York, UTC)",
            PickerMode::Add => "Add a time zone: a city or zone",
            PickerMode::Rename(_) => "Label (empty: the zone's abbreviation)",
        };
        let label = match mode {
            PickerMode::Rename(at) => self
                .zones
                .entries()
                .get(at)
                .and_then(|e| e.label.clone())
                .unwrap_or_default(),
            _ => String::new(),
        };
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(placeholder)
                .default_value(label)
        });
        let subscription = cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => this.pick(window, cx),
                InputEvent::Change => this.search_zones(cx),
                // Focus went elsewhere (a click): leave it there.
                InputEvent::Blur => this.close_picker(false, window, cx),
                _ => {}
            },
        );
        let back = self.current_focus(window);
        input.update(cx, |s, cx| s.focus(window, cx));
        self.picker = Some(Picker {
            mode,
            input,
            matches: Vec::new(),
            chosen: 0,
            error: None,
            back,
            _subscription: subscription,
        });
        if !matches!(mode, PickerMode::Rename(_)) {
            self.load_zone_names(cx);
        }
        cx.notify();
    }

    fn search_zones(&mut self, cx: &mut Context<Self>) {
        let Some(names) = self.zone_names.clone() else {
            return;
        };
        if let Some(p) = &mut self.picker {
            if matches!(p.mode, PickerMode::Rename(_)) {
                return;
            }
            let query = p.input.read(cx).value();
            p.matches = zones::search(&query, names.iter().map(String::as_str), MATCHES);
            p.chosen = 0;
            p.error = None;
            cx.notify();
        }
    }

    pub(super) fn picker_step(&mut self, down: bool, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.picker
            && !p.matches.is_empty()
        {
            p.chosen = if down {
                (p.chosen + 1).min(p.matches.len() - 1)
            } else {
                p.chosen.saturating_sub(1)
            };
            cx.notify();
        }
    }

    /// A click on a match takes it.
    pub(super) fn pick_match(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.picker
            && index < p.matches.len()
        {
            p.chosen = index;
            self.pick(window, cx);
        }
    }

    pub(super) fn pick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &self.picker else {
            return;
        };
        let mode = p.mode;
        if let PickerMode::Rename(at) = mode {
            let label = p.input.read(cx).value().to_string();
            self.zones.rename(at, &label);
            self.close_picker(true, window, cx);
            self.zones_changed(true, cx);
            return;
        }
        let Some(name) = p.matches.get(p.chosen).cloned() else {
            if let Some(p) = &mut self.picker {
                p.error = Some("No time zone matches".into());
            }
            cx.notify();
            return;
        };
        let result = match mode {
            PickerMode::Travel => self.zones.travel(&name),
            PickerMode::Add => self.zones.add(&name),
            PickerMode::Rename(_) => Ok(()),
        };
        match result {
            Ok(()) => {
                self.close_picker(true, window, cx);
                if mode == PickerMode::Add {
                    // The new zone sits just left of the primary one.
                    self.zones_dialog = Some(self.zones.entries().len().saturating_sub(2));
                }
                self.zones_changed(mode == PickerMode::Add, cx);
            }
            Err(e) => {
                if let Some(p) = &mut self.picker {
                    p.error = Some(e.to_string());
                }
                cx.notify();
            }
        }
    }

    /// Closes the search; with `restore`, the keyboard goes back to where
    /// it was when it opened.
    pub(super) fn close_picker(
        &mut self,
        restore: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = self.picker.take() {
            if restore {
                window.focus(&p.back, cx);
            }
            self.depart(|d| &mut d.picker, p, cx);
            cx.notify();
        }
    }
}

/// The hour columns left of the grid: each zone's time at the primary
/// zone's hour lines on `day`.
pub fn gutter(view: &CalendarView, day: Date, hour_px: f32, grid_h: f32) -> Div {
    let p = palette();
    let primary = view.zone.clone();
    // The time now, on the primary column, while the shown days include today.
    let now = view.period.contains(view.today).then(|| {
        let z = view.now.to_zoned(view.zone.clone());
        (
            f32::from(z.hour()) * 60.0 + f32::from(z.minute()),
            style::clock().of(&z),
        )
    });
    let every = grid::hour_label_every(hour_px);
    div()
        .flex()
        .flex_none()
        .h(px(grid_h))
        .children(view.zone_columns().into_iter().map(|(c, tz)| {
            let labels: Vec<String> = if c.primary {
                (1..24).map(|h| style::clock().hour(h)).collect()
            } else {
                hour_labels(day, &primary, &tz, style::clock())
            };
            let now = now.clone().filter(|_| c.primary);
            let minute = now.as_ref().map(|(m, _)| *m);
            div()
                .relative()
                .flex_none()
                .w(px(style::GUTTER_PX))
                .h(px(grid_h))
                .children(
                    labels
                        .into_iter()
                        .enumerate()
                        .filter_map(move |(i, label)| {
                            let hour = i + 1;
                            if !hour.is_multiple_of(every) {
                                return None;
                            }
                            if minute.is_some_and(|m| {
                                grid::hour_label_under_now(hour, m, hour_px, style::NOW_BUBBLE_PX)
                            }) {
                                return None;
                            }
                            Some(
                                div()
                                    .absolute()
                                    .top(px(hour as f32 * hour_px - 7.0))
                                    .right(px(6.0))
                                    .text_size(px(style::TEXT_SMALL_PX))
                                    .text_color(if c.primary { p.muted } else { p.faint })
                                    .child(label),
                            )
                        }),
                )
                .children(now.map(|(minute, text)| {
                    div()
                        .absolute()
                        .top(px(minute * hour_px / 60.0 - style::NOW_BUBBLE_PX / 2.0))
                        .right(px(4.0))
                        .h(px(style::NOW_BUBBLE_PX))
                        .px_1()
                        .flex()
                        .items_center()
                        .rounded_full()
                        .bg(p.today)
                        .text_size(px(style::TEXT_HINT_PX))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(gpui_kit::white())
                        .child(text)
                }))
        }))
}

/// The zone headers above the hour columns; a click opens the dialog.
pub fn headers(view: &CalendarView, cx: &mut Context<CalendarView>) -> Stateful<Div> {
    let p = palette();
    div()
        .id("zone-headers")
        .flex()
        .flex_none()
        .h_full()
        .cursor_pointer()
        .on_click(cx.listener(|v, _, w, cx| v.open_zones(w, cx)))
        .children(view.zone_columns().into_iter().map(|(c, tz)| {
            let text = header(&c.entry, &tz, view.now);
            div()
                .w(px(style::GUTTER_PX))
                .flex_none()
                .flex()
                .items_end()
                .justify_end()
                .pb(px(4.0))
                .pr(px(6.0))
                .overflow_hidden()
                .whitespace_nowrap()
                .text_size(px(style::TEXT_HINT_PX))
                .text_color(if c.travel {
                    p.warning
                } else if c.primary {
                    p.foreground
                } else {
                    p.muted
                })
                .when(c.primary, |e| e.font_weight(FontWeight::SEMIBOLD))
                .child(text)
        }))
}

/// The time zones dialog, while it is open.
pub fn dialog(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let selected = view.zones_dialog?;
    let p = palette();
    let entries = view.zones.entries();
    let last = entries.len() - 1;
    let mut list = div().flex().flex_col().gap_1();
    for (i, e) in entries.iter().enumerate() {
        let tz = resolve(&e.name, &view.system_zone).unwrap_or_else(|| view.system_zone.clone());
        let name = if e.name == zones::LOCAL {
            match view.system_zone.iana_name() {
                Some(n) => format!("System ({})", n.replace('_', " ")),
                None => "System".to_owned(),
            }
        } else {
            e.name.replace('_', " ")
        };
        let detail = format!(
            "{}{}",
            header(e, &tz, view.now),
            if i == last { " · primary" } else { "" }
        );
        let here = i == selected;
        let actions = here.then(|| {
            div()
                .flex()
                .gap_1()
                .when(i != last, |e| {
                    e.child(widgets::button(
                        ("zone-primary", i),
                        "Make primary",
                        "Enter",
                        &p,
                        cx,
                        |v, w, cx| v.zones_enter(w, cx),
                    ))
                })
                .child(widgets::button(
                    ("zone-rename", i),
                    "Rename",
                    "R",
                    &p,
                    cx,
                    |v, w, cx| v.zones_rename(w, cx),
                ))
                .when(entries.len() > 1, |e| {
                    e.child(widgets::button(
                        ("zone-remove", i),
                        "Remove",
                        "Del",
                        &p,
                        cx,
                        |v, _, cx| v.zones_remove(cx),
                    ))
                })
        });
        list = list.child(
            row(i, name, here, &p, cx)
                .child(
                    div()
                        .text_size(px(style::TEXT_SMALL_PX))
                        .text_color(p.muted)
                        .child(detail),
                )
                .children(actions),
        );
    }
    list = list.child(
        row(
            entries.len(),
            "Add time zone…".to_owned(),
            selected == entries.len(),
            &p,
            cx,
        )
        .mt_2(),
    );
    let hint = "Alt+↑/↓ moves the selected zone · the rightmost column is primary";
    Some(
        widgets::modal(&view.zones_focus, ZONES_CONTEXT, cx, |v, w, cx| {
            v.close_zones(w, cx)
        })
        .child(
            widgets::dialog(&p, &view.zones_focus)
                .child(widgets::heading("Time zones"))
                .child(list)
                .children(view.zones_message.clone().map(|m| {
                    div()
                        .text_size(px(style::TEXT_PX))
                        .text_color(p.warning)
                        .child(m)
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .child(
                            div()
                                .flex_1()
                                .text_size(px(style::TEXT_SMALL_PX))
                                .text_color(p.muted)
                                .child(hint),
                        )
                        .child(widgets::button(
                            "zones-close",
                            "Close",
                            "Esc",
                            &p,
                            cx,
                            |v, w, cx| v.close_zones(w, cx),
                        )),
                ),
        )
        .into_any_element(),
    )
}

/// The zone search, while it is open.
pub fn picker(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<AnyElement> {
    let picker = view.picker.as_ref()?;
    let p = palette();
    let mut matches = div().flex().flex_col();
    for (i, name) in picker.matches.iter().enumerate() {
        matches = matches.child(
            div()
                .id(("zone-match", i))
                .debug_selector(|| format!("zone-match-{i}"))
                .px_2()
                .h(px(24.0))
                .flex()
                .items_center()
                .rounded(px(style::RADIUS_PX))
                .cursor_pointer()
                .when(i == picker.chosen, |e| e.bg(p.selection))
                .hover(|e| e.bg(p.hover))
                .on_click(cx.listener(move |v, _, w, cx| v.pick_match(i, w, cx)))
                .child(name.replace('_', " ")),
        );
    }
    let error = picker.error.clone();
    let rename = matches!(picker.mode, PickerMode::Rename(_));
    let input = picker.input.focus_handle(cx);
    Some(
        div()
            .key_context(ZONE_PICKER_CONTEXT)
            // The field takes up and down for its cursor; in a one-line
            // search they pick a match instead, so they are caught first.
            .capture_action(cx.listener(|v, _: &MoveUp, _, cx| {
                v.picker_step(false, cx);
                cx.stop_propagation();
            }))
            .capture_action(cx.listener(|v, _: &MoveDown, _, cx| {
                v.picker_step(true, cx);
                cx.stop_propagation();
            }))
            .absolute()
            .inset_0()
            .pt(px(style::TOOLBAR_PX + 8.0))
            .flex()
            .justify_center()
            .items_start()
            .bg(hsla(0.0, 0.0, 0.0, 0.35))
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                widgets::press_beside(cx, |v, w, cx| v.close_picker(true, w, cx)),
            )
            .child(
                widgets::dialog(&p, &input)
                    .child(Input::new(&picker.input))
                    .child(matches)
                    .children(error.map(|e| {
                        div()
                            .text_size(px(style::TEXT_SMALL_PX))
                            .text_color(p.warning)
                            .child(e)
                    }))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap_1()
                            .child(widgets::button(
                                "picker-ok",
                                if rename { "Save" } else { "Choose" },
                                "Enter",
                                &p,
                                cx,
                                |v, w, cx| v.pick(w, cx),
                            ))
                            .child(widgets::button(
                                "picker-cancel",
                                "Cancel",
                                "Esc",
                                &p,
                                cx,
                                |v, w, cx| v.close_picker(true, w, cx),
                            )),
                    ),
            )
            .into_any_element(),
    )
}

/// A dialog row; a click selects it, and "Add time zone…" opens the search
/// at once.
fn row(
    i: usize,
    name: String,
    selected: bool,
    p: &style::Palette,
    cx: &mut Context<CalendarView>,
) -> Stateful<Div> {
    div()
        .id(("zone", i))
        .debug_selector(|| format!("zone-row-{i}"))
        .flex()
        .items_center()
        .gap_2()
        .px_2()
        .h(px(30.0))
        .rounded(px(style::RADIUS_PX))
        .cursor_pointer()
        .when(selected, |e| e.bg(p.selection))
        .hover(|e| e.bg(p.hover))
        .on_click(cx.listener(move |v, _, w, cx| v.zones_click(i, w, cx)))
        .child(
            div()
                .flex_1()
                .overflow_hidden()
                .whitespace_nowrap()
                .child(name),
        )
}

/// The day whose clock the secondary columns show: today when it is on
/// screen, else the period's first day (offsets can differ by date).
pub fn reference_day(view: &CalendarView) -> Date {
    if view.period.contains(view.today) {
        view.today
    } else {
        view.period.first_day()
    }
}

/// How often the system's zone is looked at (it changes when the machine
/// travels: `timedatectl set-timezone`, an automatic zone).
pub const SYSTEM_ZONE_CHECK: std::time::Duration = std::time::Duration::from_secs(60);

impl CalendarView {
    /// The system's zone as read just now (off the UI thread). When it is
    /// not the one calzero started in, the toolbar asks whether to make
    /// it the primary zone; each new zone is asked about once.
    pub(super) fn system_zone_seen(&mut self, now: jiff::tz::TimeZone, cx: &mut Context<Self>) {
        let (Some(new), Some(old)) = (now.iana_name(), self.system_zone.iana_name()) else {
            return;
        };
        if new == old || self.zone_dismissed.as_deref() == Some(new) {
            self.zone_offer = None;
            return;
        }
        if self.zone_offer.as_ref().and_then(|z| z.iana_name()) != Some(new) {
            self.zone_offer = Some(now);
            cx.notify();
        }
    }

    /// `Alt+Y`: the system's new zone becomes the primary one. A `local`
    /// primary follows it; a named primary gives way to it (kept as a
    /// secondary zone).
    pub(super) fn accept_system_zone(&mut self, cx: &mut Context<Self>) {
        let Some(new) = self.zone_offer.take() else {
            return;
        };
        let Some(name) = new.iana_name().map(str::to_owned) else {
            return;
        };
        self.system_zone = new;
        if self.zones.primary() == calzero::view::zones::LOCAL {
            self.zones_changed(false, cx);
            return;
        }
        let at = self.zones.entries().iter().position(|e| e.name == name);
        let index = match at {
            Some(i) => i,
            None => {
                if let Err(e) = self.zones.add(&name) {
                    self.status.notice = Some(format!("{name} could not be added: {e}"));
                    cx.notify();
                    return;
                }
                self.zones
                    .entries()
                    .iter()
                    .position(|e| e.name == name)
                    .unwrap_or(0)
            }
        };
        self.zones.make_primary(index);
        self.zones_changed(true, cx);
    }

    /// `Alt+N`: the zone stays as it is; this zone is not asked about
    /// again.
    pub(super) fn keep_zone(&mut self, cx: &mut Context<Self>) {
        if let Some(z) = self.zone_offer.take() {
            self.zone_dismissed = z.iana_name().map(str::to_owned);
            cx.notify();
        }
    }
}

/// The question under the toolbar, while the system's zone is new.
pub fn zone_offer(view: &CalendarView, cx: &mut Context<CalendarView>) -> Option<Div> {
    let new = view.zone_offer.as_ref()?;
    let p = palette();
    let name = new.iana_name().unwrap_or_default().to_owned();
    Some(
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap_3()
            .px_4()
            .py_1()
            .border_b_1()
            .border_color(p.border)
            .bg(p.selection)
            .text_size(px(style::TEXT_PX))
            .child(div().flex_1().child(format!(
                "The system's time zone is now {name}. Show the calendar in it?"
            )))
            .child(super::widgets::button(
                "zone-yes",
                "Use it",
                "Alt+Y",
                &p,
                cx,
                |v, _, cx| v.accept_system_zone(cx),
            ))
            .child(super::widgets::button(
                "zone-no",
                "Keep",
                "Alt+N",
                &p,
                cx,
                |v, _, cx| v.keep_zone(cx),
            )),
    )
}
