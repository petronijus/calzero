//! The calendar under a date field: a new event's days, the event card's
//! and the out of office's.
//!
//! The field stays what counts. The calendar writes the day it is on into
//! it, and what is typed moves the calendar; whatever takes the field's
//! text (`Enter`, `Tab`, a click elsewhere) takes it as typed. So the
//! keyboard never leaves the field: `↓` opens the calendar (`Alt+D` in the
//! out of office, whose `↓` goes through the meetings), the arrows walk
//! it, `PageUp`/`PageDown` turn the month, `Esc` puts back what was there.
//! `←` and `→` move the text cursor until the calendar was walked in.

use calzero::view::away;
use calzero::view::dates::{Typing, month_page};
use calzero::view::goto;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::ToSpan;
use jiff::civil::Date;

use super::calendar::CalendarView;
use super::panel::Field;
use super::style::{self, Palette, palette};
use super::widgets;

/// A date field that can be picked from a calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayField {
    DraftFirst,
    DraftLast,
    CardFirst,
    CardLast,
    AwayFirst,
    AwayLast,
}

impl DayField {
    /// The field of the first day, for a last one.
    fn first(self) -> Option<DayField> {
        match self {
            DayField::DraftLast => Some(DayField::DraftFirst),
            DayField::CardLast => Some(DayField::CardFirst),
            DayField::AwayLast => Some(DayField::AwayFirst),
            _ => None,
        }
    }

    fn last(self) -> Option<DayField> {
        match self {
            DayField::DraftFirst => Some(DayField::DraftLast),
            DayField::CardFirst => Some(DayField::CardLast),
            DayField::AwayFirst => Some(DayField::AwayLast),
            _ => None,
        }
    }

    fn is_away(self) -> bool {
        matches!(self, DayField::AwayFirst | DayField::AwayLast)
    }

    fn selector(self) -> &'static str {
        match self {
            DayField::DraftFirst => "draft-first-day",
            DayField::DraftLast => "draft-last-day",
            DayField::CardFirst => "card-first-day",
            DayField::CardLast => "card-last-day",
            DayField::AwayFirst => "away-first-day",
            DayField::AwayLast => "away-last-day",
        }
    }
}

/// The open calendar.
pub struct DayPick {
    pub of: DayField,
    /// Its field: another card's has none of this.
    input: EntityId,
    /// The day it is on.
    pub at: Date,
    /// The month shown.
    month: Date,
    /// What the field said when it opened.
    before: String,
    /// How many days the event goes on after its first: they move with it.
    days: i32,
    /// The arrows are the calendar's.
    walking: bool,
}

/// What a key does in the calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DayStep {
    Days(i64),
    Months(i64),
}

impl CalendarView {
    /// How days and times are typed and shown now.
    pub(super) fn typing(&self) -> Typing {
        Typing {
            clock: self.prefs.clock,
            dates: self.prefs.dates,
            today: self.today,
        }
    }

    fn day_input(&self, of: DayField) -> Option<Entity<InputState>> {
        match of {
            DayField::DraftFirst => self.draft.as_ref().map(|d| d.day_input(false)),
            DayField::DraftLast => self.draft.as_ref().map(|d| d.day_input(true)),
            DayField::CardFirst => self.panel.as_ref().map(|p| p.day.clone()),
            DayField::CardLast => self.panel.as_ref().map(|p| p.last.clone()),
            DayField::AwayFirst => self.away.as_ref().map(|d| d.day_input(false)),
            DayField::AwayLast => self.away.as_ref().map(|d| d.day_input(true)),
        }
    }

    /// Its day can be changed: not on the card of a read-only event.
    fn day_editable(&self, of: DayField) -> bool {
        !matches!(of, DayField::CardFirst | DayField::CardLast)
            || self.panel.as_ref().is_some_and(|p| p.target.is_ok())
    }

    /// The day `of` says, when it reads.
    fn day_said(&self, of: DayField, cx: &App) -> Option<Date> {
        let text = self.day_input(of)?.read(cx).value().to_string();
        let text = if of.is_away() {
            away::timed(&text).0
        } else {
            text.trim()
        };
        let Typing { dates, today, .. } = self.typing();
        match of.first() {
            None => {
                let near = match of {
                    DayField::DraftFirst => self.draft.as_ref().map(|d| d.first_day()),
                    DayField::CardFirst => self
                        .panel
                        .as_ref()
                        .and_then(|p| self.shown(&p.key))
                        .map(|o| o.start(&self.zone).to_zoned(self.zone.clone()).date()),
                    _ => None,
                };
                goto::nearest(text, today, near.unwrap_or(today), dates)
            }
            Some(first) => {
                let first = self.day_said(first, cx)?;
                if text.is_empty() {
                    Some(first)
                } else {
                    goto::last_day(text, first, today, dates)
                }
            }
        }
    }

