//! The time grid: 1–9 days or a week, hours down, days across, all-day
//! events in a lane above the hours.
//!
//! The period before and the period after are laid out beside the shown
//! one, in one strip that the pan shifts sideways (`calzero::view::pan`).

use calzero::event::{EventTime, Status as EventStatus};
use calzero::view::density::{LANE_ROWS, Lane};
use calzero::view::grid::{
    Bar, TimedBlock, bars, bars_per_column, in_all_day_lane, lane_fit, nested_columns,
};
use calzero::view::occurrence::Occurrence;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::civil::Date;

use super::calendar::{CalendarView, SCROLL_SETTLE};
use super::create::{Ghost, LaneGhost};
use super::style::{self, Palette, palette};
use calzero::view::edit::Grip;
use calzero::view::selection::EventKey;

/// Everything a column needs to draw its blocks.
struct Ctx<'a> {
    view: &'a CalendarView,
    /// What is drawn ([`CalendarView::shown_items`]); blocks and bars
    /// index into it.
    items: &'a [Occurrence],
    p: &'a Palette,
    hour_px: f32,
    col_w: f32,
    /// Where the window's first visible column sits in the strip.
    visible_left: f32,
}

pub fn render(
    view: &mut CalendarView,
    window: &mut Window,
    cx: &mut Context<CalendarView>,
) -> impl IntoElement {
    let p = palette();
    let size = window.viewport_size();
    let period_px = view.period_px(window);
    // Columns per period: its shown days (the same number for each).
    let n = view.period.days().len().max(1);
    let col_w = period_px / n as f32;
    let hour_px = view
        .prefs
        .density
        .hour_px(f32::from(size.height) - style::TOOLBAR_PX - style::DAY_HEADER_PX);

    // The window resized or the zoom changed: keep the same hour on top.
    let offset = view.scroll.offset();
    if view.last_hour_px > 0.0 && view.last_hour_px != hour_px {
        let y = f32::from(offset.y) * hour_px / view.last_hour_px;
        view.scroll.set_offset(point(offset.x, px(y)));
    }
    view.last_hour_px = hour_px;
    // Re-applied on every frame while the window settles (a tiling window
    // manager resizes it right after it opens), never after.
    if let Some(since) = view.scroll_pending {
        if since.elapsed() >= SCROLL_SETTLE {
            view.scroll_pending = None;
        } else {
            let hour = if view.period.contains(view.today) {
                let now = view.now.to_zoned(view.zone.clone());
                (f32::from(now.hour()) - 2.0).max(0.0)
            } else {
                style::FIRST_HOUR
            };
            view.scroll.set_offset(point(px(0.0), px(-hour * hour_px)));
        }
    }

    let periods = [view.period.prev(), view.period, view.period.next()];
    let panning = view.pan.is_moving() || view.pan.offset() != 0.0;
    let days: Vec<Date> = periods.iter().flat_map(|q| q.days()).collect();
    // On whole pixels, like the column edges (`column_edge`).
    let strip_left = (-(period_px + view.pan.offset())).round();
    let strip_w = column_edge(col_w, days.len());
    let shown = view.drawn_items();
    let items: &[Occurrence] = &shown;
    let min_span = (style::MIN_BLOCK_PX / hour_px * 60.0).ceil() as i64;
    // An event that starts once a longer one's title can be read is drawn
    // over it, indented (as the old app does); sooner, they share the
    // width.
    let readable = ((style::LINE_PX + 4.0) / hour_px * 60.0).ceil() as i64;
    let columns = nested_columns(
        items,
        &days,
        &view.zone,
        min_span,
        readable,
        style::CASCADE_INDENT_PX / col_w.max(1.0),
    );
    // The lane is fitted per period, so a busy neighbour off screen never
    // changes how the shown days look; its height is the shown period's.
    let parts: Vec<LanePart> = periods
        .iter()
        .enumerate()
        .map(|(k, q)| lane_part(view, items, &q.days(), k * n))
        .collect();
    let lane_lines = parts[1].lines;
    let collapsed = view.prefs.density.lane == Lane::Collapsed;

    let gutter_px = view.gutter_px();
    let ghosts: Vec<Vec<Ghost>> = days.iter().map(|&d| view.ghosts_on(d, cx)).collect();
    let lane_ghosts: Vec<(Date, Vec<LaneGhost>)> = days
        .iter()
        .map(|&d| (d, view.lane_ghosts_on(d, cx)))
        .filter(|(_, g)| !g.is_empty())
        .collect();
    // A new all-day event shows on a line of its own below the bars.
    let ghost_line = usize::from(!lane_ghosts.is_empty());
    let lane_h = (lane_lines + ghost_line).max(1) as f32 * style::ROW_PX + 4.0;
    let c = Ctx {
        view,
        items,
        p: &p,
        hour_px,
        col_w,
        visible_left: -strip_left,
    };

    let header = div()
        .flex()
        .flex_none()
        .h(px(style::DAY_HEADER_PX))
        .border_b_1()
        .border_color(p.border)
        .child(super::zones::headers(c.view, cx))
        .child(strip(
            strip_left,
            strip_w,
            div()
                .relative()
                .h_full()
                .children(days.iter().enumerate().map(|(i, &d)| day_header(&c, i, d))),
        ));

    let lane = div()
        .flex()
        .flex_none()
        .h(px(lane_h))
        .border_b_1()
        .border_color(p.border)
        .child(
            div()
                .id("all-day-label")
                .w(px(gutter_px))
                .flex_none()
                .pt(px(4.0))
                .pr(px(6.0))
                .text_right()
                .text_size(px(10.0))
                .text_color(p.muted)
                .cursor_pointer()
                .on_click(cx.listener(|v, _, _, cx| v.cycle_lane_by_mouse(cx)))
                .child(if collapsed { "all-day ▸" } else { "all-day" }),
        )
        .child(strip(
            strip_left,
            strip_w,
            div()
                .relative()
                .size_full()
                .children(days.iter().enumerate().map(|(i, &d)| {
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left(px(column_edge(col_w, i)))
                        .w(px(column_edge(col_w, i + 1) - column_edge(col_w, i)))
                        .border_l_1()
                        .border_color(p.border)
                        .when(style::is_weekend(d), |e| e.bg(p.weekend))
                        .debug_selector(|| format!("lane-{d}"))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |v, _, _, cx| v.lane_press(d, cx)),
                        )
                        .on_mouse_move(cx.listener(move |v, e: &MouseMoveEvent, _, cx| {
                            if e.pressed_button == Some(MouseButton::Left) {
                                v.lane_drag(d, cx)
                            }
                        }))
                }))
                .children(lane_ghosts.iter().map(|(d, list)| {
                    let LaneGhost { calendar, title } = &list[list.len() - 1];
                    let accent = style::color(
                        c.view
                            .snapshot
                            .calendars
                            .get(calendar)
                            .and_then(|s| s.color),
                        p.fallback_event,
                    );
                    div()
                        .absolute()
                        .top(px(2.0 + lane_lines as f32 * style::ROW_PX))
                        .left(px(column_left(&days, *d, col_w) + 2.0))
                        .w(px(column_width(&days, *d, col_w) - 4.0))
                        .h(px(style::ROW_PX - 2.0))
                        .px_1()
                        .overflow_hidden()
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(accent)
                        .bg(style::block_fill(accent))
                        .opacity(0.9)
                        .line_height(px(style::ROW_PX - 2.0))
                        .child(if title.is_empty() {
                            "(no title)".to_owned()
                        } else {
                            title.clone()
                        })
                }))
                .children({
                    let mut bars = Vec::new();
                    for part in &parts {
                        for b in part.bars.iter().filter(|b| b.row < part.shown_rows) {
                            bars.push(lane_bar(&c, b, &items[b.item], cx));
                        }
                    }
                    bars
                })
                .children(
                    parts
                        .iter()
                        .flat_map(|part| {
                            part.more
                                .iter()
                                .enumerate()
                                .filter(|(_, n)| **n > 0)
                                .map(|(i, &n)| (part.first_column + i, n, part.shown_rows))
                        })
                        .map(|(i, n, shown_rows)| {
                            let label = if collapsed {
                                format!("{n} all-day")
                            } else {
                                format!("+{n}")
                            };
                            div()
                                .id(("all-day-more", i))
                                .debug_selector(move || format!("all-day-more-{i}"))
                                // Its click shows more, never a new event.
                                .block_mouse_except_scroll()
                                .absolute()
                                .top(px(2.0 + shown_rows as f32 * style::ROW_PX))
                                .left(px(column_edge(col_w, i) + 6.0))
                                .h(px(style::ROW_PX - 2.0))
                                .text_size(px(11.0))
                                .text_color(p.muted)
                                .cursor_pointer()
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if collapsed {
                                        v.cycle_lane_by_mouse(cx)
                                    } else {
                                        v.expand_lane(cx)
                                    }
                                }))
                                .child(label)
                        }),
                ),
        ));

    let grid_h = 24.0 * hour_px;
    let gutter = super::zones::gutter(c.view, super::zones::reference_day(c.view), hour_px, grid_h);
    let body = div()
        .id("time-grid")
        .debug_selector(|| "time-grid".to_owned())
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&view.scroll)
        .child(div().flex().h(px(grid_h)).child(gutter).child(strip(
            strip_left,
            strip_w,
            div().relative().h(px(grid_h)).children(
                days.iter().zip(&columns).zip(&ghosts).enumerate().map(
                    |(i, ((&d, col), ghosts))| {
                        // The neighbouring periods' events only while
                        // they can be seen: a pan redraws before it
                        // moves them in.
                        if panning || view.period.contains(d) {
                            day_column(&c, i, d, col, ghosts, cx)
                        } else {
                            day_column(&c, i, d, &[], &[], cx)
                        }
                    },
                ),
            ),
        )));

    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .on_scroll(cx.listener(|v, e: &ScrollEvent, w, cx| v.on_scroll(e, w, cx)))
        .child(header)
        .child(lane)
        .child(body)
}

