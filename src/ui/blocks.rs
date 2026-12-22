//! A day column's event blocks as one element.
//!
//! As elements of their own (three to five each, laid out by GPUI on every
//! frame) the blocks were most of what scrolling a full week cost. Here a
//! block is a few painted shapes: nothing is laid out, a text is shaped
//! only when it, its width or its look changes, and what is out of sight
//! is skipped. The mouse finds a block by its hitbox, as with elements.

use calzero::layout::Placement;
use calzero::view::edit::Grip;
use calzero::view::selection::EventKey;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style;

/// Between two blocks side by side.
const GAP_PX: f32 = 2.0;
/// Between a block's edge and its text.
const PAD_PX: f32 = 4.0;
/// How far into a block its start and end are gripped, and the least
/// height that leaves room for it.
const GRIP_PX: f32 = 5.0;
const GRIPPED_FROM_PX: f32 = 12.0;

/// One event's block: where it sits in the column and how it looks.
pub struct Block {
    pub key: EventKey,
    /// From the column's top.
    pub top: f32,
    pub height: f32,
    /// Its share of the column's width.
    pub placement: Placement,
    pub fill: Hsla,
    pub edge: Hsla,
    pub edge_px: f32,
    pub dashed: bool,
    /// A shadow parts it from the block under it.
    pub raised: bool,
    pub opacity: f32,
    /// The event goes on across midnight: a square end, not gripped.
    pub from_previous_day: bool,
    pub into_next_day: bool,
    pub words: Words,
}

/// A block's text: the title and, quieter, the time.
#[derive(Clone, PartialEq)]
pub struct Words {
    pub text: SharedString,
    /// Where the title ends in `text`.
    pub title_end: usize,
    /// As many lines as it takes, or one.
    pub wraps: bool,
    pub struck: bool,
    pub color: Hsla,
    pub quiet: Hsla,
}

/// The blocks of one column, over all of it.
pub struct Blocks {
    id: ElementId,
    view: WeakEntity<CalendarView>,
    blocks: Vec<Block>,
}

impl Blocks {
    pub fn new(
        id: impl Into<ElementId>,
        view: WeakEntity<CalendarView>,
        blocks: Vec<Block>,
    ) -> Self {
        Self {
            id: id.into(),
            view,
            blocks,
        }
    }
}

/// What every text of the column shares; another one shapes them all anew.
#[derive(Clone, PartialEq)]
struct Type {
    style: TextStyle,
    size: Pixels,
    scale: f32,
}

/// A text as it was last shaped.
struct Shaped {
    words: Words,
    opacity: f32,
    width: Pixels,
    lines: Vec<WrappedLine>,
}

/// Kept from frame to frame, by the block's place in the column.
#[derive(Default)]
struct Kept {
    of: Option<Type>,
    texts: Vec<Option<Shaped>>,
}

/// A block in sight, in window coordinates.
pub struct Seen {
    index: usize,
    bounds: Bounds<Pixels>,
    text: Bounds<Pixels>,
    hitbox: Hitbox,
    /// The strips that move its start and its end.
    grips: Vec<(Grip, Hitbox)>,
}

/// A block's rectangles on whole device pixels, by the rules GPUI's layout
/// has for boxes (`taffy.rs`: given lengths are rounded first, then each
/// edge where it lands), so painted blocks meet the lines around them.
struct Frame {
    /// With the gap to the next block, where the mouse is on it.
    outer: Bounds<Pixels>,
    /// What is drawn.
    inner: Bounds<Pixels>,
    text: Bounds<Pixels>,
    /// The room for the text, before rounding.
    text_width: Pixels,
}

