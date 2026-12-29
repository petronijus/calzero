//! How densely the time grid draws: how many hours fit on one screen
//! (the hour height follows from the window), up to the whole day, and how
//! much of the all-day lane shows. Keys step the zoom through
//! [`HOURS_STEPS`]; a pinch and the wheel take it anywhere between.
//!
//! Both are preferences kept in the store's settings; [`Density::load`]
//! reads them back and falls back to the defaults on anything it cannot
//! read.

/// Hours per screen the keys step through, from the closest zoom; after the
/// widest comes the whole day.
pub const HOURS_STEPS: [u8; 8] = [4, 6, 8, 10, 12, 14, 16, 20];
/// Twelve hours per screen, as the old app.
pub const DEFAULT_HOURS: u8 = 12;
/// A zoom let go this near the whole day (as a factor of its hour height)
/// is the whole day, and a step this near it is none.
const NEAR_DAY: f32 = 1.04;
/// Rows of the all-day lane shown before "+N" stands for the rest.
pub const LANE_ROWS: usize = 3;
/// The smallest hour height, whatever the window: an hour still to be told
/// from the next. In a lower window the whole day scrolls.
pub const MIN_HOUR_PX: f32 = 12.0;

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

/// How tall the hours are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zoom {
    /// Hours per screen, in thousandths: fine enough for the slowest pinch.
    /// Under a tall all-day lane they can be more than 24.
    Hours(u32),
    /// The whole day on screen, whatever the window's height.
    Day,
}

impl Zoom {
    fn hours(hours: f32) -> Self {
        let hours = hours.max(f32::from(HOURS_STEPS[0]));
        Self::Hours((hours * 1000.0).round() as u32)
    }

    /// The hour height in `room`: never so small that the day ends above
    /// the bottom of the window.
    fn hour_px(self, room: Room) -> f32 {
        match self {
            Self::Hours(h) => (room.screen / (h as f32 / 1000.0)).max(room.day_px()),
            Self::Day => room.day_px(),
        }
    }

    /// `None`: not a zoom. "24" is the widest step from when the steps were
    /// all there was, meant as the whole day.
    fn from_setting(s: &str) -> Option<Self> {
        match s.trim() {
            "day" | "24" => Some(Self::Day),
            s => {
                let hours = s.parse::<f32>().ok()?;
                (hours.is_finite() && hours >= f32::from(HOURS_STEPS[0]))
                    .then(|| Self::hours(hours))
            }
        }
    }

    fn to_setting(self) -> String {
        match self {
            // With its decimal point always: "24" is the whole day.
            Self::Hours(h) => format!("{:?}", f64::from(h) / 1000.0),
            Self::Day => "day".to_owned(),
        }
    }
}

impl Default for Zoom {
    fn default() -> Self {
        Self::hours(f32::from(DEFAULT_HOURS))
    }
}

/// The room there is for the hours, in pixels.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Room {
    /// What the hours per screen are counted on: the window below the day
    /// headers. The all-day lane is not taken off, so the hours keep their
    /// height from a week with many bars to one with none.
    pub screen: f32,
    /// What the hours really have, below the all-day lane.
    pub grid: f32,
}

impl Room {
    /// The hour height that shows the whole day.
    fn day_px(self) -> f32 {
        (self.grid / 24.0).max(MIN_HOUR_PX)
    }
}

/// The keys' steps that differ from the whole day in `room`, the closest
/// first: in a low window, or under a tall all-day lane, the widest do not.
fn steps(room: Room) -> impl DoubleEndedIterator<Item = Zoom> {
    HOURS_STEPS
        .into_iter()
        .map(|h| Zoom::hours(f32::from(h)))
        .filter(move |step| step.hour_px(room) > room.day_px() * NEAR_DAY)
}

/// A pinch under way: how much each of its events makes the hours taller.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pinch {
    /// How far apart the fingers are, against where they began.
    scale: f32,
}

impl Default for Pinch {
    fn default() -> Self {
        Self { scale: 1.0 }
    }
}