/// One period's share of the all-day lane, in strip columns.
struct LanePart {
    first_column: usize,
    bars: Vec<Bar>,
    /// Bar rows drawn.
    shown_rows: usize,
    /// Per column of the period: "+N", or the count when collapsed.
    more: Vec<usize>,
    /// Lines the period needs.
    lines: usize,
}

fn lane_part(
    view: &CalendarView,
    items: &[Occurrence],
    days: &[Date],
    first_column: usize,
) -> LanePart {
    let (mut lane_bars, rows) = bars(items, days, &view.zone, |o| in_all_day_lane(&o.time));
    let (shown_rows, more, lines) = match view.prefs.density.lane {
        Lane::Collapsed => {
            let counts = bars_per_column(&lane_bars, days.len());
            let any = counts.iter().any(|&n| n > 0);
            (0, counts, usize::from(any))
        }
        lane => {
            let cap = if lane == Lane::Expanded {
                rows
            } else {
                LANE_ROWS
            };
            let fit = lane_fit(&lane_bars, rows, days.len(), cap);
            let lines = fit.bar_rows + usize::from(fit.more.iter().any(|&n| n > 0));
            (fit.bar_rows, fit.more, lines)
        }
    };
    for b in &mut lane_bars {
        b.first += first_column;
        b.end += first_column;
    }
    LanePart {
        first_column,
        bars: lane_bars,
        shown_rows,
        more,
        lines,
    }
}

