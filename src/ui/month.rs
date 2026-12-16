//! The month: a row of day cells per week, bars for events that cover
//! whole days or several, a line per timed event, "+N more" when a cell
//! is full.
//!
//! The month before and the month after are stacked above and below the
//! shown one, in one strip that the pan shifts up and down.

use calzero::event::{EventTime, Status as EventStatus};
use calzero::view::grid::{month_fit, month_week};
use calzero::view::occurrence::Occurrence;
use calzero::view::period::Period;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::Date;

use super::calendar::CalendarView;
use super::style::{self, Palette, palette};

/// The height of the day number at the top of a cell.
const DAY_NUMBER_PX: f32 = 22.0;

pub fn render(
    view: &mut CalendarView,
    window: &mut Window,
    cx: &mut Context<CalendarView>,
) -> impl IntoElement {
    let p = palette();
    let width = view.content_width(window);
    let columns = view.period.weeks().first().map_or(7, Vec::len).max(1);
    let col_w = width / columns as f32;
    let month_h = view.period_px(window);
    let header_days = view.period.weeks().first().cloned().unwrap_or_default();

    let header = div()
        .flex()
        .flex_none()
        .h(px(style::ROW_PX))
        .border_b_1()
        .border_color(p.border)
        .children(header_days.iter().map(|d| {
            div()
                .w(px(col_w))
                .text_center()
                .text_size(px(style::TEXT_SMALL_PX))
                .text_color(p.muted)
                .child(d.strftime("%a").to_string())
        }));

    let months = [view.period.prev(), view.period, view.period.next()];
    // Once per frame: with changes on their way it is a copy.
    let shown = view.drawn_items();
    let items: &[Occurrence] = &shown;
    let strip = div()
        .absolute()
        .left_0()
        .w(px(width))
        .top(px(-(month_h + view.pan.offset())))
        .children(months.iter().enumerate().map(|(i, m)| {
            // The months before and after with their events only while a
            // pan can show them.
            let panning = view.pan.is_moving() || view.pan.offset() != 0.0;
            let events: &[Occurrence] = if panning || i == 1 { items } else { &[] };
            // Where the month starts in what is seen.
            let top = (i as f32 - 1.0) * month_h - view.pan.offset();
            month_block(view, events, &p, m, month_h, top, col_w, cx)
        }));

    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .on_scroll(cx.listener(|v, e: &ScrollEvent, w, cx| v.on_scroll(e, w, cx)))
        .relative()
        .child(notches(cx))
        .child(header)
        .child(div().relative().flex_1().overflow_hidden().child(strip))
}

