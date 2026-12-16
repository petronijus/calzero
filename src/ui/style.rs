//! Colours and sizes of the calendar views, and how times read: the
//! theme (dark or light) and the clock (24 or 12 hours) are the user's
//! settings, kept here for the window's thread and set by [`set_look`].

use calzero::view::color::Rgb;
use calzero::view::occurrence::Occurrence;
use gpui_kit::*;
use jiff::civil::{Date, Weekday};

pub const GUTTER_PX: f32 = 56.0;
pub const SIDEBAR_PX: f32 = 240.0;
pub const TOOLBAR_PX: f32 = 40.0;

/// The bubble that shows the time now in the hour gutter.
pub const NOW_BUBBLE_PX: f32 = 16.0;

/// macOS draws no titlebar of its own: the toolbar is the titlebar, with the
/// traffic lights inside it (`window_options` in `mod.rs`).
pub const TOOLBAR_IS_TITLEBAR: bool = cfg!(target_os = "macos");

/// The toolbar's left padding: room for the traffic lights where it is the
/// titlebar.
pub const TOOLBAR_LEFT_PX: f32 = if TOOLBAR_IS_TITLEBAR { 82.0 } else { 16.0 };

/// The traffic lights' top-left corner, centred in the toolbar (they are
/// 12 px high).
pub const TRAFFIC_LIGHTS_POS: (f32, f32) = (14.0, (TOOLBAR_PX - 12.0) / 2.0);
pub const DAY_HEADER_PX: f32 = 36.0;
/// One row of the all-day lane, and one line in a month cell.
pub const ROW_PX: f32 = 20.0;
/// The smallest timed block, in pixels: one line of text.
pub const MIN_BLOCK_PX: f32 = 18.0;
/// How far right a block drawn over a longer one starts.
pub const CASCADE_INDENT_PX: f32 = 14.0;
/// The grid scrolls to this hour when the view opens on a day without now.
pub const FIRST_HOUR: f32 = 7.0;

// The type scale: every text is one of these five.
/// Keys and notes beside what they belong to.
pub const TEXT_HINT_PX: f32 = 10.0;
/// Buttons, hints, the events of a month.
pub const TEXT_SMALL_PX: f32 = 11.0;
/// Everything else.
pub const TEXT_PX: f32 = 12.0;
/// A dialog's or a side panel's title, the days over the grid.
pub const TEXT_HEADING_PX: f32 = 14.0;
/// The period, an event's title in its card, a settings section.
pub const TEXT_TITLE_PX: f32 = 16.0;
/// An emoji that stands for something (a decline's ready-made notes).
pub const TEXT_EMOJI_PX: f32 = 22.0;
/// Its line.
pub const EMOJI_LINE_PX: f32 = 26.0;

// Corners: these two, and round (`rounded_full`).
/// Controls, rows, fields, event blocks.
pub const RADIUS_PX: f32 = 4.0;
/// Whatever is raised over the days.
pub const RADIUS_RAISED_PX: f32 = 8.0;

/// The height of a button, and an icon button's side.
pub const CONTROL_PX: f32 = 22.0;
/// The description field's height in lines: it grows with its text
/// between these.
pub const DESCRIPTION_ROWS_MIN: usize = 3;
pub const DESCRIPTION_ROWS_MAX: usize = 10;
/// The description's line height, as the card's other fields have it.
pub const DESCRIPTION_LEADING_REMS: f32 = 1.25;
/// The description field's padding above and below its text.
pub const DESCRIPTION_PAD_PX: f32 = 6.0;
/// A day of the calendar a date is picked from.
pub const PICK_DAY_PX: f32 = 28.0;
/// An emoji to pick, and the height of their list.
pub const PICK_EMOJI_PX: f32 = 32.0;
pub const EMOJI_LIST_PX: f32 = 224.0;
/// A calendar's or an event's colour in a list.
pub const DOT_PX: f32 = 10.0;
/// The app's own icon where calzero names itself (About).
pub const APP_ICON_PX: f32 = 40.0;

pub const LINE_PX: f32 = 16.0;

thread_local! {
    static LOOK: std::cell::Cell<(Theme, Clock, DateFormat)> =
        const { std::cell::Cell::new((Theme::Dark, Clock::H24, DateFormat::Named)) };
}

use calzero::view::clock::Clock;
use calzero::view::dates::DateFormat;
use calzero::view::prefs::Theme;

/// Applies the theme, clock and dates of the settings to everything drawn next,
/// the text fields included.
pub fn set_look(theme: Theme, clock: Clock, dates: DateFormat, cx: &mut App) {
    let before = LOOK.with(|l| l.replace((theme, clock, dates)));
    if before.0 != theme || !cx.has_global::<gpui_kit::component::Theme>() {
        gpui_kit::component::Theme::change(
            match theme {
                Theme::Dark => gpui_kit::component::ThemeMode::Dark,
                Theme::Light => gpui_kit::component::ThemeMode::Light,
            },
            None,
            cx,
        );
    }
}