/// A clipping box whose content, `width` wide, is shifted to `left`.
fn strip(left: f32, width: f32, content: Div) -> Div {
    div()
        .relative()
        .flex_1()
        .h_full()
        .overflow_hidden()
        .child(content.absolute().top_0().left(px(left)).w(px(width)))
}

/// Where strip column `i` starts, on whole pixels. Every row (the day
/// headers, the all-day lane, the hours) cuts its columns at these same
/// edges, so their lines meet: `period_px / n` is rarely a whole number, and
/// laid out once as flex children (each width rounded) and once at `i ×
/// col_w`, the header's lines stood one to two pixels off the grid's.
fn column_edge(col_w: f32, i: usize) -> f32 {
    (i as f32 * col_w).round()
}

fn column_left(days: &[Date], d: Date, col_w: f32) -> f32 {
    let i = days.iter().position(|&x| x == d).unwrap_or(0);
    column_edge(col_w, i)
}

fn column_width(days: &[Date], d: Date, col_w: f32) -> f32 {
    let i = days.iter().position(|&x| x == d).unwrap_or(0);
    column_edge(col_w, i + 1) - column_edge(col_w, i)
}

impl Ctx<'_> {
    fn edge(&self, i: usize) -> f32 {
        column_edge(self.col_w, i)
    }
}

