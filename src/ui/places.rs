//! Address suggestions under the event card's location field, from
//! Mapy.com (`calzero::places`).
//!
//! Typing asks, after a short pause and off the UI thread; the newest
//! question wins (a newer one drops the task of the older). `↑`/`↓`
//! choose, `Enter` puts the chosen place in the field and saves it, `Esc`
//! closes the list (and, with no list, leaves the field). A click on a
//! suggestion keeps the keyboard in the field, so the typed fragment is
//! never saved on the way. Without a Mapy.com key in the build, nothing
//! is asked and the field works as before.

use std::time::Duration;

use calzero::places::{self, Place, Suggestions};
use calzero::view::selection::EventKey;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::panel::Field;
use super::style::Palette;

/// The key context around the location field.
pub const LOCATION_FIELD_CONTEXT: &str = "LocationField";

/// How long typing pauses before it is asked about.
const PAUSE: Duration = Duration::from_millis(180);

/// The suggestions' state of one event card.
#[derive(Default)]
pub struct PlaceField {
    /// The suggestions shown, while there are any.
    pub list: Option<Suggestions>,
    /// Why the last question got no answer, shown under the field.
    pub failed: Option<String>,
    /// The newest question; an answer to an older one is dropped.
    asked: u64,
    _ask: Option<Task<()>>,
}

impl PlaceField {
    /// Nothing open, nothing on its way.
    pub fn close(&mut self) {
        self.list = None;
        self.failed = None;
        self._ask = None;
    }
}

impl CalendarView {
    /// The location field changed: ask about it after a pause.
    pub(super) fn location_typed(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &mut self.panel else {
            return;
        };
        let typed = p.location.read(cx).value().trim().to_owned();
        let f = &mut p.places;
        f.asked += 1;
        let (Some(key), Some(query)) = (places::API_KEY, places::query_of(&typed)) else {
            f.close();
            cx.notify();
            return;
        };
        let asked = f.asked;
        let event = p.key.clone();
        let lang = places::user_language();
        f._ask = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(PAUSE).await;
            let answer = places::suggest(key, &query, lang).await;
            let _ = this.update(cx, |v, cx| v.places_answered(&event, asked, answer, cx));
        }));
    }

    /// An answer arrived: shown when it answers the newest question of
    /// the card it was asked in.
    pub(super) fn places_answered(
        &mut self,
        event: &EventKey,
        asked: u64,
        answer: Result<Vec<Place>, places::Error>,
        cx: &mut Context<Self>,
    ) {
        let Some(p) = self.panel.as_mut().filter(|p| &p.key == event) else {
            return;
        };
        let f = &mut p.places;
        if f.asked != asked {
            return;
        }
        f._ask = None;
        match answer {
            Ok(found) => {
                f.list = (!found.is_empty()).then(|| Suggestions::new(found));
                f.failed = None;
            }
            Err(why) => {
                f.list = None;
                f.failed = Some(why.to_string());
            }
        }
        cx.notify();
    }

    /// `↑`/`↓` in the location field: through the list; with none, the
    /// keys go on to the field.
    pub(super) fn place_step(&mut self, by: isize, cx: &mut Context<Self>) {
        let stepped = self
            .panel
            .as_mut()
            .and_then(|p| p.places.list.as_mut())
            .is_some_and(|list| list.step(by));
        if stepped {
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    /// `Esc` in the location field: the list closes; with no list, the
    /// key goes on to the field (and out of it, as everywhere in the card).
    pub(super) fn place_escape(&mut self, cx: &mut Context<Self>) {
        match &mut self.panel {
            Some(p) if p.places.list.is_some() || p.places.failed.is_some() => {
                p.places.close();
                cx.notify();
            }
            _ => cx.propagate(),
        }
    }

    /// The chosen suggestion goes into the field (before `Enter` saves
    /// it); the list closes either way.
    pub(super) fn take_place(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &mut self.panel else {
            return;
        };
        let chosen = p
            .places
            .list
            .as_ref()
            .and_then(|l| l.chosen())
            .map(Place::text);
        p.places.close();
        // `set_value` sends no `Change`: the place is not asked about.
        if let Some(text) = chosen {
            let field = p.location.clone();
            field.update(cx, |s, cx| s.set_value(text, window, cx));
        }
        cx.notify();
    }

    /// A click on suggestion `i`: taken and saved, the keyboard back in
    /// the card.
    fn pick_place(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(list) = self.panel.as_mut().and_then(|p| p.places.list.as_mut()) {
            list.at = Some(i);
        }
        self.take_place(window, cx);
        self.commit_field(Field::Location, window, cx);
        if let Some(p) = &self.panel
            && self.ask.is_none()
        {
            window.focus(&p.focus.clone(), cx);
        }
    }
}

/// The suggestions (or why there are none) under the location field.
pub fn list(view: &CalendarView, p: &Palette, cx: &mut Context<CalendarView>) -> Option<Div> {
    let f = &view.panel.as_ref()?.places;
    if let Some(why) = &f.failed {
        return Some(
            div()
                .pl(px(26.0))
                .text_color(p.muted)
                .text_size(px(11.0))
                .child(format!("No suggestions: {why}")),
        );
    }
    let s = f.list.as_ref()?;
    let rows = s.places.iter().enumerate().map(|(i, place)| {
        div()
            .id(("place", i))
            .debug_selector(move || format!("place-{i}"))
            .flex()
            .items_baseline()
            .gap_2()
            .px_2()
            .py(px(3.0))
            .cursor_pointer()
            .hover(|e| e.bg(p.hover))
            .when(s.at == Some(i), |e| e.bg(p.selection))
            // The field keeps the keyboard: its fragment is not saved on
            // the way (a blur would save it).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                    v.pick_place(i, window, cx);
                }),
            )
            .child(div().flex_none().child(place.name.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_color(p.muted)
                    .child(place.location.clone().unwrap_or_default()),
            )
            .child(
                div()
                    .flex_none()
                    .text_color(p.faint)
                    .text_size(px(10.0))
                    .child(place.label.clone()),
            )
    });
    Some(
        div()
            .ml(px(26.0))
            .flex()
            .flex_col()
            .border_1()
            .border_color(p.border)
            .rounded(px(4.0))
            .children(rows)
            .child(
                div()
                    .px_2()
                    .py(px(2.0))
                    .text_color(p.faint)
                    .text_size(px(10.0))
                    .child("↑↓ choose · Enter takes · Esc closes · Mapy.com"),
            ),
    )
}
