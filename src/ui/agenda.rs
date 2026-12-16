//! The agenda (`L`): the shown period's days as a list, each with its
//! events (`calzero::view::agenda`). It follows the period (`←`/`→`, `T`,
//! go to date), and an event is selected, opened and changed as on the
//! grid; a view key (`W`, `M`, `1`–`9`) goes back to the grid.

use calzero::event::EventTime;
use calzero::view::agenda::by_day;
use calzero::view::occurrence::Occurrence;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style::{self, palette};
use super::widgets;

pub fn render(view: &mut CalendarView, cx: &mut Context<CalendarView>) -> impl IntoElement {
    let p = palette();
    let shown = view.drawn_items();
    let items: &[Occurrence] = &shown;
    let days = view.period.days();
    let list = by_day(items, &days, &view.zone);
    let zone = view.zone.clone();
    let mut col = div()
        .id("agenda")
        .size_full()
        .overflow_y_scroll()
        .px_4()
        .py_2()
        .flex()
        .flex_col()
        .gap_1();
    if list.is_empty() {
        col = col.child(
            div()
                .py_4()
                .text_color(p.muted)
                .child("No events in these days"),
        );
    }
    for (day, on) in list {
        let today = day == view.today;
        col = col.child(
            div()
                .pt_3()
                .pb_1()
                .border_b_1()
                .border_color(p.border)
                .text_color(if today { p.today } else { p.muted })
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!(
                    "{} {}{}",
                    day.strftime("%A"),
                    style::dates().day_month_long(day),
                    if today { " · today" } else { "" }
                )),
        );
        for i in on {
            let o = &items[i];
            let accent = style::accent(&view.snapshot, &p, o);
            let selected = view.selection.contains(o);
            let when = match &o.time {
                EventTime::AllDay { .. } => "all day".to_owned(),
                EventTime::Timed { start, end, .. } => {
                    let (a, b) = (start.to_zoned(zone.clone()), end.to_zoned(zone.clone()));
                    // Times outside this day show their date.
                    let at = |z: &jiff::Zoned| {
                        if z.date() == day {
                            super::style::time(z)
                        } else {
                            format!(
                                "{} {}",
                                style::dates().day_month(z.date()),
                                super::style::time(z)
                            )
                        }
                    };
                    format!("{}–{}", at(&a), at(&b))
                }
            };
            let calendar = view.row(o.cal).map(|r| r.name.clone()).unwrap_or_default();
            col = col.child(
                super::select::event_handlers(div(), o, cx)
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .py(px(3.0))
                    .rounded(px(style::RADIUS_PX))
                    .cursor_pointer()
                    .when(selected, |e| e.bg(p.selection))
                    .when(!selected, |e| e.hover(|e| e.bg(p.hover)))
                    .when(o.declined, |e| e.opacity(0.5))
                    .child(widgets::dot(accent))
                    .child(div().w(px(150.0)).text_color(p.muted).child(when))
                    .child(div().flex_1().overflow_hidden().child(style::title(o)))
                    .child(
                        div()
                            .w(px(180.0))
                            .overflow_hidden()
                            .text_color(p.muted)
                            .child(calendar),
                    ),
            );
        }
    }
    col
}
