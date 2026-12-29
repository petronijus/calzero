//! Where each occurrence goes on screen, independent of pixels.
//!
//! The time grid (1–9 days, week) draws timed events as blocks in day
//! columns, positioned by wall-clock minute of the day, and puts all-day
//! events and timed events of 24 hours or more as bars into a lane above
//! the hours. The month draws one row per week: bars for everything that
//! covers more than one day (or a whole day), and a list per day of the
//! timed events that start and end on it.
//!
//! Wall-clock minutes: a block's top is the minute its start shows on the
//! clock in the view's zone. On the day summer time begins the skipped
//! hour stays empty; on the day it ends the repeated hour's events overlap
//! the hour they repeat, which the overlap layout then places side by side.
//! A block during which the clock went back (it crosses or ends in the
//! repeated hour) keeps its real length, which the clock understates.

use jiff::Timestamp;
use jiff::civil::Date;
use jiff::tz::TimeZone;

use super::occurrence::Occurrence;
use super::period::start_of_day;
use crate::event::{EventTime, day_bounds};
use crate::layout::{Placement, Span, cascade};

/// Minutes in the grid of one day.
pub const DAY_MINUTES: i64 = 24 * 60;

/// About how high an hour's label is around its line.
const HOUR_LABEL_PX: f32 = 14.0;

/// A timed event's block in one day column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimedBlock {
    /// Index into the occurrences the grid was built from.
    pub item: usize,
    /// Minute of the day the block starts, `0..=DAY_MINUTES`.
    pub start: i64,
    /// Minute it ends, `start..=DAY_MINUTES`.
    pub end: i64,
    pub placement: Placement,
    /// The event started on an earlier day.
    pub from_previous_day: bool,
    /// The event goes on past midnight.
    pub into_next_day: bool,
}

/// An all-day or multi-day event's bar across day columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Bar {
    pub item: usize,
    /// The first column it covers.
    pub first: usize,
    /// The column after the last it covers.
    pub end: usize,
    /// The row in the lane, 0 at the top.
    pub row: usize,
    /// The event started before the first column on screen.
    pub from_before: bool,
    /// The event goes on after the last column on screen.
    pub past_end: bool,
}

/// One week row of the month view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthWeek {
    pub bars: Vec<Bar>,
    /// Rows the bars take.
    pub bar_rows: usize,
    /// Per day of the week, the timed events that start and end on that
    /// day, by start.
    pub timed: Vec<Vec<usize>>,
}

/// How many hours apart their labels stand when an hour is `hour_px` high:
/// each its own while they fit under each other.
pub fn hour_label_every(hour_px: f32) -> usize {
    [1, 2, 3, 4, 6]
        .into_iter()
        .find(|&n| n as f32 * hour_px >= HOUR_LABEL_PX)
        .unwrap_or(12)
}

/// Whether the hour label at the top of hour `hour` (1–23) sits under the
/// bubble that shows the current time on the left of the grid, so it is
/// left out: the bubble (`bubble_px` high, centred on the now line) would
/// cover it.
pub fn hour_label_under_now(hour: usize, minute_of_day: f32, hour_px: f32, bubble_px: f32) -> bool {
    let label_y = hour as f32 * hour_px;
    let now_y = minute_of_day * hour_px / 60.0;
    (label_y - now_y).abs() < (bubble_px + HOUR_LABEL_PX) / 2.0
}

/// Whether the time grid shows `time` in the all-day lane: an all-day
/// event, or a timed one that lasts 24 hours or more.
pub fn in_all_day_lane(time: &EventTime) -> bool {
    match time {
        EventTime::AllDay { .. } => true,
        EventTime::Timed { start, end, .. } => end.duration_since(*start).as_secs() >= 24 * 3600,
    }
}

/// The timed blocks of every day column. `days` are the columns, `min_span`
/// is the shortest extent in minutes a block occupies (see
/// [`crate::layout::layout`]). Occurrences for the all-day lane are left
/// out.
pub fn day_columns(
    items: &[Occurrence],
    days: &[Date],
    zone: &TimeZone,
    min_span: i64,
) -> Vec<Vec<TimedBlock>> {
    nested_columns(items, days, zone, min_span, i64::MAX, 0.0)
}