/// The fonts that draw emoji in colour on Linux, the first one installed.
/// Named, because without a name an emoji goes to the first font that has
/// it, and DejaVu Sans has many of them in black. macOS finds its own.
/// GPUI 0.3.0 still drops a fallback font without an "m", so these take
/// effect with the first release that has zed-industries/gpui#471.
const EMOJI_FONTS: &[&str] = if cfg!(target_os = "macos") {
    &[]
} else {
    &[
        "Noto Color Emoji",
        "Twemoji",
        "Twitter Color Emoji",
        "JoyPixels",
        "Apple Color Emoji",
    ]
};

/// The weight a lone emoji is drawn at. Emoji fonts have one weight, so it
/// changes no shape; but DejaVu Sans has no medium, so GPUI 0.3.0 passes it
/// over and the emoji comes out in colour ([`ui_font`] does it once it can).
pub const EMOJI_WEIGHT: FontWeight = FontWeight::MEDIUM;

/// The font of everything in the window: the theme's, with emoji in colour.
pub fn ui_font(cx: &App) -> Font {
    use gpui_kit::component::ActiveTheme as _;
    thread_local! {
        static EMOJI: FontFallbacks =
            FontFallbacks::from_fonts(EMOJI_FONTS.iter().map(|f| (*f).to_owned()).collect());
    }
    Font {
        // The installed family: `.SystemUIFont` resolves without fallbacks.
        fallbacks: Some(EMOJI.with(Clone::clone)),
        ..font(cx.theme().font_family.clone())
    }
}

/// The time of `z` on the user's clock.
pub fn time(z: &jiff::Zoned) -> String {
    LOOK.with(|l| l.get().1).of(z)
}

/// The clock the user chose.
pub fn clock() -> Clock {
    LOOK.with(|l| l.get().1)
}

/// How the user chose to have dates written.
pub fn dates() -> DateFormat {
    LOOK.with(|l| l.get().2)
}

/// `Wed 16 Dec`, in the user's order.
pub fn day(d: jiff::civil::Date) -> String {
    dates().short(d)
}

pub struct Palette {
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    /// Text a step quieter than `muted` (secondary time zones).
    pub faint: Hsla,
    pub border: Hsla,
    pub hour_line: Hsla,
    pub weekend: Hsla,
    /// Over the hours nobody works.
    pub off_hours: Hsla,
    /// Today, and the line and bubble of the time now.
    pub today: Hsla,
    pub warning: Hsla,
    /// The selected row, the days of the period in the mini month.
    pub selection: Hsla,
    pub hover: Hsla,
    /// Events of a calendar with no colour.
    pub fallback_event: Hsla,
    /// The fill of anything raised over the days: the event card, dialogs,
    /// menus, the command menu. A step off the window's `background`, so
    /// it reads as its own sheet and not as more of the grid.
    pub surface: Hsla,
    /// The outline of a raised surface: a light rim on the dark theme, a
    /// dark hairline on the light one.
    pub edge: Hsla,
    /// The tight shadow under a raised surface's edge.
    pub shadow_near: Hsla,
    /// The wide, soft shadow that lifts it off the days.
    pub shadow_far: Hsla,
    /// A link in text (the description's).
    pub link: Hsla,
}

pub fn palette() -> Palette {
    if LOOK.with(|l| l.get().0) == Theme::Light {
        return Palette {
            background: hsla(0.0, 0.0, 0.99, 1.0),
            foreground: hsla(0.0, 0.0, 0.12, 1.0),
            muted: hsla(0.0, 0.0, 0.42, 1.0),
            faint: hsla(0.0, 0.0, 0.6, 1.0),
            border: hsla(0.0, 0.0, 0.3, 0.2),
            hour_line: hsla(0.0, 0.0, 0.3, 0.1),
            weekend: hsla(0.0, 0.0, 0.0, 0.025),
            off_hours: hsla(0.62, 0.2, 0.3, 0.07),
            today: hsla(0.0, 0.75, 0.5, 1.0),
            warning: hsla(0.08, 0.9, 0.42, 1.0),
            selection: hsla(0.6, 0.6, 0.5, 0.2),
            hover: hsla(0.0, 0.0, 0.0, 0.05),
            fallback_event: hsla(0.6, 0.5, 0.5, 1.0),
            surface: hsla(0.0, 0.0, 1.0, 1.0),
            edge: hsla(0.0, 0.0, 0.0, 0.14),
            shadow_near: hsla(0.0, 0.0, 0.0, 0.12),
            shadow_far: hsla(0.0, 0.0, 0.0, 0.18),
            link: hsla(0.6, 0.75, 0.42, 1.0),
        };
    }
    Palette {
        background: hsla(0.0, 0.0, 0.08, 1.0),
        foreground: hsla(0.0, 0.0, 0.92, 1.0),
        muted: hsla(0.0, 0.0, 0.58, 1.0),
        faint: hsla(0.0, 0.0, 0.42, 1.0),
        border: hsla(0.0, 0.0, 0.5, 0.25),
        hour_line: hsla(0.0, 0.0, 0.5, 0.12),
        weekend: hsla(0.0, 0.0, 1.0, 0.025),
        off_hours: hsla(0.0, 0.0, 0.0, 0.3),
        today: hsla(0.0, 0.85, 0.62, 1.0),
        warning: hsla(0.11, 0.9, 0.6, 1.0),
        selection: hsla(0.6, 0.4, 0.5, 0.25),
        hover: hsla(0.0, 0.0, 1.0, 0.06),
        fallback_event: hsla(0.6, 0.5, 0.55, 1.0),
        surface: hsla(0.0, 0.0, 0.155, 1.0),
        edge: hsla(0.0, 0.0, 1.0, 0.17),
        shadow_near: hsla(0.0, 0.0, 0.0, 0.5),
        shadow_far: hsla(0.0, 0.0, 0.0, 0.6),
        link: hsla(0.6, 0.85, 0.7, 1.0),
    }
}