fn day_header(c: &Ctx, i: usize, d: Date) -> Div {
    let today = d == c.view.today;
    let number = div()
        .px(px(6.0))
        .rounded(px(10.0))
        .when(today, |e| e.bg(c.p.today).text_color(gpui_kit::white()))
        .child(d.day().to_string());
    div()
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(c.edge(i)))
        .w(px(c.edge(i + 1) - c.edge(i)))
        .flex()
        .items_center()
        .justify_center()
        .gap_1()
        .border_l_1()
        .border_color(c.p.border)
        .text_size(px(13.0))
        .when(style::is_weekend(d), |e| e.bg(c.p.weekend))
        .child(
            div()
                .text_color(if today { c.p.today } else { c.p.muted })
                .child(d.strftime("%a").to_string()),
        )
        .child(number)
}

fn day_column(
    c: &Ctx,
    i: usize,
    d: Date,
    blocks: &[TimedBlock],
    ghosts: &[Ghost],
    cx: &mut Context<CalendarView>,
) -> Div {
    let bounds = c.view.column_bounds.clone();
    let (hour_px, line) = (c.hour_px, c.p.hour_line);
    let mut col = div()
        .debug_selector(|| format!("day-{d}"))
        .relative()
        // Where the column is on screen, for the time under a click; and
        // its hour lines, painted, not 23 elements to lay out per column
        // (a rendering benchmark, 2026-11-18).
        .child(
            canvas(
                move |b, _, _| {
                    bounds.borrow_mut().insert(d, b);
                },
                move |b, _, window, _| {
                    for hour in 1..24 {
                        window.paint_quad(fill(
                            Bounds {
                                origin: point(b.origin.x, b.origin.y + px(hour as f32 * hour_px)),
                                size: size(b.size.width, px(1.0)),
                            },
                            line,
                        ));
                    }
                },
            )
            .absolute()
            .size_full(),
        )
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, e: &MouseDownEvent, w, cx| v.grid_press(d, e, w, cx)),
        )
        .on_mouse_move(cx.listener(|v, _: &MouseMoveEvent, _, cx| v.event_hover(None, cx)))
        // Absolute at its edge, after `relative` above: positioned either
        // way for the blocks inside, which sit by fractions of its width.
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(c.edge(i)))
        .w(px(c.edge(i + 1) - c.edge(i)))
        .border_l_1()
        .border_color(c.p.border)
        .when(style::is_weekend(d), |e| e.bg(c.p.weekend));
    // Other people's time, under the user's own events.
    col = col.children(super::people::overlay_blocks(c.view, d, c.hour_px));
    let items = c.items;
    col = col.children(blocks.iter().map(|b| block(c, b, &items[b.item], cx)));
    col = col.children(
        ghosts
            .iter()
            .map(|g| super::create::ghost_block(c.view, g, c.hour_px, c.p)),
    );
    if let Some(b) = &c.view.box_drag {
        let (first, last) = if b.anchor.0 <= b.current.0 {
            (b.anchor.0, b.current.0)
        } else {
            (b.current.0, b.anchor.0)
        };
        if first <= d && d <= last {
            let per_min = c.hour_px / 60.0;
            let (low, high) = (b.anchor.1.min(b.current.1), b.anchor.1.max(b.current.1));
            col = col.child(
                div()
                    .absolute()
                    .top(px(low as f32 * per_min))
                    .h(px(((high - low) as f32 * per_min).max(1.0)))
                    .left_0()
                    .right_0()
                    .bg(c.p.selection)
                    .border_1()
                    .border_color(c.p.muted),
            );
        }
    }
    // The shown days other than today carry the same line, faint, so the
    // time now reads across the whole week.
    if d != c.view.today && c.view.period.contains(c.view.today) && c.view.period.contains(d) {
        let now = c.view.now.to_zoned(c.view.zone.clone());
        let minute = f32::from(now.hour()) * 60.0 + f32::from(now.minute());
        let mut faint = c.p.now;
        faint.a = 0.3;
        col = col.child(
            div()
                .absolute()
                .top(px(minute * c.hour_px / 60.0 - 0.5))
                .left_0()
                .right_0()
                .h(px(1.0))
                .bg(faint),
        );
    }
    if d == c.view.today {
        let now = c.view.now.to_zoned(c.view.zone.clone());
        let minute = f32::from(now.hour()) * 60.0 + f32::from(now.minute());
        let top = minute * c.hour_px / 60.0;
        col = col
            .child(
                div()
                    .absolute()
                    .top(px(top - 1.0))
                    .left_0()
                    .right_0()
                    .h(px(2.0))
                    .bg(c.p.now),
            )
            .child(
                div()
                    .absolute()
                    .top(px(top - 4.0))
                    .left(px(-4.0))
                    .size(px(8.0))
                    .rounded_full()
                    .bg(c.p.now),
            );
    }
    col
}