/// [`day_columns`] with nesting ([`crate::layout::cascade`]): an event
/// starting `readable` minutes or more into a longer one is drawn over it,
/// `indent` (a fraction of the column) further right.
pub fn nested_columns(
    items: &[Occurrence],
    days: &[Date],
    zone: &TimeZone,
    min_span: i64,
    readable: i64,
    indent: f32,
) -> Vec<Vec<TimedBlock>> {
    days.iter()
        .map(|&day| {
            let (day_start, day_end) = (
                start_of_day(day, zone),
                start_of_day(day.tomorrow().unwrap_or(day), zone),
            );
            let mut blocks: Vec<TimedBlock> = items
                .iter()
                .enumerate()
                .filter(|(_, o)| !in_all_day_lane(&o.time))
                .filter_map(|(i, o)| {
                    let EventTime::Timed { start, end, .. } = o.time else {
                        return None;
                    };
                    let end = end.max(start);
                    let inside = start < day_end && (end > day_start || start >= day_start);
                    if !inside {
                        return None;
                    }
                    let seg_start = start.max(day_start);
                    let seg_end = end.min(day_end);
                    let top = if seg_start == day_start {
                        0
                    } else {
                        wall_minute(seg_start, zone)
                    };
                    let bottom = if seg_end == day_end {
                        DAY_MINUTES
                    } else {
                        wall_minute(seg_end, zone)
                    };
                    // The clock went back while the event ran (it crosses
                    // or ends in the repeated hour): the clock understates
                    // it, so it keeps its real length. Forward changes are
                    // left to the clock, which leaves the skipped hour
                    // empty.
                    let clock_went_back =
                        zone.to_offset(seg_end).seconds() < zone.to_offset(seg_start).seconds();
                    let bottom = if clock_went_back && seg_end != day_end {
                        let real = seg_end.duration_since(seg_start).as_secs() / 60;
                        (top + real).min(DAY_MINUTES)
                    } else {
                        bottom
                    };
                    Some(TimedBlock {
                        item: i,
                        start: top,
                        end: bottom,
                        placement: Placement {
                            left: 0.0,
                            right: 1.0,
                            lane: 0,
                            span_lanes: 1,
                            lanes: 1,
                            depth: 0,
                        },
                        from_previous_day: start < day_start,
                        into_next_day: end > day_end,
                    })
                })
                .collect();
            let spans: Vec<Span> = blocks.iter().map(|b| Span::new(b.start, b.end)).collect();
            for (b, p) in blocks
                .iter_mut()
                .zip(cascade(&spans, min_span, readable, indent))
            {
                b.placement = p;
            }
            // Deeper blocks are drawn later, over the ones they sit on.
            blocks.sort_by_key(|b| b.placement.depth);
            blocks
        })
        .collect()
}

/// The bars of the occurrences `include` accepts across the columns
/// `days` (in order; hidden days may leave gaps), each in the topmost row
/// free for its whole width (earlier first, longer first on the same
/// start). A bar covers the columns of the days it covers; one that falls
/// on hidden days only is left out. Returns the bars and the rows they
/// take.
pub fn bars(
    items: &[Occurrence],
    days: &[Date],
    zone: &TimeZone,
    include: impl Fn(&Occurrence) -> bool,
) -> (Vec<Bar>, usize) {
    bars_first(items, days, zone, include, |_| false)
}

/// [`bars`], those `first` says in the rows at the top.
pub fn bars_first(
    items: &[Occurrence],
    days: &[Date],
    zone: &TimeZone,
    include: impl Fn(&Occurrence) -> bool,
    first: impl Fn(&Occurrence) -> bool,
) -> (Vec<Bar>, usize) {
    let covering = items
        .iter()
        .enumerate()
        .filter(|(_, o)| include(o))
        .map(|(i, o)| {
            let (first, end) = covered_days(&o.time, zone);
            (i, first, end)
        })
        .collect();
    bars_of(covering, days, |i| first(&items[i]))
}

