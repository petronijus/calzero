//! The time grid: 1–9 days or a week, hours down, days across, all-day
//! events in a lane above the hours.
//!
//! The period before and the period after are laid out beside the shown
//! one, in one strip that the pan shifts sideways (`calzero::view::pan`).

use calzero::event::{EventTime, Status as EventStatus};
use std::time::{Duration, Instant};

use calzero::view::density::{LANE_ROWS, Lane};
use calzero::view::grid::{
    Bar, TimedBlock, bars_first, bars_per_column, in_all_day_lane, lane_fit, nested_columns,
};
use calzero::view::motion::toward;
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
    let days: Vec<Date> = periods.iter().flat_map(|q| q.days()).collect();
    // On whole pixels, like the column edges (`column_edge`).
    let strip_left = (-(period_px + view.pan.offset())).round();
    let strip_w = column_edge(col_w, days.len());
    // Only the columns in sight are built: the period's, and while it pans
    // the neighbour's as far as it shows.
    let in_sight = |first: usize, end: usize| {
        strip_left + column_edge(col_w, end) > 0.0
            && strip_left + column_edge(col_w, first) < period_px
    };
    let seen: Vec<bool> = (0..days.len()).map(|i| in_sight(i, i + 1)).collect();
    view.column_bounds
        .borrow_mut()
        .retain(|d, _| days.iter().zip(&seen).any(|(day, s)| *s && day == d));
    let shown = view.drawn_items();
    let items: &[Occurrence] = &shown;
    let min_span = (style::MIN_BLOCK_PX / hour_px * 60.0).ceil() as i64;
    // An event that starts once a longer one's title can be read is drawn
    // over it, indented (as the old app does); sooner, they share the
    // width.
    let readable = ((style::LINE_PX + 4.0) / hour_px * 60.0).ceil() as i64;
    let seen_days: Vec<Date> = days
        .iter()
        .zip(&seen)
        .filter_map(|(d, s)| s.then_some(*d))
        .collect();
    let columns = nested_columns(
        items,
        &seen_days,
        &view.zone,
        min_span,
        readable,
        style::CASCADE_INDENT_PX / col_w.max(1.0),
    );
    let peek = view.lane_peek_shown(cx);
    if view.lane_peek_moves(cx) {
        window.request_animation_frame();
    }
    let lane_mode = if peek > 0.0 {
        Lane::Expanded
    } else {
        view.prefs.density.lane
    };
    // The lane is fitted per period, so a busy neighbour off screen never
    // changes how the shown days look; its height is the shown period's.
    let parts: Vec<LanePart> = periods
        .iter()
        .enumerate()
        .map(|(k, q)| lane_part(view, items, &q.days(), k * n, lane_mode))
        .collect();
    let lane_lines = parts[1].lines;
    // What the lane takes of the window: peeked into, it opens over the
    // hours, which stay where they are.
    let base_lines = if peek > 0.0 {
        let days = view.period.days();
        lane_part(view, items, &days, n, view.prefs.density.lane).lines
    } else {
        lane_lines
    };
    let collapsed = lane_mode == Lane::Collapsed;
    let view_collapsed = view.prefs.density.lane == Lane::Collapsed;
    let view_expanded = view.prefs.density.lane == Lane::Expanded;

    let gutter_px = view.gutter_px();
    let ghosts: Vec<Vec<Ghost>> = days.iter().map(|&d| view.ghosts_on(d, cx)).collect();
    let lane_ghosts: Vec<(Date, Vec<LaneGhost>)> = days
        .iter()
        .map(|&d| (d, view.lane_ghosts_on(d, cx)))
        .filter(|(_, g)| !g.is_empty())
        .collect();
    // A new all-day event shows on a line of its own below the bars.
    let ghost_line = usize::from(!lane_ghosts.is_empty());
    let height = |lines: usize| (lines + ghost_line).max(1) as f32 * style::ROW_PX + 4.0;
    let base_h = height(base_lines);
    let lane_h = base_h + (height(lane_lines) - base_h) * peek;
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
            div().relative().h_full().children(
                days.iter()
                    .enumerate()
                    .filter(|(i, _)| seen[*i])
                    .map(|(i, &d)| day_header(&c, i, d)),
            ),
        ));

    let pointer = cx.entity().downgrade();
    // Its rows are no mouse targets of one kind, so whether the mouse is
    // over the lane is asked of its bounds.
    let over = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let exited = pointer.clone();
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    let inside = bounds.contains(&e.position);
                    pointer.update(cx, |v, cx| v.lane_pointer(inside, cx)).ok();
                }
            });
            window.on_mouse_event(move |_: &MouseExitEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture {
                    exited.update(cx, |v, cx| v.lane_pointer(false, cx)).ok();
                }
            });
        },
    )
    .absolute()
    .inset_0();
    let lane = div()
        .absolute()
        .top(px(style::DAY_HEADER_PX))
        .left_0()
        .right_0()
        .overflow_hidden()
        .bg(p.background)
        .when(peek > 0.0, |e| {
            e.block_mouse_except_scroll()
                .shadow(style::raised_shadow(&p))
        })
        .child(over)
        .flex()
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
                .text_size(px(style::TEXT_HINT_PX))
                .text_color(p.muted)
                .cursor_pointer()
                .on_click(cx.listener(|v, _, _, cx| v.cycle_lane_by_mouse(cx)))
                .child(if collapsed { "all-day ▸" } else { "all-day" })
                // What "+N" opened closes again.
                .when(view_expanded && parts[1].shown_rows > LANE_ROWS, |e| {
                    e.child(
                        div()
                            .id("all-day-less")
                            .debug_selector(|| "all-day-less".to_owned())
                            .rounded(px(style::RADIUS_PX))
                            .hover(|e| e.text_color(p.foreground))
                            .on_click(cx.listener(|v, _, _, cx| {
                                cx.stop_propagation();
                                v.cap_lane(cx);
                            }))
                            .child("less ▴"),
                    )
                }),
        )
        .child(strip(
            strip_left,
            strip_w,
            div()
                .relative()
                .size_full()
                .children(
                    days.iter()
                        .enumerate()
                        .filter(|(i, _)| seen[*i])
                        .map(|(i, &d)| {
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
                        }),
                )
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
                        .rounded(px(style::RADIUS_PX))
                        .border_1()
                        .border_color(accent)
                        .bg(accent)
                        .text_color(style::ink(accent))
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
                        for b in part
                            .bars
                            .iter()
                            .filter(|b| b.row < part.shown_rows && in_sight(b.first, b.end))
                        {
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
                                .filter(|(i, n)| **n > 0 && seen[part.first_column + i])
                                .map(|(i, &n)| (part.first_column + i, n, part.shown_rows))
                        })
                        // Peeked into, the "+N" the mouse rests on stays
                        // under it, unseen: the click still opens the lane
                        // for good and reaches no bar.
                        .chain(
                            view.lane_peek
                                .at
                                .filter(|_| peek > 0.0)
                                .map(|(i, rows)| (i, 0, rows)),
                        )
                        .map(|(i, n, shown_rows)| {
                            let seen = n > 0;
                            let label = if !seen {
                                String::new()
                            } else if collapsed {
                                format!("{n} all-day")
                            } else {
                                format!("+{n}")
                            };
                            div()
                                .id(("all-day-more", i))
                                .debug_selector(move || {
                                    let kept = if seen { "" } else { "-kept" };
                                    format!("all-day-more-{i}{kept}")
                                })
                                // Its click shows more, never a new event.
                                .block_mouse_except_scroll()
                                .absolute()
                                .top(px(2.0 + shown_rows as f32 * style::ROW_PX))
                                // As wide as a bar: a click anywhere on the line is on it.
                                .left(px(column_edge(col_w, i) + 2.0))
                                .w(px(column_edge(col_w, i + 1) - column_edge(col_w, i) - 4.0))
                                .px_1()
                                .rounded(px(style::RADIUS_PX))
                                .when(seen, |e| e.hover(|e| e.bg(p.hover)))
                                .h(px(style::ROW_PX - 2.0))
                                .text_size(px(style::TEXT_SMALL_PX))
                                .text_color(p.muted)
                                .cursor_pointer()
                                .on_hover(cx.listener(move |v, over: &bool, _, cx| {
                                    if *over && seen {
                                        v.lane_more_over(i, shown_rows, cx)
                                    }
                                }))
                                .child(left_by_mouse(i, cx))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|v, _, _, _| v.lane_peek_wait_off()),
                                )
                                .on_click(cx.listener(move |v, _, _, cx| {
                                    if view_collapsed {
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
    let mut body = div()
        .id("time-grid")
        .debug_selector(|| "time-grid".to_owned())
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .track_scroll(&view.scroll)
        .child(
            div().flex().h(px(grid_h)).child(gutter).child(strip(
                strip_left,
                strip_w,
                div().relative().h(px(grid_h)).children(
                    days.iter()
                        .zip(&ghosts)
                        .enumerate()
                        .filter(|(i, _)| seen[*i])
                        .zip(&columns)
                        .map(|((i, (&d, ghosts)), col)| day_column(&c, i, d, col, ghosts, cx)),
                ),
            )),
        );

    // A wheel or fingers going sideways page the days and leave the hours.
    body.style().restrict_scroll_to_axis = Some(true);

    div()
        .flex_1()
        .flex()
        .flex_col()
        .min_h_0()
        .on_scroll(cx.listener(|v, e: &ScrollEvent, w, cx| v.on_scroll(e, w, cx)))
        .relative()
        .child(header)
        .child(div().flex_none().h(px(base_h)))
        .child(body)
        .child(lane)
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
    lane: Lane,
) -> LanePart {
    let (mut lane_bars, rows) = bars_first(
        items,
        days,
        &view.zone,
        |o| in_all_day_lane(&o.time),
        |o| view.is_away(o),
    );
    let (shown_rows, more, lines) = match lane {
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
        .rounded_full()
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
        .text_size(px(style::TEXT_HEADING_PX))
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
    let off_color = c.p.off_hours;
    let prefs = &c.view.prefs;
    let off = prefs.off_hours(d);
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
                    for (from, to) in off {
                        let y = |m: i64| px(m as f32 * hour_px / 60.0);
                        window.paint_quad(fill(
                            Bounds {
                                origin: point(b.origin.x, b.origin.y + y(from)),
                                size: size(b.size.width, y(to - from)),
                            },
                            off_color,
                        ));
                    }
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
        .when(!prefs.work_shown && style::is_weekend(d), |e| {
            e.bg(c.p.weekend)
        });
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
        let mut faint = c.p.today;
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
                    .bg(c.p.today),
            )
            .child(
                div()
                    .absolute()
                    .top(px(top - 4.0))
                    .left(px(-4.0))
                    .size(px(8.0))
                    .rounded_full()
                    .bg(c.p.today),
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

fn block(c: &Ctx, b: &TimedBlock, o: &Occurrence, cx: &mut Context<CalendarView>) -> Div {
    let px_per_min = c.hour_px / 60.0;
    let height = ((b.end - b.start) as f32 * px_per_min).max(style::MIN_BLOCK_PX) - 2.0;
    let accent = style::accent(&c.view.snapshot, c.p, o);
    let (outer, selected) = selectable(div(), c, o, cx);
    let look = style::look(c.p, accent, o, selected);
    let quiet = look.quiet;
    let two_lines = height >= 2.0 * style::LINE_PX + 2.0;
    // A part of an event that goes on across midnight has square corners
    // where it is cut.
    let (top_r, bottom_r) = (
        if b.from_previous_day {
            0.0
        } else {
            style::RADIUS_PX
        },
        if b.into_next_day {
            0.0
        } else {
            style::RADIUS_PX
        },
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
                .border_1()
                .border_color(look.edge)
                .bg(look.fill)
                // Over another block: a rim of the background and a shadow
                // part the two.
                .when(b.placement.depth > 0 && !selected, |e| {
                    e.border_color(c.p.background).shadow_sm()
                })
                .when(selected, |e| e.border_2().shadow_sm())
                .when(style::awaiting(o, selected), |e| {
                    e.border_color(look.edge).border_dashed()
                })
                .text_color(look.text)
                .line_height(px(style::LINE_PX))
                .when(o.status == EventStatus::Tentative, |e| e.opacity(0.65))
                .when(o.declined, |e| e.line_through())
                // One line of text, or as many as fit: one element for the
                // title and the time, as every block is laid out each frame.
                .when(!two_lines, |e| e.whitespace_nowrap())
                .child(block_text(c, o, two_lines, quiet)),
        )
        // Its edges move its start and end; the body moves it.
        .when(height >= 12.0 && !b.from_previous_day, |e| {
            e.child(edge(o, Grip::Start, cx).top_0())
        })
        .when(height >= 12.0 && !b.into_next_day, |e| {
            e.child(edge(o, Grip::End, cx).bottom_0())
        })
}

/// A block's title and, quieter, its time: under it or beside it.
fn block_text(c: &Ctx, o: &Occurrence, two_lines: bool, quiet: Hsla) -> StyledText {
    let mut text = style::title(o);
    let title = text.len();
    text.push_str(if two_lines { "\n" } else { "  " });
    text.push_str(&time_range(c, o));
    let end = text.len();
    StyledText::new(text).with_highlights([
        (
            0..title,
            HighlightStyle {
                font_weight: Some(FontWeight::MEDIUM),
                ..Default::default()
            },
        ),
        (
            title..end,
            HighlightStyle {
                color: Some(quiet),
                ..Default::default()
            },
        ),
    ])
}

fn lane_bar(c: &Ctx, b: &Bar, o: &Occurrence, cx: &mut Context<CalendarView>) -> Div {
    let accent = style::accent(&c.view.snapshot, c.p, o);
    let left = c.edge(b.first) + 2.0;
    let width = c.edge(b.end) - c.edge(b.first) - 4.0;
    let (outer, selected) = selectable(div(), c, o, cx);
    let look = style::look(c.p, accent, o, selected);
    outer
        .absolute()
        .block_mouse_except_scroll()
        .top(px(2.0 + b.row as f32 * style::ROW_PX))
        .left(px(left))
        .w(px(width.max(4.0)))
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
        .when(o.status == EventStatus::Tentative, |e| e.opacity(0.65))
        .when(o.declined, |e| e.line_through())
        // A bar that began off screen keeps its title in view.
        .child(
            div()
                .pl(px(
                    (c.visible_left - left).clamp(0.0, (width - 48.0).max(0.0))
                ))
                .child(if c.view.is_away(o) {
                    format!("🌴 {}", style::title(o))
                } else {
                    style::title(o)
                }),
        )
}

/// How long the mouse rests on "+N" before the lane opens, and away from
/// the lane before it folds: passing by does neither.
const PEEK_AFTER: Duration = Duration::from_millis(120);
const FOLD_AFTER: Duration = Duration::from_millis(220);

/// The all-day lane opened for a look, while the mouse is over it.
#[derive(Default)]
pub struct LanePeek {
    open: bool,
    /// Since when it opens or folds, and from how far.
    moved: Option<(Instant, f32)>,
    /// What the mouse has asked for and waits out: open or fold.
    asked: Option<(bool, Task<()>)>,
    /// The "+N" under the mouse: its column of the strip and its row.
    at: Option<(usize, usize)>,
}

/// Tells when the mouse goes off the "+N" this is in. GPUI's hover ends on
/// any move of a press too, which must not.
fn left_by_mouse(i: usize, cx: &mut Context<CalendarView>) -> impl IntoElement {
    let view = cx.weak_entity();
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            window.on_mouse_event(move |e: &MouseMoveEvent, phase, _, cx| {
                if phase == DispatchPhase::Capture
                    && e.pressed_button.is_none()
                    && !bounds.contains(&e.position)
                {
                    view.update(cx, |v, cx| v.lane_more_left(i, cx)).ok();
                }
            });
        },
    )
    .absolute()
    .inset_0()
}

impl CalendarView {
    /// How far the lane is open for a look, 0 to 1.
    fn lane_peek_shown(&self, cx: &App) -> f32 {
        let to = if self.lane_peek.open { 1.0 } else { 0.0 };
        match self.lane_peek.moved {
            Some((since, from)) if self.animates(cx) => {
                let elapsed = cx
                    .background_executor()
                    .now()
                    .saturating_duration_since(since);
                toward(from, to, elapsed).unwrap_or(to)
            }
            _ => to,
        }
    }

    fn lane_peek_moves(&self, cx: &App) -> bool {
        let to = if self.lane_peek.open { 1.0 } else { 0.0 };
        self.lane_peek_shown(cx) != to
    }

    /// The mouse came over the "+N" of column `i`, on row `row`. Never in a
    /// drag: what is dragged would go under the lane.
    fn lane_more_over(&mut self, i: usize, row: usize, cx: &mut Context<Self>) {
        if !self.lane_drags() {
            self.lane_peek.at = Some((i, row));
            self.lane_peek_ask(true, cx);
        }
    }

    /// The mouse is off the "+N" of column `i`.
    fn lane_more_left(&mut self, i: usize, cx: &mut Context<Self>) {
        if self.lane_peek.at.is_none_or(|(at, _)| at != i) {
            return;
        }
        if !self.lane_peek.open {
            self.lane_peek.asked = None;
        }
        self.lane_peek.at = None;
        cx.notify();
    }

    fn lane_drags(&self) -> bool {
        self.event_drag.is_some() || self.create_drag.is_some() || self.box_drag.is_some()
    }

    /// A press on "+N": it is a click, not a look.
    fn lane_peek_wait_off(&mut self) {
        if !self.lane_peek.open {
            self.lane_peek.asked = None;
        }
    }

    /// The mouse moved, over the lane or not.
    fn lane_pointer(&mut self, inside: bool, cx: &mut Context<Self>) {
        if !self.lane_peek.open {
            return;
        }
        if inside {
            self.lane_peek.asked = None;
        } else if self.lane_drags() {
            // Down into the hours with something in hand: they must show.
            self.lane_peek_end();
            cx.notify();
        } else {
            self.lane_peek_ask(false, cx);
        }
    }

    fn lane_peek_ask(&mut self, open: bool, cx: &mut Context<Self>) {
        let asked = self.lane_peek.asked.as_ref().map(|(o, _)| *o);
        if asked == Some(open) || self.lane_peek.open == open {
            return;
        }
        let wait = if open { PEEK_AFTER } else { FOLD_AFTER };
        let timer = cx.background_executor().timer(wait);
        let task = cx.spawn(async move |this, cx| {
            timer.await;
            this.update(cx, |v, cx| {
                if open && v.lane_drags() {
                    v.lane_peek_end();
                    return;
                }
                let from = v.lane_peek_shown(cx);
                v.lane_peek.open = open;
                v.lane_peek.moved = Some((cx.background_executor().now(), from));
                v.lane_peek.asked = None;
                cx.notify();
            })
            .ok();
        });
        self.lane_peek.asked = Some((open, task));
    }

    /// The look is over at once: the lane's own height changes.
    pub(super) fn lane_peek_end(&mut self) {
        self.lane_peek = LanePeek::default();
    }
}
