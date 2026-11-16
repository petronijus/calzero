//! Colours and sizes of the calendar views (dark; the theme setting comes
//! with the settings in phase 4).

use chronos::view::color::Rgb;
use chronos::view::occurrence::Occurrence;
use gpui_kit::*;
use jiff::civil::{Date, Weekday};

pub const GUTTER_PX: f32 = 56.0;
pub const SIDEBAR_PX: f32 = 240.0;
pub const TOOLBAR_PX: f32 = 40.0;
pub const DAY_HEADER_PX: f32 = 36.0;
/// One row of the all-day lane, and one line in a month cell.
pub const ROW_PX: f32 = 20.0;
/// The smallest timed block, in pixels: one line of text.
pub const MIN_BLOCK_PX: f32 = 18.0;
/// The grid scrolls to this hour when the view opens on a day without now.
pub const FIRST_HOUR: f32 = 7.0;
pub const TEXT_PX: f32 = 12.0;
pub const LINE_PX: f32 = 16.0;

pub struct Palette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    /// Text a step quieter than `muted` (secondary time zones).
    pub faint: Hsla,
    pub border: Hsla,
    pub hour_line: Hsla,
    pub weekend: Hsla,
    pub today: Hsla,
    pub now: Hsla,
    pub warning: Hsla,
    /// The selected row, the days of the period in the mini month.
    pub selection: Hsla,
    pub hover: Hsla,
    /// Events of a calendar with no colour.
    pub fallback_event: Hsla,
}

pub fn palette() -> Palette {
    Palette {
        background: hsla(0.0, 0.0, 0.08, 1.0),
        foreground: hsla(0.0, 0.0, 0.92, 1.0),
        muted: hsla(0.0, 0.0, 0.58, 1.0),
        faint: hsla(0.0, 0.0, 0.42, 1.0),
        border: hsla(0.0, 0.0, 0.5, 0.25),
        hour_line: hsla(0.0, 0.0, 0.5, 0.12),
        weekend: hsla(0.0, 0.0, 1.0, 0.025),
        today: hsla(0.0, 0.85, 0.62, 1.0),
        now: hsla(0.0, 0.85, 0.6, 1.0),
        warning: hsla(0.11, 0.9, 0.6, 1.0),
        selection: hsla(0.6, 0.4, 0.5, 0.25),
        hover: hsla(0.0, 0.0, 1.0, 0.06),
        fallback_event: hsla(0.6, 0.5, 0.55, 1.0),
    }
}

/// A calendar colour as GPUI's.
pub fn color(rgb: Option<Rgb>, fallback: Hsla) -> Hsla {
    rgb.map_or(fallback, |c| gpui_kit::rgb(c.to_u32()).into())
}

/// The tinted fill of an event block in `accent`.
pub fn block_fill(accent: Hsla) -> Hsla {
    Hsla { a: 0.28, ..accent }
}

/// The colour of an occurrence: its own (`colorId`), else its calendar's.
pub fn accent(snapshot: &super::data::Snapshot, p: &Palette, o: &Occurrence) -> Hsla {
    if let Some(own) = o
        .color_id
        .as_deref()
        .and_then(chronos::view::panel::event_color)
    {
        return gpui_kit::rgb(own).into();
    }
    let cal = snapshot.calendars.get(&o.cal);
    color(cal.and_then(|s| s.color), p.fallback_event)
}

/// An event's title as shown, with a placeholder for none.
pub fn title(o: &Occurrence) -> String {
    match o.summary.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => s.to_owned(),
        _ => "(No title)".to_owned(),
    }
}

pub fn is_weekend(d: Date) -> bool {
    matches!(d.weekday(), Weekday::Saturday | Weekday::Sunday)
}