    /// The open calendar, while its field has the keyboard.
    fn day_pick_of(&self, of: DayField, window: &Window, cx: &App) -> Option<&DayPick> {
        let pick = self.day_pick.as_ref().filter(|p| p.of == of)?;
        let input = self.day_input(of)?;
        (input.entity_id() == pick.input && input.focus_handle(cx).is_focused(window))
            .then_some(pick)
    }

    /// The date field with the keyboard, when it has a calendar.
    fn day_field_focused(&self, window: &Window, cx: &App) -> Option<DayField> {
        // The form and the dialog lie over the card.
        [
            DayField::DraftFirst,
            DayField::DraftLast,
            DayField::AwayFirst,
            DayField::AwayLast,
            DayField::CardFirst,
            DayField::CardLast,
        ]
        .into_iter()
        .find(|f| {
            self.day_input(*f)
                .is_some_and(|i| i.focus_handle(cx).is_focused(window))
        })
    }

    /// Opens the calendar of `of`, the keyboard in its field.
    pub(super) fn open_day_pick(
        &mut self,
        of: DayField,
        walking: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(input) = self.day_input(of).filter(|_| self.day_editable(of)) else {
            return;
        };
        let at = self.day_said(of, cx).unwrap_or(self.today);
        let days = of
            .last()
            .and_then(|last| self.day_said(last, cx))
            .and_then(|last| at.until(last).ok())
            .map_or(0, |s| s.get_days().max(0));
        self.day_pick = Some(DayPick {
            of,
            input: input.entity_id(),
            at,
            month: at.first_of_month(),
            before: input.read(cx).value().to_string(),
            days,
            walking,
        });
        input.update(cx, |s, cx| s.focus(window, cx));
        cx.notify();
    }

    /// The calendar button of `of`: opens it, or closes the open one.
    fn toggle_day_pick(&mut self, of: DayField, window: &mut Window, cx: &mut Context<Self>) {
        if self.day_pick_of(of, window, cx).is_some() {
            self.day_pick = None;
            cx.notify();
        } else {
            self.open_day_pick(of, false, window, cx);
        }
    }

    /// `↓` in a date field, `Alt+D` in the out of office's: its calendar
    /// opens; open, `↓` is a week on.
    pub(super) fn day_down(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(of) = self.day_field_focused(window, cx) else {
            cx.propagate();
            return;
        };
        if self.day_pick_of(of, window, cx).is_some() {
            self.day_step(DayStep::Days(7), window, cx);
        } else {
            self.open_day_pick(of, true, window, cx);
        }
    }

    pub(super) fn day_step(&mut self, step: DayStep, window: &mut Window, cx: &mut Context<Self>) {
        let Some(of) = self.day_field_focused(window, cx) else {
            cx.propagate();
            return;
        };
        let Some(at) = self.day_pick_of(of, window, cx).map(|p| p.at) else {
            cx.propagate();
            return;
        };
        let to = match step {
            DayStep::Days(n) => at.checked_add(n.days()),
            DayStep::Months(n) => at.checked_add(n.months()),
        }
        .unwrap_or(at);
        // Nothing ends before it starts.
        let first = of.first().and_then(|f| self.day_said(f, cx));
        let to = first.map_or(to, |f| to.max(f));
        if let Some(p) = &mut self.day_pick {
            p.at = to;
            p.month = to.first_of_month();
            p.walking = true;
        }
        self.day_put(of, to, window, cx);
    }

    /// `day` in the field; a time of day typed beside it stays.
    fn day_put(&mut self, of: DayField, day: Date, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.day_input(of) else {
            return;
        };
        let mut text = self.prefs.dates.write(day);
        if of.is_away() {
            let now = input.read(cx).value().to_string();
            if let (_, Some(t)) = away::timed(&now) {
                text = format!("{text} {}", t.strftime("%H:%M"));
            }
        }
        // `set_value` sends no `Change`.
        input.update(cx, |s, cx| s.set_value(text, window, cx));
        if of.is_away() {
            self.read_away_days(cx);
        }
        cx.notify();
    }