impl Pinch {
    /// The factor of an event with `delta`: what the fingers' scale grew by
    /// since the event before (Wayland, X11), or, `relative`, the growth
    /// itself (macOS).
    pub fn factor(&mut self, delta: f32, relative: bool) -> f32 {
        if relative {
            return 1.0 + delta;
        }
        let before = self.scale;
        self.scale = (before + delta).max(0.01);
        self.scale / before
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Density {
    zoom: Zoom,
    pub lane: Lane,
}

impl Default for Density {
    fn default() -> Self {
        Self {
            zoom: Zoom::default(),
            lane: Lane::Capped,
        }
    }
}

impl Density {
    /// From the stored settings (`None`: never stored).
    pub fn load(hours: Option<&str>, lane: Option<&str>) -> Self {
        let zoom = hours.and_then(Zoom::from_setting).unwrap_or_default();
        let lane = match lane {
            Some("collapsed") => Lane::Collapsed,
            _ => Lane::Capped,
        };
        Self { zoom, lane }
    }

    pub fn zoom(&self) -> Zoom {
        self.zoom
    }

    /// The setting values to store: hours, lane.
    pub fn to_settings(&self) -> (String, &'static str) {
        let lane = match self.lane {
            Lane::Collapsed => "collapsed",
            Lane::Capped | Lane::Expanded => "open",
        };
        (self.zoom.to_setting(), lane)
    }

    /// The next step with taller hours. Returns whether anything changed.
    pub fn zoom_in(&mut self, room: Room) -> bool {
        let now = self.hour_px(room);
        match steps(room).rev().find(|step| step.hour_px(room) > now) {
            Some(step) => self.set_zoom(step),
            None => false,
        }
    }

    /// The next step with shorter hours; after the last, the whole day.
    pub fn zoom_out(&mut self, room: Room) -> bool {
        let now = self.hour_px(room);
        let wider = steps(room).find(|step| step.hour_px(room) < now);
        self.set_zoom(wider.unwrap_or(Zoom::Day))
    }

    /// Back to the default hours per screen.
    pub fn reset_zoom(&mut self) -> bool {
        self.set_zoom(Zoom::default())
    }

    /// The whole day on screen.
    pub fn show_day(&mut self) -> bool {
        self.set_zoom(Zoom::Day)
    }

    /// The hours `factor` times as tall, between the closest step and the
    /// whole day.
    pub fn zoom_by(&mut self, factor: f32, room: Room) -> bool {
        let px = self.hour_px(room) * factor;
        if !px.is_finite() || px <= 0.0 {
            return false;
        }
        self.set_zoom(if px <= room.day_px() {
            Zoom::Day
        } else {
            Zoom::hours(room.screen / px)
        })
    }

    /// The zoom is let go: all but at the whole day, it is the whole day,
    /// and follows the window from then on.
    pub fn settle(&mut self, room: Room) -> bool {
        self.hour_px(room) <= room.day_px() * NEAR_DAY && self.set_zoom(Zoom::Day)
    }

    fn set_zoom(&mut self, zoom: Zoom) -> bool {
        let changed = self.zoom != zoom;
        self.zoom = zoom;
        changed
    }

    /// The hour height in `room`.
    pub fn hour_px(&self, room: Room) -> f32 {
        self.zoom.hour_px(room)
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
            zoom: if now.zoom != before.zoom {
                now.zoom
            } else {
                stored.zoom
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

    /// A window with 960 px below the day headers, 60 of them the lane's.
    const ROOM: Room = Room {
        screen: 960.0,
        grid: 900.0,
    };

    fn at(hours: f32) -> Density {
        Density {
            zoom: Zoom::hours(hours),
            ..Density::default()
        }
    }

    #[test]
    fn zoom_steps_through_the_levels_to_the_whole_day() {
        let mut d = Density::default();
        assert!(d.zoom_in(ROOM));
        assert_eq!(d.zoom(), Zoom::Hours(10_000));
        for _ in 0..10 {
            d.zoom_in(ROOM);
        }
        assert_eq!(d.zoom(), Zoom::Hours(4_000));
        assert!(!d.zoom_in(ROOM));
        for _ in 0..7 {
            assert!(d.zoom_out(ROOM));
        }
        assert_eq!(d.zoom(), Zoom::Hours(20_000));
        assert!(d.zoom_out(ROOM));
        assert_eq!(d.zoom(), Zoom::Day);
        assert!(!d.zoom_out(ROOM));
        assert!(d.zoom_in(ROOM));
        assert_eq!(d.zoom(), Zoom::Hours(20_000));
        assert!(d.reset_zoom());
        assert_eq!(d, Density::default());
        assert!(!d.reset_zoom());
        assert!(d.show_day() && !d.show_day());
    }

    #[test]
    fn a_key_goes_on_from_between_the_steps() {
        let mut d = at(11.3);
        d.zoom_in(ROOM);
        assert_eq!(d.zoom(), Zoom::Hours(10_000));
        let mut d = at(11.3);
        d.zoom_out(ROOM);
        assert_eq!(d.zoom(), Zoom::Hours(12_000));
        let mut d = at(25.0);
        d.zoom_in(ROOM);
        assert_eq!(d.zoom(), Zoom::Hours(20_000));
        let mut d = at(25.0);
        d.zoom_out(ROOM);
        assert_eq!(d.zoom(), Zoom::Day);
    }

    #[test]
    fn every_key_step_shows_in_a_low_window() {
        // The day is 288 px here, not less: 16 and 20 hours are the day.
        let low = Room {
            screen: 190.0,
            grid: 150.0,
        };
        let mut d = Density::default();
        d.show_day();
        assert!(d.zoom_in(low));
        assert_eq!(d.zoom(), Zoom::Hours(14_000));
        assert!(d.zoom_out(low));
        assert_eq!(d.zoom(), Zoom::Day);
    }

    #[test]
    fn a_pinch_reaches_the_day_under_a_very_tall_lane_and_leaves_it_smoothly() {
        // Fifty hours would fit the window; the lane leaves 460 px.
        let full = Room {
            screen: 960.0,
            grid: 460.0,
        };
        let mut d = Density::default();
        for _ in 0..200 {
            d.zoom_by(0.99, full);
        }
        assert_eq!(d.zoom(), Zoom::Day);
        d.zoom_by(1.01, full);
        assert!((d.hour_px(full) / (460.0 / 24.0) - 1.01).abs() < 0.001);
        let (hours, _) = d.to_settings();
        assert_eq!(Density::load(Some(&hours), None).zoom(), d.zoom());
    }

    #[test]
    fn a_pinch_follows_the_fingers() {
        // Scales, as Wayland and X11 tell them: twice as far, half as far.
        for (end, step) in [(2.0, 0.01), (0.5, -0.01)] {
            let mut pinch = Pinch::default();
            let events = ((end - 1.0) / step) as usize;
            let all: f32 = (0..events).map(|_| pinch.factor(step, false)).product();
            assert!((all - end).abs() < 0.02, "{all}, not {end}");
        }
        // Each event's own growth, as macOS does.
        let mut pinch = Pinch::default();
        assert_eq!(pinch.factor(0.5, true) * pinch.factor(0.5, true), 2.25);
        assert!(pinch.factor(-5.0, false) > 0.0);
    }

    #[test]
    fn the_hour_height_follows_the_window_and_the_day_fits_it() {
        assert_eq!(Density::default().hour_px(ROOM), 80.0);
        // A busier all-day lane leaves the hours as they are...
        let busy = Room {
            grid: 800.0,
            ..ROOM
        };
        assert_eq!(Density::default().hour_px(busy), 80.0);
        // ... but the whole day fits what is left.
        let mut day = Density::default();
        day.show_day();
        assert_eq!(day.hour_px(ROOM) * 24.0, 900.0);
        assert_eq!(day.hour_px(busy) * 24.0, 800.0);
        // Nothing is left empty under midnight, and a low window scrolls.
        assert_eq!(at(40.0).hour_px(ROOM), day.hour_px(ROOM));
        let low = Room {
            screen: 200.0,
            grid: 150.0,
        };
        assert_eq!(day.hour_px(low), MIN_HOUR_PX);
    }

    #[test]
    fn a_pinch_zooms_between_the_closest_step_and_the_whole_day() {
        let mut d = Density::default();
        assert!(d.zoom_by(1.1, ROOM));
        assert!((d.hour_px(ROOM) - 88.0).abs() < 0.05);
        assert!(d.zoom_by(100.0, ROOM));
        assert_eq!(d.zoom(), Zoom::Hours(4_000));
        assert!(!d.zoom_by(1.5, ROOM), "no closer");
        assert!(d.zoom_by(0.01, ROOM));
        assert_eq!(d.zoom(), Zoom::Day);
        assert!(!d.zoom_by(0.9, ROOM), "no wider");
        // Out of it again, without a jump.
        assert!(d.zoom_by(1.01, ROOM));
        assert!((d.hour_px(ROOM) - 37.5 * 1.01).abs() < 0.05);
        for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
            assert!(!d.zoom_by(bad, ROOM), "{bad}");
        }
    }

    #[test]
    fn a_slow_pinch_loses_nothing_on_the_way() {
        let mut d = Density::default();
        for _ in 0..500 {
            d.zoom_by(1.001, ROOM);
        }
        let want = 80.0 * 1.001f32.powi(500);
        assert!((d.hour_px(ROOM) / want - 1.0).abs() < 0.01);
    }

    #[test]
    fn let_go_next_to_the_whole_day_it_is_the_whole_day() {
        let mut d = Density::default();
        d.show_day();
        d.zoom_by(1.03, ROOM);
        assert_ne!(d.zoom(), Zoom::Day);
        assert!(d.settle(ROOM));
        assert_eq!(d.zoom(), Zoom::Day);
        assert!(!d.settle(ROOM));
        d.zoom_by(1.06, ROOM);
        assert!(!d.settle(ROOM), "meant");
        assert!(!at(20.0).settle(ROOM), "the widest step");
    }

    #[test]
    fn settings_round_trip_and_bad_values_mean_the_default() {
        for zoom in [
            Zoom::Day,
            Zoom::Hours(4_000),
            Zoom::Hours(11_287),
            Zoom::Hours(24_000),
            Zoom::Hours(26_500),
        ] {
            let d = Density {
                zoom,
                lane: Lane::Collapsed,
            };
            let (hours, lane) = d.to_settings();
            assert_eq!(Density::load(Some(&hours), Some(lane)), d, "{hours}");
        }
        assert_eq!(Density::default().to_settings().0, "12.0");
        // As the steps were stored.
        assert_eq!(Density::load(Some("8"), None).zoom(), Zoom::Hours(8_000));
        // The widest step there was before the whole day.
        assert_eq!(Density::load(Some("24"), None).zoom(), Zoom::Day);
        for bad in ["x", "", "3", "-12", "NaN", "inf"] {
            assert_eq!(
                Density::load(Some(bad), Some("sideways")),
                Density::default(),
                "{bad}"
            );
        }
        // An expanded lane comes back capped.
        let d = Density {
            lane: Lane::Expanded,
            ..Density::default()
        };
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
