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

/// The pause in scrolling after which the pan snaps.
pub const SNAP_AFTER: Duration = Duration::from_millis(120);
/// How long the snap animation takes.
pub const SNAP_DURATION: Duration = Duration::from_millis(180);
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
                });
            }
        }
        let Some(snap) = self.snap else {
            return 0;
        };
        let t =
            now.saturating_duration_since(snap.started).as_secs_f32() / SNAP_DURATION.as_secs_f32();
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