/// Bars over `days` for the events with the days they cover (first
/// inclusive, end exclusive).
fn bars_of(
    covering: Vec<(usize, Date, Date)>,
    days: &[Date],
    top: impl Fn(usize) -> bool,
) -> (Vec<Bar>, usize) {
    let (Some(&first_day), Some(&last_day)) = (days.first(), days.last()) else {
        return (Vec::new(), 0);
    };
    let mut out: Vec<Bar> = covering
        .into_iter()
        .filter_map(|(i, first, end)| {
            let first_col = days.partition_point(|d| *d < first);
            let end_col = days.partition_point(|d| *d < end);
            if first_col >= end_col {
                return None;
            }
            Some(Bar {
                item: i,
                first: first_col,
                end: end_col,
                row: 0,
                from_before: first < first_day,
                past_end: end > last_day.tomorrow().unwrap_or(last_day),
            })
        })
        .collect();
    out.sort_by_key(|b| (!top(b.item), b.first, std::cmp::Reverse(b.end), b.item));
    // The bars' columns in each row so far.
    let mut rows: Vec<Vec<(usize, usize)>> = Vec::new();
    for b in &mut out {
        let free = |row: &Vec<(usize, usize)>| {
            row.iter()
                .all(|(first, end)| b.end <= *first || *end <= b.first)
        };
        let r = rows.iter().position(free).unwrap_or(rows.len());
        if r == rows.len() {
            rows.push(Vec::new());
        }
        b.row = r;
        rows[r].push((b.first, b.end));
    }
    (out, rows.len())
}

/// One week row of the month view; `week` is its seven days.
pub fn month_week(items: &[Occurrence], week: &[Date], zone: &TimeZone) -> MonthWeek {
    let mut timed: Vec<Vec<usize>> = vec![Vec::new(); week.len()];
    let (Some(&first_day), Some(&last_day)) = (week.first(), week.last()) else {
        return MonthWeek {
            bars: Vec::new(),
            bar_rows: 0,
            timed,
        };
    };
    // The week's own events by instants first: a month's others need no
    // wall clock.
    let (from, to) = (
        start_of_day(first_day, zone),
        start_of_day(last_day.tomorrow().unwrap_or(last_day), zone),
    );
    let mut covering = Vec::new();
    for (i, o) in items.iter().enumerate() {
        let near = match &o.time {
            EventTime::Timed { start, end, .. } => *start < to && *end.max(start) >= from,
            EventTime::AllDay { start, end } => {
                *start <= last_day && (*end > first_day || *start >= first_day)
            }
        };
        if !near {
            continue;
        }
        let (first, end) = covered_days(&o.time, zone);
        let single = matches!(o.time, EventTime::Timed { .. }) && (end - first).get_days() <= 1;
        if !single {
            covering.push((i, first, end));
        } else if let Some(col) = week.iter().position(|&d| d == first) {
            timed[col].push(i);
        }
    }
    for day in &mut timed {
        day.sort_by_key(|&i| (items[i].start(zone), i));
    }
    let (bars, bar_rows) = bars_of(covering, week, |_| false);
    MonthWeek {
        bars,
        bar_rows,
        timed,
    }
}

/// What one week row of the month shows when each day cell holds `lines`
/// lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MonthFit {
    /// Bar rows drawn; bars in lower rows are counted in `more`.
    pub bar_rows: usize,
    /// Per day, how many of its timed events are listed (the first ones).
    pub timed_shown: Vec<usize>,
    /// Per day, how many events the "+N more" line stands for (0: no line).
    pub more: Vec<usize>,
}

/// Fits a week row into cells of `lines` lines: bars first, then each
/// day's timed events, and when a day does not fit, its last line says
/// how many events are left out.
pub fn month_fit(week: &MonthWeek, lines: usize) -> MonthFit {
    let days = week.timed.len();
    // Bar rows each day needs: one past the lowest bar covering it.
    let rows_needed: Vec<usize> = (0..days)
        .map(|d| {
            week.bars
                .iter()
                .filter(|b| b.first <= d && d < b.end)
                .map(|b| b.row + 1)
                .max()
                .unwrap_or(0)
        })
        .collect();
    let overflows = (0..days).any(|d| rows_needed[d] + week.timed[d].len() > lines);
    let bar_rows = if overflows {
        week.bar_rows.min(lines.saturating_sub(1))
    } else {
        week.bar_rows.min(lines)
    };
    let mut timed_shown = Vec::with_capacity(days);
    let mut more = Vec::with_capacity(days);
    for d in 0..days {
        let hidden_bars = week
            .bars
            .iter()
            .filter(|b| b.first <= d && d < b.end && b.row >= bar_rows)
            .count();
        // Timed events start below the bar rows in every cell of the row.
        let free = lines.saturating_sub(bar_rows);
        let timed = week.timed[d].len();
        if hidden_bars == 0 && timed <= free {
            timed_shown.push(timed);
            more.push(0);
        } else {
            let shown = timed.min(free.saturating_sub(1));
            timed_shown.push(shown);
            more.push(timed - shown + hidden_bars);
        }
    }
    MonthFit {
        bar_rows,
        timed_shown,
        more,
    }
}