fn time_range(c: &Ctx, o: &Occurrence) -> String {
    match &o.time {
        EventTime::Timed { start, end, .. } => format!(
            "{}–{}",
            style::time(&start.to_zoned(c.view.zone.clone())),
            style::time(&end.to_zoned(c.view.zone.clone()))
        ),
        EventTime::AllDay { .. } => String::new(),
    }
}

/// The press, hover and selected look every event element shares.
fn selectable(e: Div, c: &Ctx, o: &Occurrence, cx: &mut Context<CalendarView>) -> (Div, bool) {
    let key = EventKey::of(o);
    let selected = c.view.selection.contains(o);
    let (press, hover) = (key.clone(), key);
    let selector = format!("event-{}", o.id);
    let e = e
        .debug_selector(move || selector)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, ev: &MouseDownEvent, w, cx| {
                v.event_press(press.clone(), ev, w, cx);
                v.start_event_drag(press.clone(), Grip::Move, ev);
                cx.stop_propagation();
            }),
        )
        // The empty grid around it clears this (`event_hover(.., false)`).
        .on_mouse_move(
            cx.listener(move |v, _: &MouseMoveEvent, _, cx| v.event_hover(Some(&hover), cx)),
        );
    (e, selected)
}

/// A grip along an edge of an event's block.
fn edge(o: &Occurrence, grip: Grip, cx: &mut Context<CalendarView>) -> Div {
    let key = EventKey::of(o);
    div()
        .absolute()
        .left_0()
        .right_0()
        .h(px(5.0))
        .cursor(CursorStyle::ResizeUpDown)
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |v, ev: &MouseDownEvent, w, cx| {
                v.event_press(key.clone(), ev, w, cx);
                v.start_event_drag(key.clone(), grip, ev);
                cx.stop_propagation();
            }),
        )
}

/// The fill of an event: its calendar's colour, solid when selected.
fn event_fill(accent: Hsla, selected: bool) -> Hsla {
    if selected {
        Hsla { a: 0.85, ..accent }
    } else {
        style::block_fill(accent)
    }
}