/// A surface raised over the days (the event card, a dialog, a menu): its
/// own fill, a rim and a two-layer shadow. A plain `shadow_lg` is black at
/// a tenth, which a dark window does not show at all, so the card used to
/// melt into the grid. GPUI has no backdrop blur; elevation does the work.
pub fn raised<E: Styled>(element: E, p: &Palette) -> E {
    element
        .bg(p.surface)
        .border_1()
        .border_color(p.edge)
        .shadow(raised_shadow(p))
}

/// The shadow of a raised surface, as [`raised`] draws it.
pub fn raised_shadow(p: &Palette) -> Vec<BoxShadow> {
    vec![
        BoxShadow::new(px(0.0), px(2.0), p.shadow_near).blur_radius(px(6.0)),
        BoxShadow::new(px(0.0), px(16.0), p.shadow_far)
            .blur_radius(px(40.0))
            .spread_radius(px(-4.0)),
    ]
}

/// A calendar colour as GPUI's.
pub fn color(rgb: Option<Rgb>, fallback: Hsla) -> Hsla {
    rgb.map_or(fallback, |c| gpui_kit::rgb(c.shown().to_u32()).into())
}

/// The colour of event colour `v` (`view::panel::EVENT_COLORS`).
pub fn event_color(v: u32) -> Hsla {
    color(Rgb::parse(&format!("{v:06x}")), gpui_kit::black())
}

/// The text on a block of `accent`: ink of its own hue, or white on a dark
/// one.
pub fn ink(accent: Hsla) -> Hsla {
    let c = Rgba::from(accent);
    let byte = |v: f32| (v * 255.0).round() as u8;
    let rgb = Rgb {
        r: byte(c.r),
        g: byte(c.g),
        b: byte(c.b),
    };
    if rgb.takes_dark_text() {
        hsla(accent.h, accent.s * 0.6, 0.07, 1.0)
    } else {
        gpui_kit::white()
    }
}

/// How an event's block is filled, outlined and written on.
pub struct Look {
    pub fill: Hsla,
    pub edge: Hsla,
    pub text: Hsla,
    /// Its time, quieter.
    pub quiet: Hsla,
}

/// The look of `o` in `accent`: solid; declined, a faint tint; not answered
/// yet, an outline ([`awaiting`]); selected, with a rim around.
pub fn look(p: &Palette, accent: Hsla, o: &Occurrence, selected: bool) -> Look {
    if o.declined && !selected {
        return Look {
            fill: over(p.background, Hsla { a: 0.16, ..accent }),
            edge: Hsla { a: 0.5, ..accent },
            text: p.muted,
            quiet: p.muted,
        };
    }
    if awaiting(o, selected) {
        return Look {
            fill: over(p.background, Hsla { a: 0.1, ..accent }),
            edge: accent,
            text: p.foreground,
            quiet: p.muted,
        };
    }
    let text = ink(accent);
    Look {
        fill: accent,
        edge: if selected { p.foreground } else { accent },
        text,
        // Solid: a highlight of a text blends a see-through colour away.
        quiet: over(accent, Hsla { a: 0.72, ..text }),
    }
}

/// `fg` laid over `bg` (both colours as they show): the solid colour a
/// see-through fill makes on the background, for a block drawn over
/// another, whose text must not show through.
pub fn over(bg: Hsla, fg: Hsla) -> Hsla {
    let (b, f) = (Rgba::from(bg), Rgba::from(fg));
    let a = f.a;
    Hsla::from(Rgba {
        r: f.r * a + b.r * (1.0 - a),
        g: f.g * a + b.g * (1.0 - a),
        b: f.b * a + b.b * (1.0 - a),
        a: 1.0,
    })
}

/// An invitation the account has not answered (and not declined): drawn
/// as the old app draws it, a dashed outline in the calendar's colour with
/// no fill, unless it is selected.
pub fn awaiting(o: &Occurrence, selected: bool) -> bool {
    o.unanswered && !o.declined && !selected
}

/// The colour of an occurrence: its own (`colorId`), else its calendar's.
pub fn accent(snapshot: &super::data::Snapshot, p: &Palette, o: &Occurrence) -> Hsla {
    if let Some(own) = o
        .color_id
        .as_deref()
        .and_then(calzero::view::panel::event_color)
    {
        return event_color(own);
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