    /// What was typed in `of` moves its open calendar.
    pub(super) fn day_typed(&mut self, of: DayField, cx: &mut Context<Self>) {
        let said = self.day_said(of, cx);
        if let Some(p) = self.day_pick.as_mut().filter(|p| p.of == of) {
            p.walking = false;
            if let Some(d) = said {
                p.at = d;
                p.month = d.first_of_month();
            }
            cx.notify();
        }
    }

    /// `of` lost the keyboard: its calendar is closed. Not when the whole
    /// window did: it comes back to the same field.
    pub(super) fn day_left(&mut self, of: DayField, window: &Window) {
        if window.is_window_active() {
            self.day_pick.take_if(|p| p.of == of);
        }
    }

    /// `Enter`: the calendar closes on its day. In the card the key goes
    /// on to the field, which takes its text; in the form it ends here,
    /// the keyboard still in the field, and in the out of office, where it
    /// would set that.
    pub(super) fn day_take(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let of = self.day_field_focused(window, cx);
        let open = of.filter(|of| self.day_pick_of(*of, window, cx).is_some());
        self.day_pick = None;
        match open {
            Some(of) if of.is_away() => {
                self.away_last_follows(of, window, cx);
                cx.notify();
            }
            Some(DayField::DraftFirst | DayField::DraftLast) => {
                self.draft_commit_times(window, cx);
                cx.notify();
            }
            _ => cx.propagate(),
        }
    }

    /// `Esc`: the calendar closes and the field says what it did before.
    pub(super) fn day_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let open = self
            .day_field_focused(window, cx)
            .is_some_and(|of| self.day_pick_of(of, window, cx).is_some());
        let Some(p) = self.day_pick.take().filter(|_| open) else {
            cx.propagate();
            return;
        };
        if let Some(input) = self.day_input(p.of) {
            // The card's event may have been moved elsewhere meanwhile.
            let text = match p.of {
                DayField::CardFirst => self.panel.as_ref().map(|p| p.filled[0].clone()),
                DayField::CardLast => self.panel.as_ref().map(|p| p.filled[3].clone()),
                _ => None,
            }
            .unwrap_or(p.before);
            input.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        if p.of.is_away() {
            self.read_away_days(cx);
        }
        cx.notify();
    }

    /// A click on `day`: taken at once, the keyboard still in the field.
    fn day_clicked(
        &mut self,
        of: DayField,
        day: Date,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.day_put(of, day, window, cx);
        self.day_pick = None;
        match of {
            DayField::DraftFirst | DayField::DraftLast => {
                self.draft_commit_times(window, cx);
            }
            DayField::CardFirst => {
                self.commit_field(Field::Day, window, cx);
            }
            DayField::CardLast => {
                self.commit_field(Field::LastDay, window, cx);
            }
            DayField::AwayFirst | DayField::AwayLast => self.away_last_follows(of, window, cx),
        }
        cx.notify();
    }

    /// A first day picked after the last one: the out of office is that
    /// one day until another last is said.
    fn away_last_follows(&mut self, of: DayField, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(first), Some(last)) = (
            self.day_said(DayField::AwayFirst, cx),
            self.day_said(DayField::AwayLast, cx),
        ) else {
            return;
        };
        if of == DayField::AwayFirst
            && last < first
            && let Some(input) = self.day_input(DayField::AwayLast)
        {
            input.update(cx, |s, cx| s.set_value("", window, cx));
            self.read_away_days(cx);
        }
    }

    fn day_month(&mut self, by: i64, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.day_pick {
            p.month = p.month.checked_add(by.months()).unwrap_or(p.month);
            cx.notify();
        }
    }
}

/// A date field with its calendar button.
pub fn field(
    view: &CalendarView,
    of: DayField,
    window: &Window,
    cx: &mut Context<CalendarView>,
) -> Option<Div> {
    let p = palette();
    let input = view.day_input(of)?;
    let pick = view.day_pick_of(of, window, cx);
    let mut context = KeyContext::default();
    if !of.is_away() {
        context.add("DayField");
    }
    if let Some(pick) = pick {
        context.add("DayPick");
        if pick.walking {
            context.add("DayWalk");
        }
    }
    let button = widgets::icon_square("calendar", p.hover, &p)
        .id(of.selector())
        .debug_selector(move || of.selector().to_owned())
        .when(pick.is_some(), |e| e.bg(p.selection))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, _, w, cx| {
                w.prevent_default();
                cx.stop_propagation();
                v.toggle_day_pick(of, w, cx);
            }),
        );
    Some(
        div()
            .key_context(context)
            // A press in the text opens it too; typing goes on as ever.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    if v.day_pick_of(of, w, cx).is_none() {
                        v.open_day_pick(of, false, w, cx);
                    }
                }),
            )
            .child(
                Input::new(&input)
                    .pr_1()
                    .when(view.day_editable(of), |i| i.suffix(button)),
            ),
    )
}

