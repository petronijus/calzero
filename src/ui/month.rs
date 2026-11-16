//! The month: a row of day cells per week, bars for events that cover
//! whole days or several, a line per timed event, "+N more" when a cell
//! is full.
//!
//! The month before and the month after are stacked above and below the
//! shown one, in one strip that the pan shifts up and down.

use chronos::event::{EventTime, Status as EventStatus};
use chronos::view::grid::{month_fit, month_week};
use chronos::view::occurrence::Occurrence;
use chronos::view::period::Period;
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
                .text_size(px(11.0))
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
        .children(
            months
                .iter()
                .map(|m| month_block(view, items, &p, m, month_h, col_w)),
        );

    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .on_scroll(cx.listener(|v, e: &ScrollEvent, w, cx| v.on_scroll(e, w, cx)))
        .child(header)
        .child(div().relative().flex_1().overflow_hidden().child(strip))
}

fn month_block(
    view: &CalendarView,
    items: &[Occurrence],
    p: &Palette,
    month: &Period,
    h: f32,
    col_w: f32,
) -> Div {
    let weeks = month.weeks();
    let row_h = h / weeks.len().max(1) as f32;
    div().h(px(h)).flex().flex_col().children(
        weeks
            .iter()
            .map(|week| week_row(view, items, p, month, week, row_h, col_w)),
    )
}

fn week_row(
    view: &CalendarView,
    items: &[Occurrence],
    p: &Palette,
    month: &Period,
    week: &[Date],
    row_h: f32,
    col_w: f32,
) -> Div {
    let mw = month_week(items, week, &view.zone);
    let lines = ((row_h - DAY_NUMBER_PX - 2.0) / style::ROW_PX)
        .floor()
        .max(0.0) as usize;
    let fit = month_fit(&mw, lines);
    let list_top = DAY_NUMBER_PX + fit.bar_rows as f32 * style::ROW_PX;

    let cells = week.iter().enumerate().map(|(i, &d)| {
        let in_month = month.contains(d);
        let today = d == view.today;
        let shown = &mw.timed[i][..fit.timed_shown[i]];
        let more = fit.more[i];
        div()
            .relative()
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
                    .rounded(px(9.0))
                    .text_size(px(11.0))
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
                    .children(shown.iter().map(|&k| timed_line(view, p, &items[k])))
                    .when(more > 0, |e| {
                        e.child(
                            div()
                                .h(px(style::ROW_PX))
                                .px(px(6.0))
                                .text_size(px(11.0))
                                .text_color(p.muted)
                                .child(format!("+{more} more")),
                        )
                    }),
            )
    });

    let bars = mw.bars.iter().filter(|b| b.row < fit.bar_rows).map(|b| {
        let o = &items[b.item];
        let accent = style::accent(&view.snapshot, p, o);
        div()
            .absolute()
            .top(px(DAY_NUMBER_PX + b.row as f32 * style::ROW_PX))
            .left(px(b.first as f32 * col_w + 2.0))
            .w(px(((b.end - b.first) as f32 * col_w - 4.0).max(4.0)))
            .h(px(style::ROW_PX - 2.0))
            .px_1()
            .overflow_hidden()
            .rounded(px(4.0))
            .bg(style::block_fill(accent))
            .border_l_2()
            .border_color(accent)
            .line_height(px(style::ROW_PX - 2.0))
            .text_size(px(11.0))
            .when(o.status == EventStatus::Tentative, |e| e.opacity(0.65))
            .when(o.declined, |e| e.opacity(0.45).line_through())
            .child(style::title(o))
    });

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
        d.strftime("%-d %b").to_string()
    } else {
        d.day().to_string()
    }
}

fn timed_line(view: &CalendarView, p: &Palette, o: &Occurrence) -> Div {
    let accent = style::accent(&view.snapshot, p, o);
    let time = match &o.time {
        EventTime::Timed { start, .. } => start
            .to_zoned(view.zone.clone())
            .strftime("%H:%M")
            .to_string(),
        EventTime::AllDay { .. } => String::new(),
    };
    div()
        .h(px(style::ROW_PX))
        .px(px(6.0))
        .flex()
        .items_center()
        .gap_1()
        .overflow_hidden()
        .text_size(px(11.0))
        .when(o.status == EventStatus::Tentative, |e| e.opacity(0.65))
        .when(o.declined, |e| e.opacity(0.45).line_through())
        .child(div().flex_none().size(px(6.0)).rounded_full().bg(accent))
        .child(div().flex_none().text_color(p.muted).child(time))
        .child(div().child(style::title(o)))
}