fn frame(b: &Block, column: Bounds<Pixels>, scale: f32) -> Frame {
    let round = |v: f32| (v.abs() - 0.5).ceil().copysign(v);
    let length = |v: f32| round(v * scale);
    let snapped = |left: f32, top: f32, right: f32, bottom: f32| {
        Bounds::from_corners(
            point(px(round(left) / scale), px(round(top) / scale)),
            point(px(round(right) / scale), px(round(bottom) / scale)),
        )
    };
    let width = f32::from(column.size.width) * scale;
    let left = f32::from(column.left()) * scale + b.placement.left * width;
    let top = f32::from(column.top()) * scale + length(b.top);
    let (right, bottom) = (left + b.placement.width() * width, top + length(b.height));
    let edge = length(b.edge_px).max(1.0);
    let pad = edge + length(PAD_PX);
    // Never narrower than its edges and the room beside the text: among
    // many at once it reaches over the next.
    let drawn_right = (right - length(GAP_PX)).max(left + 2.0 * pad);
    let text_right = drawn_right - pad;
    Frame {
        outer: snapped(left, top, right, bottom),
        inner: snapped(left, top, drawn_right, bottom),
        text: snapped(
            left + pad,
            top + edge,
            text_right,
            (bottom - edge).max(top + edge),
        ),
        text_width: px((text_right - left - pad) / scale),
    }
}

fn shape(b: &Block, width: Pixels, of: &Type, window: &Window) -> Vec<WrappedLine> {
    let words = &b.words;
    let mut base = of.style.clone();
    base.color = words.color;
    if words.struck {
        base.strikethrough = Some(StrikethroughStyle {
            thickness: px(1.0),
            ..Default::default()
        });
    }
    let run = |len: usize, look: HighlightStyle| {
        let mut run = base.clone().highlight(look).to_run(len);
        run.color = run.color.opacity(b.opacity);
        run
    };
    let runs = [
        run(
            words.title_end,
            HighlightStyle {
                font_weight: Some(FontWeight::MEDIUM),
                ..Default::default()
            },
        ),
        run(
            words.text.len() - words.title_end,
            HighlightStyle {
                color: Some(words.quiet),
                ..Default::default()
            },
        ),
    ];
    window
        .text_system()
        .shape_text(
            words.text.clone(),
            of.size,
            &runs,
            words.wraps.then_some(width),
            None,
        )
        .map(|lines| lines.into_vec())
        .unwrap_or_default()
}

impl Kept {
    /// Shapes the text of block `index` unless it is the one kept.
    fn update(&mut self, index: usize, b: &Block, width: Pixels, window: &Window) {
        let Some(of) = &self.of else { return };
        let slot = &mut self.texts[index];
        if slot
            .as_ref()
            .is_some_and(|s| s.width == width && s.opacity == b.opacity && s.words == b.words)
        {
            return;
        }
        *slot = Some(Shaped {
            words: b.words.clone(),
            opacity: b.opacity,
            width,
            lines: shape(b, width, of, window),
        });
    }
}

impl Element for Blocks {
    type RequestLayoutState = ();
    type PrepaintState = Vec<Seen>;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let style = Style {
            position: Position::Absolute,
            inset: Edges::all(px(0.0).into()),
            ..Default::default()
        };
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        _: &mut App,
    ) -> Vec<Seen> {
        let Some(id) = id else { return Vec::new() };
        let style = window.text_style();
        let of = Type {
            size: style.font_size.to_pixels(window.rem_size()),
            style,
            scale: window.scale_factor(),
        };
        let in_sight = window.content_mask().bounds;
        let blocks = &self.blocks;
        window.with_element_state::<Kept, _>(id, |kept, window| {
            let mut kept = kept.unwrap_or_default();
            if kept.of.as_ref() != Some(&of) {
                kept.texts.clear();
                kept.of = Some(of.clone());
            }
            kept.texts.resize_with(blocks.len(), || None);
            let mut seen = Vec::new();
            for (index, b) in blocks.iter().enumerate() {
                let f = frame(b, bounds, of.scale);
                if !f.outer.union(&f.inner).intersects(&in_sight) {
                    continue;
                }
                kept.update(index, b, f.text_width, window);
                // A click on an event is the event's, never a new one; the
                // wheel still scrolls the grid under it.
                let hitbox = window.insert_hitbox(f.outer, HitboxBehavior::BlockMouseExceptScroll);
                let mut grips = Vec::new();
                if b.height >= GRIPPED_FROM_PX {
                    let strip = size(f.outer.size.width, px(GRIP_PX));
                    let mut grip = |at: Pixels, grip: Grip| {
                        let strip = Bounds::new(point(f.outer.left(), at), strip);
                        let hitbox = window.insert_hitbox(strip, HitboxBehavior::Normal);
                        grips.push((grip, hitbox));
                    };
                    if !b.from_previous_day {
                        grip(f.outer.top(), Grip::Start);
                    }
                    if !b.into_next_day {
                        grip(f.outer.bottom() - px(GRIP_PX), Grip::End);
                    }
                }
                seen.push(Seen {
                    index,
                    bounds: f.inner,
                    text: f.text,
                    hitbox,
                    grips,
                });
            }
            (seen, kept)
        })
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        seen: &mut Vec<Seen>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let Some(id) = id else { return };
        window.with_element_state::<Kept, _>(id, |kept, window| {
            let kept = kept.unwrap_or_default();
            for s in seen.iter() {
                let text = kept.texts.get(s.index).and_then(Option::as_ref);
                paint_block(&self.blocks[s.index], s, text, window, cx);
            }
            ((), kept)
        });
        self.listen(std::mem::take(seen), window);
    }
}

