//! Paging by gesture: the time grid pans sideways and the month up and
//! down, following the fingers on the touchpad, and snap to a whole period
//! once the fingers stop.
//!
//! The view draws the period before, the period and the period after side
//! by side, shifted by [`Pan::offset`]. Whenever the pan reaches a
//! neighbour, [`Pan::scroll`] returns a step, the view moves its period by
//! it and the offset wraps, so a long swipe can travel any distance.
//!
//! Wayland reports no end of a touchpad scroll to GPUI, so the snap starts
//! after a short pause in the input ([`SNAP_AFTER`]). It lands on the
//! neighbour the pan was heading to when it got past [`COMMIT_FRACTION`]
//! of a period, else back on the period itself.

use std::time::{Duration, Instant};

use super::period::Period;

/// The pause in scrolling after which the pan snaps.
pub const SNAP_AFTER: Duration = Duration::from_millis(120);
/// How long the snap animation takes.
pub const SNAP_DURATION: Duration = Duration::from_millis(180);
/// How long the keys' slide takes (next or previous period, an arrow,
/// Today): a touch longer than a snap, which starts from a moving pan.
pub const SLIDE_DURATION: Duration = Duration::from_millis(240);
/// How far into the neighbour (as a fraction of a period) a pan must get
/// to land there.
pub const COMMIT_FRACTION: f32 = 0.15;

/// A pan along one axis; see the module docs. Pixels are the view's,
/// positive toward later periods.
#[derive(Debug, Clone, Default)]
pub struct Pan {
    offset: f32,
    /// The sign of the last movement: where the fingers were heading.
    heading: f32,
    last_input: Option<Instant>,
    snap: Option<Snap>,
}

#[derive(Debug, Clone, Copy)]
struct Snap {
    from: f32,
    to: f32,
    started: Instant,
    duration: Duration,
    /// A key's slide, not the end of a gesture.
    keyed: bool,
}

impl Pan {
    /// How far the view is shifted from its period, in
    /// `(-period_px, period_px)`.
    pub fn offset(&self) -> f32 {
        self.offset
    }

    /// Whether the pan still needs frames: a snap is pending or running.
    pub fn is_moving(&self) -> bool {
        self.snap.is_some() || self.last_input.is_some()
    }

    /// Whether fingers are panning or a pan is snapping: scrolling then
    /// keeps feeding the pan, sideways or not. A key's slide is not one, so
    /// the wheel scrolls the hours right after `J` as at any other time.
    pub fn is_gesture(&self) -> bool {
        self.last_input.is_some() || self.snap.is_some_and(|s| !s.keyed)
    }

    /// The fingers moved by `delta` pixels at `now`. Returns how many
    /// periods the view must step (the offset has already wrapped by them).
    /// A scroll during a snap takes the pan over from where it is.
    pub fn scroll(&mut self, delta: f32, period_px: f32, now: Instant) -> i32 {
        if period_px <= 0.0 || !delta.is_finite() {
            return 0;
        }
        self.snap = None;
        self.last_input = Some(now);
        if delta != 0.0 {
            self.heading = delta.signum();
        }
        self.offset += delta;
        let steps = (self.offset / period_px).trunc();
        self.offset -= steps * period_px;
        steps as i32
    }

    /// Advances the pan to `now`: starts the snap once the input has paused
    /// and moves it. Returns the step to take when a snap lands on a
    /// neighbour.
    pub fn tick(&mut self, period_px: f32, now: Instant) -> i32 {
        if self.snap.is_none()
            && let Some(last) = self.last_input
            && now.saturating_duration_since(last) >= SNAP_AFTER
        {
            self.last_input = None;
            if self.offset != 0.0 {
                self.snap = Some(Snap {
                    from: self.offset,
                    to: self.target(period_px),
                    started: now,
                    duration: SNAP_DURATION,
                    keyed: false,
                });
            }
        }
        let Some(snap) = self.snap else {
            return 0;
        };
        let t =
            now.saturating_duration_since(snap.started).as_secs_f32() / snap.duration.as_secs_f32();
        if t < 1.0 {
            self.offset = snap.from + (snap.to - snap.from) * ease_out(t);
            return 0;
        }
        self.snap = None;
        self.offset = 0.0;
        if snap.to > 0.0 {
            1
        } else if snap.to < 0.0 {
            -1
        } else {
            0
        }
    }