/// The open calendar of one of `fields`, to draw under their row.
pub fn calendar(
    view: &CalendarView,
    fields: [DayField; 2],
    window: &Window,
    cx: &mut Context<CalendarView>,
) -> Option<Div> {
    let pick = fields
        .into_iter()
        .find_map(|of| view.day_pick_of(of, window, cx))?;
    let p = palette();
    let of = pick.of;
    let first = of.first().and_then(|f| view.day_said(f, cx));
    // The days it covers with the one it is on.
    let (from, to) = match first {
        Some(first) => (first, pick.at),
        None if of.is_away() => (
            pick.at,
            view.day_said(DayField::AwayLast, cx).unwrap_or(pick.at),
        ),
        None => (
            pick.at,
            pick.at.checked_add(pick.days.days()).unwrap_or(pick.at),
        ),
    };
    let page = month_page(pick.month, view.prefs.week_start)?;
    let turn = |id: &'static str, icon: &'static str, by: i64, cx: &mut Context<CalendarView>| {
        widgets::icon_square(icon, p.hover, &p)
            .id(id)
            .debug_selector(move || id.to_owned())
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    w.prevent_default();
                    cx.stop_propagation();
                    v.day_month(by, cx);
                }),
            )
    };
    let header = div()
        .flex()
        .items_center()
        .child(
            div()
                .flex_1()
                .pl_2()
                .font_weight(FontWeight::SEMIBOLD)
                .child(pick.month.strftime("%B %Y").to_string()),
        )
        .child(turn("day-pick-prev", "chevron-left", -1, cx))
        .child(turn("day-pick-next", "chevron-right", 1, cx));
    let names = div().flex().children(page[..7].iter().map(|d| {
        div()
            .w(px(style::PICK_DAY_PX))
            .text_center()
            .text_size(px(style::TEXT_HINT_PX))
            .text_color(p.muted)
            .child(
                d.strftime("%a")
                    .to_string()
                    .chars()
                    .take(2)
                    .collect::<String>(),
            )
    }));
    let weeks: Vec<Div> = page
        .chunks(7)
        .map(|week| {
            div().flex().children(week.iter().map(|&d| {
                let chosen = d == pick.at;
                let before = first.is_some_and(|f| d < f);
                div()
                    .debug_selector(move || format!("pick-day-{d}"))
                    .size(px(style::PICK_DAY_PX))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(style::RADIUS_PX))
                    .when(d.month() != pick.month.month() || before, |e| {
                        e.text_color(p.faint)
                    })
                    .when(from <= d && d <= to, |e| e.bg(p.selection))
                    .when(d == view.today, |e| {
                        e.text_color(p.today).font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(chosen, |e| e.bg(p.foreground).text_color(p.surface))
                    .when(!before && !chosen, |e| e.hover(|e| e.bg(p.hover)))
                    .when(!before, |e| {
                        e.cursor_pointer().on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, _, w, cx| {
                                // The field keeps the keyboard.
                                w.prevent_default();
                                cx.stop_propagation();
                                v.day_clicked(of, d, w, cx);
                            }),
                        )
                    })
                    .child(d.day().to_string())
            }))
        })
        .collect();
    Some(framed(
        &p,
        header,
        names,
        weeks,
        if pick.walking {
            "Arrows · PgUp/PgDn · Enter · Esc"
        } else if of.is_away() {
            "Type a date or pick a day · Esc"
        } else {
            "Type a date or ↓ to walk · Esc"
        },
        cx,
    ))
}

fn framed(
    p: &Palette,
    header: Div,
    names: Div,
    weeks: Vec<Div>,
    keys: &'static str,
    cx: &mut Context<CalendarView>,
) -> Div {
    div().flex().child(
        div()
            .debug_selector(|| "day-pick".to_owned())
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .border_1()
            .border_color(p.border)
            .rounded(px(style::RADIUS_PX))
            // A press between the days leaves the keyboard in the field.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, w, cx| {
                    w.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .child(header)
            .child(names)
            .children(weeks)
            .child(
                div()
                    .w(px(style::PICK_DAY_PX * 7.0))
                    .px_2()
                    .text_color(p.faint)
                    .text_size(px(style::TEXT_HINT_PX))
                    .child(keys),
            ),
    )
}
