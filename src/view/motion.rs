//! How overlays move: each kind's durations, where it is drawn part of
//! the way in or out, and how far a leaving one has gone. The window
//! (`ui::motion`) only applies it.

use std::time::Duration;

/// How an overlay moves.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// A dialog over the views: fades in rising a little, fades out.
    Dialog,
    /// A menu or small box: a shorter, smaller [`Kind::Dialog`].
    Menu,
    /// A card beside an event: fades in from a little to the right.
    Card,
    /// A column of this width docked at the window's right edge: slides
    /// in from the edge and back out over it.
    Drawer(f32),
}

/// Where an overlay is drawn: moved by `dx`, `dy` pixels from its place,
/// at `opacity`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Placement {
    pub dx: f32,
    pub dy: f32,
    pub opacity: f32,
}

impl Kind {
    /// How long it takes to come in.
    pub fn enter(self) -> Duration {
        Duration::from_millis(match self {
            Kind::Menu => 110,
            Kind::Dialog | Kind::Card => 150,
            Kind::Drawer(_) => 200,
        })
    }

    /// How long it takes to go: shorter than coming in, a closed thing
    /// should get out of the way.
    pub fn exit(self) -> Duration {
        Duration::from_millis(match self {
            Kind::Menu => 80,
            Kind::Dialog | Kind::Card => 110,
            Kind::Drawer(_) => 160,
        })
    }

    /// Where it is when `shown` (0 hidden, 1 in place; clamped).
    pub fn place(self, shown: f32) -> Placement {
        let shown = shown.clamp(0.0, 1.0);
        let hidden = 1.0 - shown;
        let (dx, dy, opacity) = match self {
            Kind::Dialog => (0.0, 6.0 * hidden, shown),
            Kind::Menu => (0.0, 3.0 * hidden, shown),
            Kind::Card => (14.0 * hidden, 0.0, shown),
            // Opaque most of the way: a drawer that fades the whole way
            // reads as a flash, not a movement.
            Kind::Drawer(width) => (width * hidden, 0.0, (shown * 2.5).min(1.0)),
        };
        Placement { dx, dy, opacity }
    }

    /// How much of a leaving overlay is still shown `elapsed` after it
    /// closed: 1 at once, falling slowly first and quickly last; `None`
    /// once it is gone.
    pub fn leaving(self, elapsed: Duration) -> Option<f32> {
        let progress = elapsed.as_secs_f32() / self.exit().as_secs_f32();
        (progress < 1.0).then_some(1.0 - progress * progress)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Kind; 4] = [Kind::Dialog, Kind::Menu, Kind::Card, Kind::Drawer(360.0)];

    #[test]
    fn in_place_when_shown_and_off_when_hidden() {
        for kind in ALL {
            let at = kind.place(1.0);
            assert_eq!((at.dx, at.dy, at.opacity), (0.0, 0.0, 1.0), "{kind:?}");
        }
        assert_eq!(Kind::Drawer(360.0).place(0.0).dx, 360.0, "off the edge");
        assert_eq!(Kind::Dialog.place(0.0).opacity, 0.0);
        assert_eq!(Kind::Card.place(-1.0), Kind::Card.place(0.0), "clamped");
    }

    #[test]
    fn a_drawer_is_opaque_most_of_the_way() {
        assert_eq!(Kind::Drawer(360.0).place(0.5).opacity, 1.0);
        assert!(Kind::Drawer(360.0).place(0.2).opacity < 1.0);
    }

    #[test]
    fn leaving_starts_whole_and_ends_gone() {
        for kind in ALL {
            assert_eq!(kind.leaving(Duration::ZERO), Some(1.0), "{kind:?}");
            assert_eq!(kind.leaving(kind.exit()), None, "{kind:?}");
            let half = kind.leaving(kind.exit() / 2).expect("still leaving");
            assert!(half > 0.5, "slow to start: {half}");
            assert!(kind.exit() < kind.enter(), "{kind:?} leaves faster");
        }
    }
}
