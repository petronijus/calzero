//! How densely the time grid draws: how many hours fit on one screen
//! (the hour height follows from the window) and how much of the all-day
//! lane shows.
//!
//! Both are preferences kept in the store's settings; [`Density::load`]
//! reads them back and falls back to the defaults on anything it cannot
//! read.

/// Hours per screen, from the closest zoom to the widest.
pub const HOURS_STEPS: [u8; 9] = [4, 6, 8, 10, 12, 14, 16, 20, 24];
/// Twelve hours per screen, as the old app.
pub const DEFAULT_HOURS: u8 = 12;
/// Rows of the all-day lane shown before "+N" stands for the rest.
pub const LANE_ROWS: usize = 3;
/// The smallest hour height, whatever the window: one line of text.
pub const MIN_HOUR_PX: f32 = 20.0;

pub const KEY_HOURS: &str = "view.hours_per_screen";
pub const KEY_LANE: &str = "view.all_day_lane";

/// How much of the all-day lane shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lane {
    /// Up to [`LANE_ROWS`] rows, "+N" per day for the rest.
    Capped,
    /// Every row (asked for with "+N"; not kept across restarts).
    Expanded,
    /// One row with a count per day.
    Collapsed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Density {
    hours: u8,
    pub lane: Lane,
}

impl Default for Density {
    fn default() -> Self {
        Self {
            hours: DEFAULT_HOURS,
            lane: Lane::Capped,
        }
    }
}

impl Density {
    /// From the stored settings (`None`: never stored).
    pub fn load(hours: Option<&str>, lane: Option<&str>) -> Self {
        let hours = hours
            .and_then(|h| h.trim().parse::<u8>().ok())
            .filter(|h| HOURS_STEPS.contains(h))
            .unwrap_or(DEFAULT_HOURS);
        let lane = match lane {
            Some("collapsed") => Lane::Collapsed,
            _ => Lane::Capped,
        };
        Self { hours, lane }
    }

    pub fn hours_per_screen(&self) -> u8 {
        self.hours
    }

    /// The setting values to store: hours, lane.
    pub fn to_settings(&self) -> (String, &'static str) {
        let lane = match self.lane {
            Lane::Collapsed => "collapsed",
            Lane::Capped | Lane::Expanded => "open",
        };
        (self.hours.to_string(), lane)
    }

    /// Fewer hours per screen. Returns whether anything changed.
    pub fn zoom_in(&mut self) -> bool {
        self.step(-1)
    }

    /// More hours per screen.
    pub fn zoom_out(&mut self) -> bool {
        self.step(1)
    }

    /// Back to the default hours per screen.
    pub fn reset_zoom(&mut self) -> bool {
        let changed = self.hours != DEFAULT_HOURS;
        self.hours = DEFAULT_HOURS;
        changed
    }

    fn step(&mut self, by: isize) -> bool {
        let i = HOURS_STEPS
            .iter()
            .position(|&h| h == self.hours)
            .unwrap_or_else(|| {
                HOURS_STEPS
                    .iter()
                    .position(|&h| h == DEFAULT_HOURS)
                    .unwrap_or(0)
            });
        let j = i.saturating_add_signed(by).min(HOURS_STEPS.len() - 1);
        let changed = j != i;
        self.hours = HOURS_STEPS[j];
        changed
    }

    /// The hour height for `available_px` of grid height on screen.
    pub fn hour_px(&self, available_px: f32) -> f32 {
        (available_px / f32::from(self.hours)).max(MIN_HOUR_PX)
    }

    /// The all-day lane's next state for its key (Shift+Ctrl+A): capped,
    /// then every row, then collapsed, then capped again.
    pub fn cycle_lane(&mut self) {
        self.lane = match self.lane {
            Lane::Capped => Lane::Expanded,
            Lane::Expanded => Lane::Collapsed,
            Lane::Collapsed => Lane::Capped,
        };
    }

    /// `stored`, with each setting the user changed since `before`
    /// (in `now`) taken from `now`.
    pub fn overlay(stored: Self, before: Self, now: Self) -> Self {
        Self {
            hours: if now.hours != before.hours {
                now.hours
            } else {
                stored.hours
            },
            lane: if now.lane != before.lane {
                now.lane
            } else {
                stored.lane
            },
        }
    }

    /// How many rows of bars the lane draws when its bars take `rows`.
    pub fn lane_rows(&self, rows: usize) -> usize {
        match self.lane {
            Lane::Capped => rows.min(LANE_ROWS),
            Lane::Expanded => rows,
            Lane::Collapsed => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_steps_through_the_levels_and_stops_at_the_ends() {
        let mut d = Density::default();
        assert!(d.zoom_in());
        assert_eq!(d.hours_per_screen(), 10);
        for _ in 0..10 {
            d.zoom_in();
        }
        assert_eq!(d.hours_per_screen(), 4);
        assert!(!d.zoom_in());
        for _ in 0..20 {
            d.zoom_out();
        }
        assert_eq!(d.hours_per_screen(), 24);
        assert!(!d.zoom_out());
        assert!(d.reset_zoom());
        assert_eq!(d.hours_per_screen(), DEFAULT_HOURS);
        assert!(!d.reset_zoom());
    }

    #[test]
    fn the_hour_height_follows_the_window_with_a_floor() {
        let d = Density::default();
        assert_eq!(d.hour_px(960.0), 80.0);
        assert_eq!(d.hour_px(100.0), MIN_HOUR_PX);
    }

    #[test]
    fn settings_round_trip_and_bad_values_mean_the_default() {
        let mut d = Density::default();
        d.zoom_in();
        d.lane = Lane::Collapsed;
        let (hours, lane) = d.to_settings();
        assert_eq!(Density::load(Some(&hours), Some(lane)), d);
        assert_eq!(
            Density::load(Some("13"), Some("sideways")),
            Density::default()
        );
        assert_eq!(Density::load(Some("x"), None), Density::default());
        // An expanded lane comes back capped.
        d.lane = Lane::Expanded;
        let (hours, lane) = d.to_settings();
        assert_eq!(Density::load(Some(&hours), Some(lane)).lane, Lane::Capped);
    }

    #[test]
    fn the_lane_cycles_and_caps_its_rows() {
        let mut d = Density::default();
        assert_eq!(d.lane_rows(5), LANE_ROWS);
        d.cycle_lane();
        assert_eq!((d.lane, d.lane_rows(5)), (Lane::Expanded, 5));
        d.cycle_lane();
        assert_eq!((d.lane, d.lane_rows(5)), (Lane::Collapsed, 0));
        d.cycle_lane();
        assert_eq!(d.lane, Lane::Capped);
        assert_eq!(d.lane_rows(1), 1);
    }
}
