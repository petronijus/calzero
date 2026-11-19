//! Calendar colours as Google sends them (`#rrggbb`).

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

    /// As one `0xRRGGBB` number.
    pub fn to_u32(self) -> u32 {
        (u32::from(self.r) << 16) | (u32::from(self.g) << 8) | u32::from(self.b)
    }
}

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
    fn the_palette_cycles() {
        assert!(CALENDAR_PALETTE.iter().all(|c| Rgb::parse(c).is_some()));
        assert_eq!(next_in_palette(None), "#ac725e");
        assert_eq!(next_in_palette(Some("#AC725E")), "#d06b64");
        assert_eq!(next_in_palette(Some("#a47ae2")), "#ac725e");
        assert_eq!(next_in_palette(Some("#123456")), "#ac725e");
    }

    #[test]
    fn rejects_anything_else() {
        for s in ["", "#", "#fff", "#12345g", "#1234567", "#ééé", "red"] {
            assert_eq!(Rgb::parse(s), None, "{s}");
        }
    }
}
