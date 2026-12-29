//! Scrolling that glides: a mouse wheel's notch (or an arrow key) asks for
//! a jump of many pixels at once, and [`Glide`] hands them out over the
//! next frames, quick at first and slowing down. Notches that follow each
//! other add up into one motion. [`Notches`] counts whole notches of a
//! wheel that reports parts of one.

use std::time::{Duration, Instant};

/// The time in which the rest of the way shrinks to about a third: a notch
/// is all but done in three of them.
const TAU: Duration = Duration::from_millis(50);
/// The longest step a frame takes: after a hitch the motion goes on from
/// where it was instead of jumping.
const LONGEST_FRAME: Duration = Duration::from_millis(40);

/// Pixels still to scroll; see the module docs.
#[derive(Debug, Clone, Copy, Default)]
pub struct Glide {
    left: f32,
    last: Option<Instant>,
}

impl Glide {
    pub fn is_moving(&self) -> bool {
        self.last.is_some()
    }

    /// Asks for `delta` more pixels. Turning back drops what was left the
    /// other way, so the answer is immediate.
    pub fn push(&mut self, delta: f32, now: Instant) {
        if delta == 0.0 || !delta.is_finite() {
            return;
        }
        if self.left * delta < 0.0 {
            self.left = 0.0;
        }
        self.left += delta;
        self.last.get_or_insert(now);
    }

    /// The pixels to scroll by at `now`, in whole multiples of `grain` (a
    /// device pixel, so text stays sharp) but for the last step, which
    /// takes the rest.
    pub fn step(&mut self, grain: f32, now: Instant) -> f32 {
        let Some(last) = self.last else {
            return 0.0;
        };
        let dt = now.saturating_duration_since(last).min(LONGEST_FRAME);
        let part = 1.0 - (-dt.as_secs_f32() / TAU.as_secs_f32()).exp();
        let by = (self.left * part / grain).round() * grain;
        if by == 0.0 {
            // Under a pixel this frame: the time adds up until it is one,
            // or the rest is taken when there is hardly any.
            if self.left.abs() <= 2.0 * grain {
                return self.finish();
            }
            return 0.0;
        }
        self.left -= by;
        self.last = Some(now);
        if self.left.abs() < grain {
            return by + self.finish();
        }
        by
    }

    /// Stops where it is.
    pub fn stop(&mut self) {
        *self = Self::default();
    }

    fn finish(&mut self) -> f32 {
        std::mem::take(self).left
    }
}

/// The lines GPUI reports for one notch of a wheel.
pub const NOTCH_LINES: f32 = 3.0;
/// A pause after which parts of a notch no longer count together.
const FORGET_AFTER: Duration = Duration::from_millis(600);

/// Whole notches out of a wheel's lines.
#[derive(Debug, Clone, Copy, Default)]
pub struct Notches {
    lines: f32,
    last: Option<Instant>,
}

impl Notches {
    /// Adds `lines`; returns the notches now complete, with their sign.
    pub fn add(&mut self, lines: f32, now: Instant) -> i32 {
        if !lines.is_finite() {
            return 0;
        }
        let stale = self
            .last
            .is_none_or(|l| now.saturating_duration_since(l) > FORGET_AFTER);
        if stale || self.lines * lines < 0.0 {
            self.lines = 0.0;
        }
        self.last = Some(now);
        self.lines += lines;
        // A little slack: eight eighths may sum to just under one.
        let whole = (self.lines / NOTCH_LINES + 0.001 * lines.signum()).trunc();
        self.lines -= whole * NOTCH_LINES;
        whole as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    /// Steps every `frame` until it rests; the total and the steps.
    fn run(g: &mut Glide, mut now: Instant, frame: u64) -> (f32, Vec<f32>) {
        let mut steps = Vec::new();
        for _ in 0..200 {
            now += ms(frame);
            steps.push(g.step(1.0, now));
            if !g.is_moving() {
                return (steps.iter().sum(), steps);
            }
        }
        panic!("the glide never came to rest");
    }

    #[test]
    fn a_notch_is_spread_over_frames_and_arrives_exactly() {
        for frame in [4, 8, 16, 33, 500] {
            for px in [60.0, -60.0, 1.0, -0.4, 733.3] {
                let t0 = Instant::now();
                let mut g = Glide::default();
                g.push(px, t0);
                let (total, steps) = run(&mut g, t0, frame);
                assert!((total - px).abs() < 0.01, "{px} at {frame} ms: {total}");
                if px.abs() >= 60.0 {
                    assert!(steps.len() > 3, "{px} at {frame} ms: {steps:?}");
                    assert!(steps.iter().all(|s| s * px >= 0.0), "never back: {steps:?}");
                }
            }
        }
    }

    #[test]
    fn it_takes_about_as_long_at_any_frame_rate() {
        for frame in [4, 8, 16] {
            let t0 = Instant::now();
            let mut g = Glide::default();
            g.push(60.0, t0);
            let (_, steps) = run(&mut g, t0, frame);
            let took = steps.len() as u64 * frame;
            assert!((130..=300).contains(&took), "{took} ms at {frame} ms");
        }
    }

    #[test]
    fn notches_add_up_and_turning_back_answers_at_once() {
        let t0 = Instant::now();
        let mut g = Glide::default();
        g.push(60.0, t0);
        let first = g.step(1.0, t0 + ms(16));
        g.push(60.0, t0 + ms(17));
        let (rest, _) = run(&mut g, t0 + ms(17), 16);
        assert!((first + rest - 120.0).abs() < 0.01);
        g.push(60.0, t0);
        g.push(-60.0, t0);
        assert!(g.step(1.0, t0 + ms(16)) < 0.0);
        g.stop();
        assert!(!g.is_moving());
        g.push(f32::NAN, t0);
        assert!(!g.is_moving());
    }

    #[test]
    fn notches_count_whole_ones() {
        let t0 = Instant::now();
        let mut n = Notches::default();
        assert_eq!(n.add(3.0, t0), 1);
        assert_eq!(n.add(-6.0, t0), -2);
        // Eighths of a notch.
        let got: Vec<i32> = (0..16).map(|_| n.add(0.375, t0)).collect();
        assert_eq!(got.iter().sum::<i32>(), 2);
        assert_eq!(got[7], 1);
        // Turning back, or a pause, starts anew.
        n.add(2.9, t0);
        assert_eq!(n.add(-0.2, t0), 0);
        n.add(-2.7, t0);
        assert_eq!(n.add(-0.2, t0 + ms(700)), 0);
    }
}