fn block(c: &Ctx, b: &TimedBlock, o: &Occurrence, cx: &mut Context<CalendarView>) -> Div {
    let px_per_min = c.hour_px / 60.0;
    let height = ((b.end - b.start) as f32 * px_per_min).max(style::MIN_BLOCK_PX) - 2.0;
    let accent = style::accent(&c.view.snapshot, c.p, o);
    let (outer, selected) = selectable(div(), c, o, cx);
    let text = if selected {
        c.p.background
    } else {
        c.p.foreground
    };
    let quiet = if selected { c.p.background } else { c.p.muted };
    let two_lines = height >= 2.0 * style::LINE_PX + 2.0;
    // A part of an event that goes on across midnight has square corners
    // where it is cut.
    let (top_r, bottom_r) = (
        if b.from_previous_day { 0.0 } else { 4.0 },
        if b.into_next_day { 0.0 } else { 4.0 },
    );
    outer
        .absolute()
        // A click on an event is the event's, never a new one; the wheel
        // still scrolls the grid under it.
        .block_mouse_except_scroll()
        .top(px(b.start as f32 * px_per_min + 1.0))
        .left(relative(b.placement.left))
        .w(relative(b.placement.width()))
        .h(px(height))
        .pr(px(2.0))
        .child(
            div()
                .size_full()
                .px_1()
                .overflow_hidden()
                .rounded_tl(px(top_r))
                .rounded_tr(px(top_r))
                .rounded_bl(px(bottom_r))
                .rounded_br(px(bottom_r))
                .border_l_2()
                .border_color(accent)
                .bg(event_fill(accent, selected))
                // Over another block: a solid fill and a shadow, so the
                // one underneath does not show through.
                .when(b.placement.depth > 0 && !selected, |e| {
                    e.bg(style::over(c.p.background, event_fill(accent, false)))
                        .shadow_sm()
                })
                .when(style::awaiting(o, selected), |e| {
                    // No fill, unless it lies over another block.
                    e.bg(if b.placement.depth > 0 {
                        c.p.background
                    } else {
                        gpui_kit::transparent_black()
                    })
                    .border_1()
                    .border_dashed()
                })
                .text_color(text)
                .line_height(px(style::LINE_PX))
                .when(o.status == EventStatus::Tentative, |e| e.opacity(0.65))
                .when(o.declined, |e| e.opacity(0.45).line_through())
                .when(two_lines, |e| {
                    e.child(div().font_weight(FontWeight::MEDIUM).child(style::title(o)))
                        .child(div().text_color(quiet).child(time_range(c, o)))
                })
                .when(!two_lines, |e| {
                    e.flex()
                        .gap_1()
                        .child(div().font_weight(FontWeight::MEDIUM).child(style::title(o)))
                        .child(div().text_color(quiet).child(time_range(c, o)))
                }),
        )
        // Its edges move its start and end; the body moves it.
        .when(height >= 12.0 && !b.from_previous_day, |e| {
            e.child(edge(o, Grip::Start, cx).top_0())
        })
        .when(height >= 12.0 && !b.into_next_day, |e| {
            e.child(edge(o, Grip::End, cx).bottom_0())
        })
}

fn lane_bar(c: &Ctx, b: &Bar, o: &Occurrence, cx: &mut Context<CalendarView>) -> Div {
    let accent = style::accent(&c.view.snapshot, c.p, o);
    let left = c.edge(b.first) + 2.0;
    let width = c.edge(b.end) - c.edge(b.first) - 4.0;
    let (outer, selected) = selectable(div(), c, o, cx);
    outer
        .absolute()
        .block_mouse_except_scroll()
        .top(px(2.0 + b.row as f32 * style::ROW_PX))
        .left(px(left))
        .w(px(width.max(4.0)))
        .h(px(style::ROW_PX - 2.0))
        .px_1()
        .overflow_hidden()
        .rounded(px(4.0))
        .bg(event_fill(accent, selected))
        .when(selected, |e| e.text_color(c.p.background))
        .border_l_2()
        .border_color(accent)
        .when(style::awaiting(o, selected), |e| {
            e.bg(gpui_kit::transparent_black())
                .border_1()
                .border_dashed()
        })
        .line_height(px(style::ROW_PX - 2.0))
        .when(o.status == EventStatus::Tentative, |e| e.opacity(0.65))
        .when(o.declined, |e| e.opacity(0.45).line_through())
        // A bar that began off screen keeps its title in view.
        .child(
            div()
                .pl(px(
                    (c.visible_left - left).clamp(0.0, (width - 48.0).max(0.0))
                ))
                .child(style::title(o)),
        )
}
