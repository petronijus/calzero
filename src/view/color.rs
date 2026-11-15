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
    fn rejects_anything_else() {
        for s in ["", "#", "#fff", "#12345g", "#1234567", "#ééé", "red"] {
            assert_eq!(Rgb::parse(s), None, "{s}");
        }
    }
}