/// The all-day lane of the time grid capped at `lines` lines: like a
/// month row without timed events, so the last line says "+N" for the
/// bars below it, per column.
pub fn lane_fit(bars: &[Bar], bar_rows: usize, columns: usize, lines: usize) -> MonthFit {
    month_fit(
        &MonthWeek {
            bars: bars.to_vec(),
            bar_rows,
            timed: vec![Vec::new(); columns],
        },
        lines,
    )
}

/// How many bars cover each of `columns` columns (the collapsed lane's
/// counts).
pub fn bars_per_column(bars: &[Bar], columns: usize) -> Vec<usize> {
    (0..columns)
        .map(|c| bars.iter().filter(|b| b.first <= c && c < b.end).count())
        .collect()
}

/// The civil days an occurrence covers in `zone`: first inclusive, end
/// exclusive, at least one day.
pub fn covered_days(time: &EventTime, zone: &TimeZone) -> (Date, Date) {
    let (first, end) = match time {
        EventTime::AllDay { start, end } => (*start, *end),
        EventTime::Timed { start, end, .. } => day_bounds(*start, (*end).max(*start), zone),
    };
    let min_end = first.tomorrow().unwrap_or(first);
    (first, end.max(min_end))
}

/// The minute of the day `t` shows on the clock in `zone`.
fn wall_minute(t: Timestamp, zone: &TimeZone) -> i64 {
    let z = t.to_zoned(zone.clone());
    i64::from(z.hour()) * 60 + i64::from(z.minute())
}

#[cfg(test)]
mod tests {
    #[test]
    fn hour_labels_thin_out_before_they_touch() {
        assert_eq!(super::hour_label_every(80.0), 1);
        assert_eq!(super::hour_label_every(14.0), 1);
        assert_eq!(super::hour_label_every(13.0), 2);
        assert_eq!(super::hour_label_every(6.0), 3);
        assert_eq!(super::hour_label_every(0.0), 12);
    }

    #[test]
    fn the_hour_label_under_the_now_bubble_is_left_out() {
        // 48 px an hour, bubble 16 px: labels within 15 px of the line go.
        let hide = |h, minute| super::hour_label_under_now(h, minute, 48.0, 16.0);
        assert!(hide(10, 10.0 * 60.0), "exactly on the hour");
        assert!(hide(10, 10.0 * 60.0 + 10.0), "8 px below the label");
        assert!(!hide(10, 10.0 * 60.0 + 30.0), "24 px away");
        assert!(hide(11, 10.0 * 60.0 + 55.0), "the next hour, 4 px away");
        assert!(!hide(9, 10.0 * 60.0 + 30.0));
    }

    use super::*;
    use crate::event::Status;
    use crate::store::CalendarKey;
    use jiff::civil::date;

    fn prague() -> TimeZone {
        TimeZone::get("Europe/Prague").unwrap()
    }

    fn timed(id: &str, start: &str, end: &str) -> Occurrence {
        occ(
            id,
            EventTime::Timed {
                start: start.parse().unwrap(),
                end: end.parse().unwrap(),
                start_zone: None,
                end_zone: None,
            },
        )
    }

    fn all_day(id: &str, start: Date, end: Date) -> Occurrence {
        occ(id, EventTime::AllDay { start, end })
    }

    fn occ(id: &str, time: EventTime) -> Occurrence {
        Occurrence {
            cal: CalendarKey::for_test(1),
            id: id.into(),
            master_id: None,
            original_start: None,
            status: Status::Confirmed,
            summary: Some(id.into()),
            time,
            ical_uid: None,
            copies: Vec::new(),
            unexpanded_series: false,
            declined: false,
            unanswered: false,
            etag: None,
            edit: Default::default(),
            color_id: None,
        }
    }

    fn week_of_16th() -> Vec<Date> {
        (16..23).map(|d| date(2026, 11, d)).collect()
    }

    #[test]
    fn blocks_sit_at_their_wall_clock_minutes() {
        let items = [timed(
            "a",
            "2026-11-17T09:30:00+01:00",
            "2026-11-17T10:15:00+01:00",
        )];
        let cols = day_columns(&items, &week_of_16th(), &prague(), 15);
        assert!(cols[0].is_empty());
        let b = cols[1][0];
        assert_eq!((b.item, b.start, b.end), (0, 9 * 60 + 30, 10 * 60 + 15));
        assert!(!b.from_previous_day && !b.into_next_day);
        assert_eq!(b.placement.width(), 1.0);
    }

