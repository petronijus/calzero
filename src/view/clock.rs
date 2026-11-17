//! Times of day as the user wants to read them: `14:30` or `2:30 pm`.

use jiff::Zoned;

/// The clock times are shown in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Clock {
    #[default]
    H24,
    H12,
}

impl Clock {
    pub fn as_setting(self) -> &'static str {
        match self {
            Clock::H24 => "24h",
            Clock::H12 => "12h",
        }
    }

    pub fn from_setting(s: &str) -> Self {
        if s == "12h" { Clock::H12 } else { Clock::H24 }
    }

    /// `hour`:`minute`: `09:05` or `9:05 am`.
    pub fn time(self, hour: i8, minute: i8) -> String {
        match self {
            Clock::H24 => format!("{hour:02}:{minute:02}"),
            Clock::H12 => format!("{}:{minute:02} {}", twelve(hour), half(hour)),
        }
    }

    /// An hour of the gutter: `13:00` or `1 pm`.
    pub fn hour(self, hour: i8) -> String {
        match self {
            Clock::H24 => format!("{hour:02}:00"),
            Clock::H12 => format!("{} {}", twelve(hour), half(hour)),
        }
    }

    /// The time of `z`.
    pub fn of(self, z: &Zoned) -> String {
        self.time(z.hour(), z.minute())
    }
}

/// A typed time of day on either clock: `14:30`, `9:05`, `2:30 pm`,
/// `2pm`, `12 am`, `14`.
pub fn parse(text: &str) -> Option<jiff::civil::Time> {
    let t = text.trim().to_lowercase();
    let (body, half) = if let Some(b) = t.strip_suffix("am") {
        (b.trim(), Some(false))
    } else if let Some(b) = t.strip_suffix("pm") {
        (b.trim(), Some(true))
    } else {
        (t.as_str(), None)
    };
    let (h, m) = match body.split_once([':', '.']) {
        Some((h, m)) if m.len() == 2 => (h.parse::<i8>().ok()?, m.parse::<i8>().ok()?),
        Some(_) => return None,
        None => (body.parse::<i8>().ok()?, 0),
    };
    let h = match half {
        Some(pm) if (1..=12).contains(&h) => h % 12 + if pm { 12 } else { 0 },
        Some(_) => return None,
        None => h,
    };
    jiff::civil::Time::new(h, m, 0, 0).ok()
}

/// A typed time as `clock` reads it: on the 12-hour clock a time without
/// am/pm from 1 to 12 is either half of the day, for the caller to pick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Typed {
    Exact(jiff::civil::Time),
    Either {
        am: jiff::civil::Time,
        pm: jiff::civil::Time,
    },
}

pub fn read(text: &str, clock: Clock) -> Option<Typed> {
    let t = text.trim().to_lowercase();
    let bare = !t.ends_with("am") && !t.ends_with("pm");
    let exact = parse(&t)?;
    let h = exact.hour();
    if clock == Clock::H24 || !bare || !(1..=12).contains(&h) || t.starts_with('0') {
        return Some(Typed::Exact(exact));
    }
    let at = |h: i8| jiff::civil::Time::new(h, exact.minute(), 0, 0).ok();
    Some(Typed::Either {
        am: at(h % 12)?,
        pm: at(h % 12 + 12)?,
    })
}

fn twelve(hour: i8) -> i8 {
    match hour % 12 {
        0 => 12,
        h => h,
    }
}

fn half(hour: i8) -> &'static str {
    if hour < 12 { "am" } else { "pm" }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_clocks() {
        assert_eq!(Clock::H24.time(9, 5), "09:05");
        assert_eq!(Clock::H12.time(0, 30), "12:30 am");
        assert_eq!(Clock::H12.time(12, 0), "12:00 pm");
        assert_eq!(Clock::H12.time(23, 59), "11:59 pm");
        assert_eq!(Clock::H12.hour(13), "1 pm");
        assert_eq!(Clock::H24.hour(7), "07:00");
        assert_eq!(Clock::from_setting("12h"), Clock::H12);
        assert_eq!(Clock::from_setting("??"), Clock::H24);
        let t = |h, m| Some(jiff::civil::Time::new(h, m, 0, 0).unwrap());
        assert_eq!(parse("14:30"), t(14, 30));
        assert_eq!(parse(" 2:30 PM "), t(14, 30));
        assert_eq!(parse("2pm"), t(14, 0));
        assert_eq!(parse("12 am"), t(0, 0));
        assert_eq!(parse("9"), t(9, 0));
        assert_eq!(parse("13pm"), None);
        assert_eq!(parse("9:5"), None);
        assert_eq!(parse("25:00"), None);
        let tt = |h, m| jiff::civil::Time::new(h, m, 0, 0).unwrap();
        assert_eq!(read("5", Clock::H24), Some(Typed::Exact(tt(5, 0))));
        assert_eq!(
            read("5:30", Clock::H12),
            Some(Typed::Either {
                am: tt(5, 30),
                pm: tt(17, 30)
            })
        );
        assert_eq!(read("5 pm", Clock::H12), Some(Typed::Exact(tt(17, 0))));
        assert_eq!(read("17:00", Clock::H12), Some(Typed::Exact(tt(17, 0))));
    }
}
