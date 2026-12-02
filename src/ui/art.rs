//! The illustrations over the event card (`calzero::view::art`), built in.
//!
//! A picture is in memory only while a card shows it: decoded (RAM) and in
//! the window's sprite atlas (VRAM) when first drawn, both dropped once a
//! frame no longer draws it ([`Shown`]). The pictures are 2x the card's
//! size (760 px wide, `tools/dev/event-art.sh` from `assets/events/source/`),
//! so a Retina screen gets a pixel each and they share atlas pages.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use calzero::view::art::Art;
use gpui_kit::{App, Image, ImageFormat, Window};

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

/// The pictures a frame draws, and those the frame before drew: what the
/// last frame no longer draws is released.
#[derive(Default)]
pub struct Shown {
    drawn: RefCell<Vec<Arc<Image>>>,
    before: Vec<Arc<Image>>,
}

impl Shown {
    /// `image` is drawn in this frame.
    pub fn drawn(&self, image: &Arc<Image>) {
        let mut drawn = self.drawn.borrow_mut();
        if !drawn.iter().any(|i| i.id() == image.id()) {
            drawn.push(image.clone());
        }
    }

    /// The frame is built: a picture the frame before drew and this one
    /// does not leaves the atlas and the asset cache. Decoding it again,
    /// should a card show it later, takes a few milliseconds.
    pub fn end_frame(&mut self, window: &mut Window, cx: &mut App) {
        let now = std::mem::take(self.drawn.get_mut());
        for gone in std::mem::replace(&mut self.before, now) {
            if self.before.iter().any(|i| i.id() == gone.id()) {
                continue;
            }
            if let Some(render) = gone.clone().get_render_image(window, cx) {
                cx.drop_image(render, Some(window));
            }
            gone.remove_asset(cx);
        }
    }

    /// The pictures still held (the last frame's).
    #[cfg(test)]
    pub fn held(&self) -> Vec<u64> {
        self.before.iter().map(|i| i.id()).collect()
    }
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