    #[test]
    fn an_event_across_midnight_is_split_into_both_days() {
        let items = [timed(
            "late",
            "2026-11-17T22:00:00+01:00",
            "2026-11-18T02:00:00+01:00",
        )];
        let cols = day_columns(&items, &week_of_16th(), &prague(), 15);
        let (a, b) = (cols[1][0], cols[2][0]);
        assert_eq!((a.start, a.end), (22 * 60, DAY_MINUTES));
        assert!(a.into_next_day && !a.from_previous_day);
        assert_eq!((b.start, b.end), (0, 2 * 60));
        assert!(b.from_previous_day && !b.into_next_day);
    }

    #[test]
    fn an_event_ending_at_midnight_stays_in_its_day() {
        let items = [timed(
            "eve",
            "2026-11-17T23:00:00+01:00",
            "2026-11-18T00:00:00+01:00",
        )];
        let cols = day_columns(&items, &week_of_16th(), &prague(), 15);
        assert_eq!(cols[1].len(), 1);
        assert!(!cols[1][0].into_next_day);
        assert!(cols[2].is_empty());
    }

    #[test]
    fn a_zero_length_event_at_midnight_shows_at_the_top_of_its_day() {
        let items = [timed(
            "ping",
            "2026-11-18T00:00:00+01:00",
            "2026-11-18T00:00:00+01:00",
        )];
        let cols = day_columns(&items, &week_of_16th(), &prague(), 15);
        assert!(cols[1].is_empty());
        assert_eq!((cols[2][0].start, cols[2][0].end), (0, 0));
    }

    #[test]
    fn overlapping_blocks_share_the_column() {
        let items = [
            timed(
                "a",
                "2026-11-17T09:00:00+01:00",
                "2026-11-17T10:00:00+01:00",
            ),
            timed(
                "b",
                "2026-11-17T09:30:00+01:00",
                "2026-11-17T10:30:00+01:00",
            ),
        ];
        let cols = day_columns(&items, &week_of_16th(), &prague(), 15);
        let lanes: Vec<usize> = cols[1].iter().map(|b| b.placement.lane).collect();
        assert_eq!(lanes, [0, 1]);
        assert_eq!(cols[1][0].placement.right, 0.5);
    }

    #[test]
    fn the_day_summer_time_ends_maps_by_wall_clock() {
        // 2026-10-25: 03:00 CEST becomes 02:00 CET.
        let day = [date(2026, 10, 25)];
        let items = [
            timed("first-2am", "2026-10-25T00:30:00Z", "2026-10-25T01:00:00Z"),
            timed("second-2am", "2026-10-25T01:30:00Z", "2026-10-25T02:00:00Z"),
            timed("evening", "2026-10-25T19:00:00Z", "2026-10-25T20:00:00Z"),
        ];
        let col = &day_columns(&items, &day, &prague(), 15)[0];
        let at: Vec<(i64, i64)> = col.iter().map(|b| (b.start, b.end)).collect();
        // 02:30–03:00 CEST, then 02:30–03:00 CET: the same minutes.
        assert_eq!(at, [(150, 180), (150, 180), (20 * 60, 21 * 60)]);
        // Side by side, not on top of each other.
        assert_ne!(col[0].placement.lane, col[1].placement.lane);
    }

    #[test]
    fn events_across_the_repeated_hour_keep_their_real_length() {
        let day = [date(2026, 10, 25)];
        let items = [
            // 02:00 CEST to 02:00 CET: an hour, the same minute on the clock.
            timed("hour", "2026-10-25T00:00:00Z", "2026-10-25T01:00:00Z"),
            // 01:30 CEST to 02:30 CET: two hours, one on the clock.
            timed("across", "2026-10-24T23:30:00Z", "2026-10-25T01:30:00Z"),
        ];
        let col = &day_columns(&items, &day, &prague(), 15)[0];
        let at: Vec<(usize, i64, i64)> = col.iter().map(|b| (b.item, b.start, b.end)).collect();
        assert!(at.contains(&(0, 120, 180)), "{at:?}");
        assert!(at.contains(&(1, 90, 210)), "{at:?}");
    }