fn paint_block(b: &Block, seen: &Seen, text: Option<&Shaped>, window: &mut Window, cx: &mut App) {
    let bounds = seen.bounds;
    let end = |cut: bool| px(if cut { 0.0 } else { style::RADIUS_PX });
    let (top, bottom) = (end(b.from_previous_day), end(b.into_next_day));
    let corners = Corners {
        top_left: top,
        top_right: top,
        bottom_left: bottom,
        bottom_right: bottom,
    }
    .clamp_radii_for_quad_size(bounds.size);
    if b.raised {
        window.paint_drop_shadows(bounds, corners, &shadow(b.opacity));
    }
    window.paint_quad(fill(bounds, b.fill.opacity(b.opacity)).corner_radii(corners));
    if let Some(text) = text {
        let edge = px(b.edge_px);
        let mask = ContentMask {
            bounds: Bounds::from_corners(
                bounds.origin + point(edge, edge),
                bounds.bottom_right() - point(edge, edge),
            ),
        };
        let line_height = window.pixel_snap(px(style::LINE_PX));
        window.with_content_mask(Some(mask), |window| {
            let mut origin = seen.text.origin;
            for line in &text.lines {
                // A line that cannot be drawn leaves the block without it.
                let _ = line.paint(
                    origin,
                    line_height,
                    TextAlign::Left,
                    Some(seen.text),
                    window,
                    cx,
                );
                origin.y += line.size(line_height).height;
            }
        });
    }
    let style = if b.dashed {
        BorderStyle::Dashed
    } else {
        BorderStyle::Solid
    };
    window.paint_quad(quad(
        bounds,
        corners,
        transparent_black(),
        px(b.edge_px),
        b.edge.opacity(b.opacity),
        style,
    ));
}

/// The `shadow_sm` of the styled elements.
fn shadow(opacity: f32) -> [BoxShadow; 2] {
    let color = hsla(0.0, 0.0, 0.0, 0.1).opacity(opacity);
    [
        BoxShadow::new(px(0.0), px(1.0), color).blur_radius(px(3.0)),
        BoxShadow::new(px(0.0), px(1.0), color)
            .blur_radius(px(2.0))
            .spread_radius(px(-1.0)),
    ]
}

