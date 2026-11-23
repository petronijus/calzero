//! The illustrations over the event card (`calzero::view::art`), built in.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use calzero::view::art::Art;
use gpui_kit::{Image, ImageFormat};

macro_rules! pictures {
    ($($name:literal),* $(,)?) => {
        [$(($name, include_bytes!(concat!("../../assets/events/", $name, ".webp")) as &[u8])),*]
    };
}

#[rustfmt::skip]
const PICTURES: [(&str, &[u8]); 42] = pictures![
    "birthday",
    "wedding",
    "christmas",
    "flight",
    "train",
    "hotel",
    "vacation",
    "holiday",
    "concert",
    "theatre",
    "cinema",
    "gig",
    "museum",
    "yoga",
    "gym",
    "run",
    "bike",
    "ski",
    "swim",
    "ball",
    "hike",
    "dentist",
    "doctor",
    "haircut",
    "pet",
    "cleaning",
    "home",
    "shopping",
    "bill",
    "car",
    "cooking",
    "coffee",
    "drinks",
    "dinner",
    "party",
    "family",
    "learn",
    "reading",
    "interview",
    "launch",
    "focus",
    "office",
];

/// The picture of `art`; decoded off the UI thread when first drawn.
pub fn picture(art: Art) -> Option<Arc<Image>> {
    static MADE: OnceLock<HashMap<&str, Arc<Image>>> = OnceLock::new();
    MADE.get_or_init(|| {
        PICTURES
            .iter()
            .map(|(name, bytes)| {
                let image = Image::from_bytes(ImageFormat::Webp, bytes.to_vec());
                (*name, Arc::new(image))
            })
            .collect()
    })
    .get(art.name())
    .cloned()
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_illustration_has_a_picture() {
        for art in calzero::view::art::all() {
            let image = super::picture(art).unwrap_or_else(|| panic!("{}", art.name()));
            assert!(image.bytes().starts_with(b"RIFF"), "{}", art.name());
        }
    }
}