/// A wheel's notch over the month is a month, before the smooth wheel
/// ([`super::wheel`], painted later) would take it for a scroll.
fn notches(cx: &mut Context<CalendarView>) -> impl IntoElement {
    let view = cx.weak_entity();
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            window.on_mouse_event(move |e: &ScrollEvent, phase, window, cx| {
                if phase == DispatchPhase::Capture
                    && matches!(e.delta, ScrollDelta::Lines(_))
                    && hitbox.should_handle_scroll(window)
                {
                    view.update(cx, |v, cx| v.on_scroll(e, window, cx)).ok();
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

#[allow(clippy::too_many_arguments)]
fn month_block(
    view: &CalendarView,
    items: &[Occurrence],
    p: &Palette,
    month: &Period,
    h: f32,
    top: f32,
    col_w: f32,
    cx: &mut Context<CalendarView>,
) -> Div {
    let weeks = month.weeks();
    let row_h = h / weeks.len().max(1) as f32;
    let mut rows = Vec::with_capacity(weeks.len());
    for (i, week) in weeks.iter().enumerate() {
        let y = top + i as f32 * row_h;
        // A week out of sight takes its room and nothing more.
        rows.push(if y + row_h > 0.0 && y < h {
            week_row(view, items, p, month, week, row_h, col_w, cx)
        } else {
            div().h(px(row_h))
        });
    }
    div().h(px(h)).flex().flex_col().children(rows)
}

#[allow(clippy::too_many_arguments)]
fn week_row(
    view: &CalendarView,
    items: &[Occurrence],
    p: &Palette,
    month: &Period,
    week: &[Date],
    row_h: f32,
    col_w: f32,
    cx: &mut Context<CalendarView>,
) -> Div {
    let mw = month_week(items, week, &view.zone);
    let lines = ((row_h - DAY_NUMBER_PX - 2.0) / style::ROW_PX)
        .floor()
        .max(0.0) as usize;
    let fit = month_fit(&mw, lines);
    let list_top = DAY_NUMBER_PX + fit.bar_rows as f32 * style::ROW_PX;

    let mut cells = Vec::with_capacity(week.len());
    for (i, &d) in week.iter().enumerate() {
        let in_month = month.contains(d);
        let today = d == view.today;
        let shown = &mw.timed[i][..fit.timed_shown[i]];
        let more = fit.more[i];
        let mut lines = Vec::with_capacity(shown.len());
        for &k in shown {
            lines.push(timed_line(view, p, &items[k], cx));
        }
        cells.push(
            div()
                .relative()
                .on_mouse_move(cx.listener(|v, _: &MouseMoveEvent, _, cx| v.event_hover(None, cx)))
                .flex_none()
                .w(px(col_w))
                .h_full()
                .border_l_1()
                .border_color(p.border)
                .when(style::is_weekend(d), |e| e.bg(p.weekend))
                .child(
                    div()
                        .absolute()
                        .top(px(3.0))
                        .left(px(4.0))
                        .px(px(5.0))
                        .rounded_full()
                        .text_size(px(style::TEXT_SMALL_PX))
                        .text_color(if in_month { p.foreground } else { p.muted })
                        .when(today, |e| e.bg(p.today).text_color(gpui_kit::white()))
                        .child(day_label(d)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(list_top))
                        .left_0()
                        .right_0()
                        .flex()
                        .flex_col()
                        .children(lines)
                        .when(more > 0, |e| {
                            e.child(
                                div()
                                    .h(px(style::ROW_PX))
                                    .px(px(6.0))
                                    .text_size(px(style::TEXT_SMALL_PX))
                                    .text_color(p.muted)
                                    .child(format!("+{more} more")),
                            )
                        }),
                ),
        );
    }

    let mut bars = Vec::new();
    for b in mw.bars.iter().filter(|b| b.row < fit.bar_rows) {
        let o = &items[b.item];
        let accent = style::accent(&view.snapshot, p, o);
        let selected = view.selection.contains(o);
        let look = style::look(p, accent, o, selected);
        bars.push(
            super::select::event_handlers(div(), o, cx)
                .absolute()
                .top(px(DAY_NUMBER_PX + b.row as f32 * style::ROW_PX))
                .left(px(b.first as f32 * col_w + 2.0))
                .w(px(((b.end - b.first) as f32 * col_w - 4.0).max(4.0)))
                .h(px(style::ROW_PX - 2.0))
                .px_1()
                .overflow_hidden()
                .rounded(px(style::RADIUS_PX))
                .bg(look.fill)
                .text_color(look.text)
                .border_1()
                .border_color(look.edge)
                .when(style::awaiting(o, selected), |e| e.border_dashed())
                .line_height(px(style::ROW_PX - 4.0))
                .text_size(px(style::TEXT_SMALL_PX))
                .when(o.status == EventStatus::Tentative, |e| e.opacity(0.65))
                .when(o.declined, |e| e.line_through())
                .child(style::title(o)),
        );
    }

    div()
        .relative()
        .flex()
        .h(px(row_h))
        .border_b_1()
        .border_color(p.border)
        .children(cells)
        .children(bars)
}

/// "1 Dec" on the first of a month, else the day's number.
fn day_label(d: Date) -> String {
    if d.day() == 1 {
        super::style::dates().day_month(d)
    } else {
        d.day().to_string()
    }
}

fn timed_line(
    view: &CalendarView,
    p: &Palette,
    o: &Occurrence,
    cx: &mut Context<CalendarView>,
) -> Div {
    let accent = style::accent(&view.snapshot, p, o);
    let selected = view.selection.contains(o);
    let time = match &o.time {
        EventTime::Timed { start, .. } => style::time(&start.to_zoned(view.zone.clone())),
        EventTime::AllDay { .. } => String::new(),
    };
    let quiet = time.len();
    let text = format!("{time} {}", style::title(o));
    let id = o.id.clone();
    super::select::event_handlers(div(), o, cx)
        .debug_selector(move || format!("month-event-{id}"))
        .h(px(style::ROW_PX))
        .px(px(6.0))
        .flex()
        .items_center()
        .gap_1()
        .overflow_hidden()
        .rounded(px(style::RADIUS_PX))
        .when(selected, |e| e.bg(p.selection))
        .when(style::awaiting(o, selected), |e| {
            e.border_1().border_dashed().border_color(accent)
        })
        .text_size(px(style::TEXT_SMALL_PX))
        .when(o.status == EventStatus::Tentative, |e| e.opacity(0.65))
        .when(o.declined, |e| e.opacity(0.45).line_through())
        .whitespace_nowrap()
        .child(div().flex_none().size(px(6.0)).rounded_full().bg(accent))
        // The time and the title as one element: a month has hundreds.
        .child(StyledText::new(text).with_highlights([(
            0..quiet,
            HighlightStyle {
                color: Some(p.muted),
                ..Default::default()
            },
        )]))
}
