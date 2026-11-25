//! Motion: dialogs, menus and panels fade and slide in when they open and
//! out when they close.
//!
//! Opening needs no help: [`CalendarView::present`] wraps an open
//! overlay in an animation that starts the first frame it is drawn.
//! Closing does: an overlay's state is an `Option` on the view, and the
//! frame after it is taken there is nothing left to draw. So whatever
//! closes an overlay hands its state to [`CalendarView::depart`], which
//! keeps it in [`Departures`] for the length of the exit. While it is
//! there, `present` puts it back for the one call that draws it, takes it
//! out again and draws the result fading away under the same element id,
//! so the overlay keeps its element state (a panel its scroll position)
//! on the way out.
//!
//! A leaving copy does nothing: [`Leave::leave`] ends its loads and its
//! fields' subscriptions when it closes, as dropping it did, so no answer
//! meant for it lands in an overlay opened since; and an occluding block
//! over where it was drawn keeps clicks from its handlers.
//!
//! The view never waits for any of it: the overlay is closed the moment
//! it is taken, the keyboard is already wherever the close sent it, and
//! the leaving copy takes no clicks. Motion is off with the preference
//! (Settings, "Animations") or when GPUI is told to reduce motion, as the
//! headless tests do; overlays then come and go in one frame.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

pub use calzero::view::motion::Kind;

use gpui_kit::*;

use super::calendar::CalendarView;

/// The overlays on their way out.
#[derive(Default)]
pub struct Departures {
    pub accounts: Option<Gone<calzero::view::accounts::AccountsDialog>>,
    pub zones: Option<Gone<usize>>,
    pub picker: Option<Gone<super::zones::Picker>>,
    pub go_to: Option<Gone<Entity<gpui_kit::component::input::InputState>>>,
    pub draft: Option<Gone<super::draft::Draft>>,
    pub ask: Option<Gone<super::ask::Ask>>,
    pub panel: Option<Gone<super::panel::EventPanel>>,
    pub side: Option<Gone<super::people::Side>>,
    pub menu: Option<Gone<super::menu::EventMenu>>,
    pub commands: Option<Gone<super::commands::CommandMenu>>,
    pub search: Option<Gone<super::search::EventSearch>>,
    pub quick_add: Option<Gone<super::quickadd::QuickAddBox>>,
    pub settings: Option<Gone<super::settings::SettingsDialog>>,
    pub inbox: Option<Gone<super::inbox::InboxDialog>>,
    pub away: Option<Gone<super::away::AwayDialog>>,
    pub about: Option<Gone<super::about::AboutDialog>>,
    /// Where each overlay was last drawn, by its animation id: the area a
    /// leaving copy keeps clicks from.
    drawn: HashMap<&'static str, Rc<Cell<Option<Bounds<Pixels>>>>>,
}

/// What a closed overlay stops doing as it starts to leave: whatever it
/// was waiting for (a load, an input's events) ends now, as if it were
/// dropped. Only drawing goes on.
pub trait Leave {
    fn leave(&mut self) {}
}

impl Leave for usize {}
impl Leave for Entity<gpui_kit::component::input::InputState> {}
impl Leave for calzero::view::accounts::AccountsDialog {}
impl Leave for super::ask::Ask {}
impl Leave for super::menu::EventMenu {}
impl Leave for super::inbox::InboxDialog {}

/// A closed overlay's state, and when it closed.
pub struct Gone<T> {
    state: T,
    since: Instant,
}

/// Where a closed overlay keeps its state while it leaves.
pub type Slot<T> = fn(&mut Departures) -> &mut Option<Gone<T>>;

impl CalendarView {
    /// Overlays move: the preference is on and GPUI is not told to reduce
    /// motion.
    pub(super) fn animates(&self, cx: &App) -> bool {
        self.prefs.motion && !cx.reduce_motion()
    }

    /// A closed overlay's `state`, kept while it leaves. Without motion
    /// it is dropped here.
    pub(super) fn depart<T: Leave>(&mut self, slot: Slot<T>, mut state: T, cx: &App) {
        state.leave();
        if self.animates(cx) {
            *slot(&mut self.departures) = Some(Gone {
                state,
                since: cx.background_executor().now(),
            });
        }
    }

    /// An overlay, drawn by `render` from the state in `live`: moving in
    /// while it is open, moving out while its closed state is in `slot`
    /// (see the module's documentation). `id` names its animation and
    /// must be unique among the overlays.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn present<T>(
        &mut self,
        id: &'static str,
        live: fn(&mut Self) -> &mut Option<T>,
        slot: Slot<T>,
        kind: fn(&Self) -> Kind,
        render: impl FnOnce(&mut Self, &mut Window, &mut Context<Self>) -> Option<AnyElement>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.animates(cx) {
            *slot(&mut self.departures) = None;
            return render(self, window, cx);
        }
        let drawn = self.departures.drawn.entry(id).or_default().clone();
        if live(self).is_some() {
            // Opened again on its way out: the open one is what counts.
            *slot(&mut self.departures) = None;
            let element = render(self, window, cx)?;
            return Some(wrap(element, id, kind(self), drawn, None));
        }
        let gone = slot(&mut self.departures).take()?;
        let since = gone.since;
        *live(self) = Some(gone.state);
        let kind = kind(self);
        let elapsed = cx
            .background_executor()
            .now()
            .saturating_duration_since(since);
        let shown = kind.leaving(elapsed);
        let element = shown.and_then(|_| render(self, window, cx));
        let state = live(self).take().expect("put back above");
        let shown = shown?;
        *slot(&mut self.departures) = Some(Gone { state, since });
        window.request_animation_frame();
        element.map(|e| wrap(e, id, kind, drawn, Some(shown)))
    }
}

/// `element` in a full-window wrapper that moves it: in from hidden under
/// the animation `id`, its bounds noted in `drawn` each frame; `leaving`,
/// at that much shown, under a block that takes the clicks where it was
/// last drawn (and nowhere else: the views around it work on).
fn wrap(
    element: AnyElement,
    id: &'static str,
    kind: Kind,
    drawn: Rc<Cell<Option<Bounds<Pixels>>>>,
    leaving: Option<f32>,
) -> AnyElement {
    let shown = leaving.unwrap_or(1.0);
    let block = leaving.and(drawn.get()).map(|b| {
        div()
            .absolute()
            .left(b.origin.x)
            .top(b.origin.y)
            .w(b.size.width)
            .h(b.size.height)
            .occlude()
    });
    let moving = div()
        .absolute()
        .inset_0()
        .child(element)
        .on_children_prepainted(move |bounds, _, _| drawn.set(bounds.first().copied()))
        .with_animation(
            id,
            Animation::new(kind.enter()).with_easing(ease_out_quint()),
            move |d, t| {
                let at = kind.place(t * shown);
                d.top(px(at.dy))
                    .bottom(px(-at.dy))
                    .left(px(at.dx))
                    .right(px(-at.dx))
                    .opacity(at.opacity)
            },
        );
    match block {
        // No id on the outer box: the moving one keeps its element state.
        Some(block) => div()
            .absolute()
            .inset_0()
            .child(moving)
            .child(block)
            .into_any_element(),
        None => moving.into_any_element(),
    }
}