impl Blocks {
    /// The mouse on the blocks in sight: a press selects and starts a drag
    /// (its edges move the start and the end, the body moves it), a move
    /// says which event the mouse is over.
    fn listen(&mut self, seen: Vec<Seen>, window: &mut Window) {
        for s in &seen {
            for (_, hitbox) in &s.grips {
                window.set_cursor_style(CursorStyle::ResizeUpDown, hitbox);
            }
        }
        // Topmost first: the last painted.
        let seen: std::rc::Rc<[(EventKey, Seen)]> = seen
            .into_iter()
            .rev()
            .map(|s| (self.blocks[s.index].key.clone(), s))
            .collect();
        let (view, pressed) = (self.view.clone(), seen.clone());
        window.on_mouse_event(move |e: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || e.button != MouseButton::Left {
                return;
            }
            let Some((key, s)) = pressed.iter().find(|(_, s)| s.hitbox.is_hovered(window)) else {
                return;
            };
            let grip = s
                .grips
                .iter()
                .rev()
                .find(|(_, hitbox)| hitbox.is_hovered(window))
                .map_or(Grip::Move, |(grip, _)| *grip);
            view.update(cx, |v, cx| {
                v.event_press(key.clone(), e, window, cx);
                v.start_event_drag(key.clone(), grip, e);
            })
            .ok();
            cx.stop_propagation();
        });
        let view = self.view.clone();
        window.on_mouse_event(move |_: &MouseMoveEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble {
                return;
            }
            // The empty grid around them clears it (`event_hover(None, …)`).
            if let Some((key, _)) = seen.iter().find(|(_, s)| s.hitbox.is_hovered(window)) {
                view.update(cx, |v, cx| v.event_hover(Some(key), cx)).ok();
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use calzero::store::CalendarKey;

    // By name: a glob would bring in GPUI's own `test`.
    use super::{Block, Words, frame};
    use calzero::layout::Placement;
    use calzero::view::selection::EventKey;
    use gpui_kit::{Bounds, Pixels, point, px, size, transparent_black};

    /// A block of `left..right` of the column, 100.25 px down, 40.5 px high.
    fn block(left: f32, right: f32) -> Block {
        let color = transparent_black();
        Block {
            key: EventKey {
                cal: CalendarKey::from_number(1),
                id: "e".to_owned(),
            },
            top: 100.25,
            height: 40.5,
            placement: Placement {
                left,
                right,
                lane: 0,
                span_lanes: 1,
                lanes: 1,
                depth: 0,
            },
            fill: color,
            edge: color,
            edge_px: 1.0,
            dashed: false,
            raised: false,
            opacity: 1.0,
            from_previous_day: false,
            into_next_day: false,
            words: Words {
                text: "e".into(),
                title_end: 1,
                wraps: false,
                struck: false,
                color,
                quiet: color,
            },
        }
    }

    fn column() -> Bounds<Pixels> {
        Bounds::new(point(px(50.0), px(-20.0)), size(px(101.0), px(960.0)))
    }

    #[test]
    fn a_block_ends_a_gap_before_its_share_and_its_text_inside_the_edges() {
        let f = frame(&block(0.0, 1.0), column(), 1.0);
        assert_eq!(
            f.outer,
            Bounds::from_corners(point(px(50.0), px(80.0)), point(px(151.0), px(120.0)))
        );
        assert_eq!(f.inner.right(), px(149.0));
        assert_eq!(
            f.text,
            Bounds::from_corners(point(px(55.0), px(81.0)), point(px(144.0), px(119.0)))
        );
        assert_eq!(f.text_width, px(89.0));
    }

    #[test]
    fn blocks_side_by_side_share_an_edge_on_a_whole_device_pixel() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let (a, b) = (
                frame(&block(0.0, 1.0 / 3.0), column(), scale),
                frame(&block(1.0 / 3.0, 1.0), column(), scale),
            );
            assert_eq!(a.outer.right(), b.outer.left(), "at {scale}");
            let device = f32::from(b.outer.left()) * scale;
            assert!(
                (device - device.round()).abs() < 1e-3,
                "{device} at {scale}"
            );
        }
    }

    #[test]
    fn a_sliver_of_a_block_keeps_its_edges_and_no_room_for_text() {
        let f = frame(&block(0.5, 0.52), column(), 2.0);
        assert_eq!(f.inner.size.width, px(10.0));
        assert_eq!(f.text_width, px(0.0));
        // The mouse finds it only within its own share.
        assert!(f.outer.size.width < px(3.0));
    }
}