    /// Drops any pan in progress: the keyboard moved the view.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// The keyboard moved the view (its period already the new one): the
    /// old days start at `from` ([`slide_from`]) and slide out as the new
    /// ones slide in, landing on the period itself, never stepping it.
    pub fn slide(&mut self, from: f32, now: Instant) {
        *self = Self::default();
        if from != 0.0 && from.is_finite() {
            self.offset = from;
            self.snap = Some(Snap {
                from,
                to: 0.0,
                started: now,
                duration: SLIDE_DURATION,
                keyed: true,
            });
        }
    }

    /// Where a snap starting now lands, as an offset.
    fn target(&self, period_px: f32) -> f32 {
        let committed = self.offset.abs() >= COMMIT_FRACTION * period_px
            && self.offset.signum() == self.heading;
        if committed {
            self.offset.signum() * period_px
        } else {
            0.0
        }
    }
}

/// Where the slide from `old` to `new` starts, as an offset of the new
/// period's strip: the old days go out toward the side they lie on. While
/// they are still drawn beside the new ones (a period or a day away, in the
/// time grid's strip of the period before, it and the period after), by
/// exactly as far as they are, so the very days on screen move; from
/// farther (Today from another month, a date picked) by a whole period,
/// which shows the direction alone.
pub fn slide_from(old: &Period, new: &Period, period_px: f32) -> f32 {
    if old == new || period_px <= 0.0 {
        return 0.0;
    }
    if new.kind().is_time_grid() && old.kind() == new.kind() {
        let days = new.days().len().max(1);
        let strip: Vec<_> = [new.prev(), *new, new.next()]
            .iter()
            .flat_map(|q| q.days())
            .collect();
        if let Some(at) = strip.iter().position(|&d| d == old.start()) {
            return (at as f32 - days as f32) * period_px / days as f32;
        }
    }
    if new.start() > old.start() {
        -period_px
    } else {
        period_px
    }
}