    #[test]
    fn the_day_summer_time_begins_leaves_the_skipped_hour_empty() {
        // 2027-03-28: 02:00 CET becomes 03:00 CEST.
        let day = [date(2027, 3, 28)];
        let items = [timed(
            "across",
            "2027-03-28T00:30:00Z", // 01:30 CET
            "2027-03-28T01:30:00Z", // 03:30 CEST
        )];
        let b = day_columns(&items, &day, &prague(), 15)[0][0];
        assert_eq!((b.start, b.end), (90, 210));
    }

    #[test]
    fn long_timed_events_go_to_the_all_day_lane() {
        let long = timed(
            "conf",
            "2026-11-17T09:00:00+01:00",
            "2026-11-18T09:00:00+01:00",
        );
        let short = timed(
            "night",
            "2026-11-17T20:00:00+01:00",
            "2026-11-18T08:00:00+01:00",
        );
        assert!(in_all_day_lane(&long.time));
        assert!(!in_all_day_lane(&short.time));
        let cols = day_columns(&[long], &week_of_16th(), &prague(), 15);
        assert!(cols.iter().all(Vec::is_empty));
    }

    #[test]
    fn bars_take_the_first_free_row() {
        let items = [
            all_day("a", date(2026, 11, 16), date(2026, 11, 18)), // Mon–Tue
            all_day("b", date(2026, 11, 17), date(2026, 11, 20)), // Tue–Thu
            all_day("c", date(2026, 11, 18), date(2026, 11, 19)), // Wed
            all_day("d", date(2026, 11, 20), date(2026, 11, 21)), // Fri
        ];
        let (bars, rows) = bars(&items, &week_of_16th(), &prague(), |o| {
            in_all_day_lane(&o.time)
        });
        let at: Vec<(usize, usize, usize, usize)> = bars
            .iter()
            .map(|b| (b.item, b.first, b.end, b.row))
            .collect();
        assert_eq!(at, [(0, 0, 2, 0), (1, 1, 4, 1), (2, 2, 3, 0), (3, 4, 5, 0)]);
        assert_eq!(rows, 2);
    }

    #[test]
    fn bars_are_clipped_to_the_days_on_screen() {
        let items = [
            all_day("long", date(2026, 11, 10), date(2026, 11, 30)),
            all_day("before", date(2026, 11, 1), date(2026, 11, 16)),
        ];
        let (bars, rows) = bars(&items, &week_of_16th(), &prague(), |_| true);
        assert_eq!(
            bars.len(),
            1,
            "an event ending as the week starts is not on it"
        );
        let b = bars[0];
        assert_eq!((b.first, b.end), (0, 7));
        assert!(b.from_before && b.past_end);
        assert_eq!(rows, 1);
    }

    #[test]
    fn a_bar_ending_with_the_last_column_does_not_go_past_it() {
        let items = [all_day("sun", date(2026, 11, 22), date(2026, 11, 23))];
        let (bars, _) = bars(&items, &week_of_16th(), &prague(), |_| true);
        assert_eq!((bars[0].first, bars[0].end), (6, 7));
        assert!(!bars[0].past_end && !bars[0].from_before);
    }

    #[test]
    fn bars_skip_hidden_days() {
        // Monday to Friday; the weekend is hidden.
        let days: Vec<Date> = (16..21).map(|d| date(2026, 11, d)).collect();
        let items = [
            all_day("fri-sun", date(2026, 11, 20), date(2026, 11, 23)),
            all_day("sat", date(2026, 11, 21), date(2026, 11, 22)),
            all_day("thu-mon", date(2026, 11, 19), date(2026, 11, 24)),
        ];
        let (bars, _) = bars(&items, &days, &prague(), |_| true);
        let at: Vec<(usize, usize, usize)> =
            bars.iter().map(|b| (b.item, b.first, b.end)).collect();
        assert_eq!(at, [(2, 3, 5), (0, 4, 5)]);
        assert!(bars[1].past_end);
    }

