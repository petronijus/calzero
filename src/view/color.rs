//! Calendar colours as Google sends them (`#rrggbb`), and as calzero shows
//! them: each of Google's palette has a counterpart, richer or softer, of the same
//! hue ([`Rgb::shown`]). What is stored stays Google's.

/// An sRGB colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    /// Parses `#rrggbb` (the `#` optional, either case); `None` for
    /// anything else.
    pub fn parse(s: &str) -> Option<Self> {
        let hex = s.trim().strip_prefix('#').unwrap_or(s.trim());
        if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        Some(Self {
            r: byte(0)?,
            g: byte(2)?,
            b: byte(4)?,
        })
    }

    /// The colour as shown: the counterpart of one of Google's, any other
    /// as it is.
    pub fn shown(self) -> Self {
        let v = self.to_u32();
        SHOWN
            .iter()
            .find(|(google, _)| *google == v)
            .map_or(self, |&(_, shown)| Self::from_u32(shown))
    }

    fn from_u32(v: u32) -> Self {
        Self {
            r: (v >> 16) as u8,
            g: (v >> 8) as u8,
            b: v as u8,
        }
    }

    /// Relative luminance (WCAG), 0 black to 1 white.
    pub fn luminance(self) -> f32 {
        let part = |c: u8| {
            let c = f32::from(c) / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(self.r) + 0.7152 * part(self.g) + 0.0722 * part(self.b)
    }

    /// Whether dark text reads better on it than white.
    pub fn takes_dark_text(self) -> bool {
        self.luminance() > 0.18
    }

    /// As one `0xRRGGBB` number.
    pub fn to_u32(self) -> u32 {
        (u32::from(self.r) << 16) | (u32::from(self.g) << 8) | u32::from(self.b)
    }
}

/// Google's colours (calendars, then events) and what they show as.
const SHOWN: [(u32, u32); 35] = [
    (0xac725e, 0xd4956a),
    (0xd06b64, 0xf2777a),
    (0xf83a22, 0xf05d5e),
    (0xfa573c, 0xf47a55),
    (0xff7537, 0xf7955a),
    (0xffad46, 0xf5b14c),
    (0x42d692, 0x4cc79a),
    (0x16a765, 0x2fa97c),
    (0x7bd148, 0x7cc36a),
    (0xb3dc6c, 0xb7cf5f),
    (0xfbe983, 0xf3de7a),
    (0xfad165, 0xf0c654),
    (0x92e1c0, 0x86d9bf),
    (0x9fe1e7, 0x5bbfd6),
    (0x9fc6e7, 0x74b4ea),
    (0x4986e7, 0x5a8cf0),
    (0x9a9cff, 0x7f88f0),
    (0xb99aff, 0xa58beb),
    (0xc2c2c2, 0x9ea8ba),
    (0xcabdbf, 0xbfb5d1),
    (0xcca6ac, 0xe3a1b4),
    (0xf691b2, 0xee82ae),
    (0xcd74e6, 0xc77be0),
    (0xa47ae2, 0x9470e6),
    (0x7986cb, 0x8f9be8),
    (0x33b679, 0x4fbd8b),
    (0x8e24aa, 0xa968d9),
    (0xe67c73, 0xf08e86),
    (0xf6bf26, 0xedc24a),
    (0xf4511e, 0xee7848),
    (0x039be5, 0x3fa7e0),
    (0x616161, 0x7f8a98),
    (0x3f51b5, 0x6b79e2),
    (0x0b8043, 0x2e9a6b),
    (0xd50000, 0xe5546a),
];

/// Google Calendar's palette of calendar colours, the choices for a
/// calendar's colour in calzero.
pub const CALENDAR_PALETTE: [&str; 24] = [
    "#ac725e", "#d06b64", "#f83a22", "#fa573c", "#ff7537", "#ffad46", "#42d692", "#16a765",
    "#7bd148", "#b3dc6c", "#fbe983", "#fad165", "#92e1c0", "#9fe1e7", "#9fc6e7", "#4986e7",
    "#9a9cff", "#b99aff", "#c2c2c2", "#cabdbf", "#cca6ac", "#f691b2", "#cd74e6", "#a47ae2",
];

/// The palette colour after `current` (the first when `current` is not in
/// the palette), for cycling with a key.
pub fn next_in_palette(current: Option<&str>) -> &'static str {
    let at = current.and_then(|c| {
        CALENDAR_PALETTE
            .iter()
            .position(|p| p.eq_ignore_ascii_case(c.trim()))
    });
    match at {
        Some(i) => CALENDAR_PALETTE[(i + 1) % CALENDAR_PALETTE.len()],
        None => CALENDAR_PALETTE[0],
    }
}

/// The palette colour before `current` (the last when `current` is not in
/// the palette).
pub fn previous_in_palette(current: Option<&str>) -> &'static str {
    let n = CALENDAR_PALETTE.len();
    let at = current.and_then(|c| {
        CALENDAR_PALETTE
            .iter()
            .position(|p| p.eq_ignore_ascii_case(c.trim()))
    });
    CALENDAR_PALETTE[(at.unwrap_or(0) + n - 1) % n]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_google_colours() {
        assert_eq!(
            Rgb::parse("#9fe1e7"),
            Some(Rgb {
                r: 0x9f,
                g: 0xe1,
                b: 0xe7
            })
        );
        assert_eq!(Rgb::parse("A0B1C2").map(Rgb::to_u32), Some(0xA0B1C2));
    }

    #[test]
    fn googles_colours_show_as_refined_ones_readable_under_text() {
        let contrast = |a: f32, b: f32| (a.max(b) + 0.05) / (a.min(b) + 0.05);
        let rgb = |s| Rgb::parse(s).expect("a colour");
        for c in CALENDAR_PALETTE {
            assert_ne!(rgb(c).shown(), rgb(c), "{c}");
        }
        for (_, _, c) in crate::view::panel::EVENT_COLORS {
            assert_ne!(Rgb::from_u32(c).shown().to_u32(), c, "{c:x}");
        }
        let mut seen = std::collections::HashSet::new();
        for (_, c) in SHOWN {
            assert!(seen.insert(c), "{c:x} twice");
            let c = Rgb::from_u32(c);
            let text = if c.takes_dark_text() { 0.005 } else { 1.0 };
            assert!(contrast(c.luminance(), text) >= 4.5, "{c:?}");
        }
        let own = rgb("#123456");
        assert_eq!(own.shown(), own);
        assert!(!own.takes_dark_text());
    }

    #[test]
    fn the_palette_cycles() {
        assert!(CALENDAR_PALETTE.iter().all(|c| Rgb::parse(c).is_some()));
        assert_eq!(next_in_palette(None), "#ac725e");
        assert_eq!(next_in_palette(Some("#AC725E")), "#d06b64");
        assert_eq!(next_in_palette(Some("#a47ae2")), "#ac725e");
        assert_eq!(next_in_palette(Some("#123456")), "#ac725e");
        assert_eq!(previous_in_palette(Some("#d06b64")), "#ac725e");
        assert_eq!(previous_in_palette(Some("#AC725E")), "#a47ae2");
        assert_eq!(previous_in_palette(None), "#a47ae2");
    }

    #[test]
    fn rejects_anything_else() {
        for s in ["", "#", "#fff", "#12345g", "#1234567", "#ééé", "red"] {
            assert_eq!(Rgb::parse(s), None, "{s}");
        }
    }
}