/// Cubic ease-out on `0..=1`.
fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 700.0;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Ticks until the pan rests; returns the total step.
    fn settle(p: &mut Pan, mut now: Instant) -> i32 {
        let mut steps = 0;
        for _ in 0..100 {
            now += ms(16);
            steps += p.tick(W, now);
            if !p.is_moving() {
                return steps;
            }
        }
        panic!("the pan never came to rest");
    }

    #[test]
    fn a_slide_runs_from_where_it_starts_to_the_period_without_stepping() {
        let t0 = Instant::now();
        let mut p = Pan::default();
        p.slide(-W, t0);
        assert_eq!(p.offset(), -W, "the old days are on screen at first");
        assert!(p.is_moving());
        assert!(!p.is_gesture(), "the wheel still scrolls the hours");
        assert_eq!(p.tick(W, t0 + SLIDE_DURATION / 2), 0);
        assert!(p.offset() > -W && p.offset() < 0.0, "{}", p.offset());
        assert_eq!(settle(&mut p, t0), 0, "a slide never steps the period");
        assert_eq!(p.offset(), 0.0);
        p.slide(0.0, t0);
        assert!(!p.is_moving(), "nothing to slide");
    }

    #[test]
    fn a_slide_starts_as_far_as_the_old_days_lie() {
        use super::super::period::ViewKind;
        use jiff::civil::{Weekday, date};
        let week = Period::containing(ViewKind::Week, date(2026, 11, 18), Weekday::Monday);
        // A period on: the old week is the strip's first, a period left.
        assert_eq!(slide_from(&week, &week.next(), W), -W);
        assert_eq!(slide_from(&week, &week.prev(), W), W);
        // An arrow in three days moves a day: a third of the width.
        let three = Period::containing(ViewKind::days(3), date(2026, 11, 18), Weekday::Monday);
        let by_day = slide_from(&three, &three.nudge(true), W);
        assert!((by_day + W / 3.0).abs() < 0.01, "{by_day}");
        assert!((slide_from(&three, &three.nudge(false), W) - W / 3.0).abs() < 0.01);
        // From afar the direction alone: a whole period.
        assert_eq!(slide_from(&week, &week.shift(10), W), -W);
        assert_eq!(slide_from(&week, &week.shift(-10), W), W);
        // The month (no strip of days): a period by direction.
        let month = Period::containing(ViewKind::Month, date(2026, 11, 18), Weekday::Monday);
        assert_eq!(slide_from(&month, &month.next(), W), -W);
        assert_eq!(slide_from(&week, &week, W), 0.0, "staying is no slide");
    }

    #[test]
    fn a_short_pan_springs_back() {
        let t0 = Instant::now();
        let mut p = Pan::default();
        assert_eq!(p.scroll(50.0, W, t0), 0);
        assert_eq!(p.tick(W, t0 + ms(50)), 0, "no snap while scrolling");
        assert_eq!(p.offset(), 50.0);
        assert_eq!(settle(&mut p, t0), 0);
        assert_eq!(p.offset(), 0.0);
    }

    #[test]
    fn a_pan_past_the_threshold_lands_on_the_neighbour() {
        let t0 = Instant::now();
        let mut p = Pan::default();
        p.scroll(-200.0, W, t0);
        assert_eq!(settle(&mut p, t0), -1);
        assert_eq!(p.offset(), 0.0);
    }

    #[test]
    fn turning_back_cancels_the_page() {
        let t0 = Instant::now();
        let mut p = Pan::default();
        p.scroll(300.0, W, t0);
        p.scroll(-20.0, W, t0 + ms(10));
        assert_eq!(settle(&mut p, t0 + ms(10)), 0);
    }

    #[test]
    fn a_long_swipe_steps_as_it_goes() {
        let t0 = Instant::now();
        let mut p = Pan::default();
        assert_eq!(p.scroll(500.0, W, t0), 0);
        assert_eq!(p.scroll(500.0, W, t0 + ms(10)), 1);
        assert_eq!(p.offset(), 300.0);
        assert_eq!(p.scroll(1500.0, W, t0 + ms(20)), 2);
        assert_eq!(p.offset(), 400.0);
        assert_eq!(settle(&mut p, t0 + ms(20)), 1);
    }

    #[test]
    fn the_snap_eases_toward_its_target() {
        let t0 = Instant::now();
        let mut p = Pan::default();
        p.scroll(400.0, W, t0);
        let start = t0 + SNAP_AFTER;
        p.tick(W, start);
        p.tick(W, start + ms(90));
        assert!(p.offset() > 400.0 && p.offset() < W);
        assert_eq!(p.tick(W, start + SNAP_DURATION), 1);
        assert!(!p.is_moving());
    }

    #[test]
    fn scrolling_during_a_snap_takes_over() {
        let t0 = Instant::now();
        let mut p = Pan::default();
        p.scroll(400.0, W, t0);
        p.tick(W, t0 + SNAP_AFTER);
        p.tick(W, t0 + SNAP_AFTER + ms(60));
        let mid = p.offset();
        p.scroll(-10.0, W, t0 + SNAP_AFTER + ms(70));
        assert_eq!(p.offset(), mid - 10.0);
        assert_eq!(
            settle(&mut p, t0 + SNAP_AFTER + ms(70)),
            0,
            "now heading back"
        );
    }

    #[test]
    fn reset_and_bad_input_leave_it_at_rest() {
        let t0 = Instant::now();
        let mut p = Pan::default();
        p.scroll(300.0, W, t0);
        p.reset();
        assert!(!p.is_moving());
        assert_eq!(p.scroll(f32::NAN, W, t0), 0);
        assert_eq!(p.scroll(10.0, 0.0, t0), 0);
        assert_eq!(p.offset(), 0.0);
    }
}