    #[test]
    fn the_month_lists_single_day_timed_events_and_bars_the_rest() {
        let items = [
            timed(
                "b-late",
                "2026-11-17T15:00:00+01:00",
                "2026-11-17T16:00:00+01:00",
            ),
            timed(
                "a-early",
                "2026-11-17T08:00:00+01:00",
                "2026-11-17T09:00:00+01:00",
            ),
            timed(
                "night",
                "2026-11-18T22:00:00+01:00",
                "2026-11-19T02:00:00+01:00",
            ),
            all_day("holiday", date(2026, 11, 17), date(2026, 11, 18)),
        ];
        let w = month_week(&items, &week_of_16th(), &prague());
        assert_eq!(w.timed[1], [1, 0], "by start within the day");
        let barred: Vec<usize> = w.bars.iter().map(|b| b.item).collect();
        assert_eq!(barred, [3, 2]);
        assert_eq!(w.bar_rows, 1);
        assert!(w.timed[2].is_empty());
    }

    fn bar(first: usize, end: usize, row: usize) -> Bar {
        Bar {
            item: 0,
            first,
            end,
            row,
            from_before: false,
            past_end: false,
        }
    }

    fn week_with(bars: Vec<Bar>, timed: [usize; 7]) -> MonthWeek {
        let bar_rows = bars.iter().map(|b| b.row + 1).max().unwrap_or(0);
        MonthWeek {
            bars,
            bar_rows,
            timed: timed.iter().map(|&n| (0..n).collect()).collect(),
        }
    }

    #[test]
    fn the_capped_lane_says_how_many_bars_it_leaves_out() {
        let bars = [bar(0, 7, 0), bar(0, 2, 1), bar(1, 3, 2), bar(1, 2, 3)];
        let fit = lane_fit(&bars, 4, 7, 3);
        assert_eq!(fit.bar_rows, 2);
        assert_eq!(&fit.more[..4], [0, 2, 1, 0]);
        let all = lane_fit(&bars, 4, 7, 4);
        assert_eq!((all.bar_rows, all.more.iter().sum::<usize>()), (4, 0));
        assert_eq!(bars_per_column(&bars, 7), [2, 4, 2, 1, 1, 1, 1]);
    }

    #[test]
    fn a_week_that_fits_shows_everything() {
        let w = week_with(vec![bar(0, 3, 0)], [2, 0, 0, 0, 0, 0, 3]);
        let fit = month_fit(&w, 4);
        assert_eq!(fit.bar_rows, 1);
        assert_eq!(fit.timed_shown, [2, 0, 0, 0, 0, 0, 3]);
        assert_eq!(fit.more, [0; 7]);
    }

    #[test]
    fn a_full_day_keeps_its_last_line_for_the_rest() {
        let w = week_with(vec![], [6, 1, 0, 0, 0, 0, 0]);
        let fit = month_fit(&w, 4);
        assert_eq!(fit.timed_shown[0], 3);
        assert_eq!(fit.more[0], 3);
        assert_eq!((fit.timed_shown[1], fit.more[1]), (1, 0));
    }

    #[test]
    fn bars_below_the_last_line_are_counted_where_they_lie() {
        // Three bar rows; Monday also has two timed events.
        let w = week_with(
            vec![bar(0, 7, 0), bar(0, 2, 1), bar(1, 3, 2)],
            [2, 0, 0, 0, 0, 0, 0],
        );
        let fit = month_fit(&w, 3);
        assert_eq!(fit.bar_rows, 2, "the last line says +N");
        assert_eq!((fit.timed_shown[0], fit.more[0]), (0, 2));
        assert_eq!((fit.timed_shown[1], fit.more[1]), (0, 1), "the hidden bar");
        assert_eq!((fit.timed_shown[2], fit.more[2]), (0, 1));
        assert_eq!(fit.more[3], 0);
    }

    #[test]
    fn no_lines_hides_everything_but_counts_it() {
        let w = week_with(vec![bar(0, 1, 0)], [1, 0, 0, 0, 0, 0, 0]);
        let fit = month_fit(&w, 0);
        assert_eq!(fit.bar_rows, 0);
        assert_eq!(fit.more[0], 2);
    }

    #[test]
    fn covered_days_of_a_zero_length_event_is_its_day() {
        let t = timed(
            "x",
            "2026-11-17T10:00:00+01:00",
            "2026-11-17T10:00:00+01:00",
        )
        .time;
        assert_eq!(
            covered_days(&t, &prague()),
            (date(2026, 11, 17), date(2026, 11, 18))
        );
        let bad = all_day("y", date(2026, 11, 17), date(2026, 11, 17)).time;
        assert_eq!(
            covered_days(&bad, &prague()),
            (date(2026, 11, 17), date(2026, 11, 18))
        );
    }
}
