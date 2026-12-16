//! The emoji beside a title, of a new event and in the event card: a
//! button in the title's field, and the picker it opens under it.
//!
//! The emoji is the start of the event's title at Google
//! (`calzero::view::emoji`). `Alt+E` in the title opens the picker (`E U`
//! on a selected event), typing searches, the arrows walk, `Enter` takes
//! one, `Backspace` with nothing typed takes the emoji off, `Esc` leaves it
//! as it was.

use calzero::view::emoji::{self, At, Row, Step};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::draft::DraftField;
use super::panel::{Field, PANEL_PX};
use super::style::{self, palette};
use super::widgets;

/// The key context around the picker.
pub const EMOJI_CONTEXT: &str = "EmojiPick";

/// Whose title.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TitleOf {
    Draft,
    Card,
}

impl TitleOf {
    /// How many emoji fit beside each other.
    fn columns(self) -> usize {
        let room = match self {
            TitleOf::Draft => widgets::DIALOG_PX,
            TitleOf::Card => PANEL_PX,
        };
        // Less the paddings and the list's own border.
        ((room - 36.0) / style::PICK_EMOJI_PX) as usize
    }
}

/// The open picker.
pub struct EmojiPick {
    pub of: TitleOf,
    pub search: Entity<InputState>,
    rows: Vec<Row>,
    at: At,
    scroll: UniformListScrollHandle,
    _subscription: Subscription,
}

impl CalendarView {
    /// The picker of `of`'s title, the keyboard in its search; open, it
    /// closes.
    pub(super) fn toggle_emoji(
        &mut self,
        of: TitleOf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.emoji_pick_of(of, window, cx).is_some() {
            self.close_emoji(window, cx);
            return;
        }
        let there = match of {
            TitleOf::Draft => self.draft.is_some(),
            TitleOf::Card => self.panel.as_ref().is_some_and(|p| p.target.is_ok()),
        };
        if !there {
            return;
        }
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search emoji"));
        let subscription = cx.subscribe_in(
            &search,
            window,
            |v, search, e: &InputEvent, window, cx| match e {
                InputEvent::Change => v.emoji_searched(cx),
                InputEvent::PressEnter { .. } => v.emoji_enter(window, cx),
                // The keyboard went elsewhere: so does the picker.
                InputEvent::Blur => v.emoji_left(search, window, cx),
                _ => {}
            },
        );
        search.update(cx, |s, cx| s.focus(window, cx));
        self.emoji_pick = Some(EmojiPick {
            of,
            search,
            rows: Vec::new(),
            at: (0, 0),
            scroll: UniformListScrollHandle::new(),
            _subscription: subscription,
        });
        self.emoji_searched(cx);
    }

    /// The title with the keyboard (`Alt+E`): the form lies over the card.
    pub(super) fn emoji_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let of = if self.draft.is_some() {
            TitleOf::Draft
        } else {
            TitleOf::Card
        };
        self.toggle_emoji(of, window, cx);
    }

    /// The search lost the keyboard: the picker closes. Not when the whole
    /// window did: the keyboard comes back to the search.
    fn emoji_left(&mut self, search: &Entity<InputState>, window: &Window, cx: &mut Context<Self>) {
        if window.is_window_active() && self.emoji_pick.take_if(|p| p.search == *search).is_some() {
            cx.notify();
        }
    }

    fn emoji_pick_of(&self, of: TitleOf, window: &Window, cx: &App) -> Option<&EmojiPick> {
        self.emoji_pick
            .as_ref()
            .filter(|p| p.of == of && p.search.focus_handle(cx).is_focused(window))
    }

    fn emoji_searched(&mut self, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.emoji_pick {
            p.rows = emoji::rows(
                &p.search.read(cx).value(),
                &self.emoji_recent,
                p.of.columns(),
            );
            p.at = emoji::first(&p.rows, 0).unwrap_or((0, 0));
            p.scroll.scroll_to_item(0, ScrollStrategy::Top);
            cx.notify();
        }
    }

    pub(super) fn emoji_step(&mut self, step: Step, cx: &mut Context<Self>) {
        if let Some(p) = &mut self.emoji_pick {
            p.at = emoji::step(&p.rows, p.at, step);
            p.scroll.scroll_to_item(p.at.0, ScrollStrategy::Center);
            cx.notify();
        }
    }

    /// The list at a part's beginning.
    fn emoji_part(&mut self, title: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = &self.emoji_pick else {
            return;
        };
        let search = p.search.clone();
        search.update(cx, |s, cx| s.set_value("", window, cx));
        self.emoji_searched(cx);
        if let Some(p) = &mut self.emoji_pick
            && let Some(row) = emoji::row_of(&p.rows, title)
        {
            p.at = emoji::first(&p.rows, row).unwrap_or(p.at);
            p.scroll.scroll_to_item_strict(row, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn emoji_enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self
            .emoji_pick
            .as_ref()
            .and_then(|p| emoji::emoji_at(&p.rows, p.at));
        if let Some(e) = chosen {
            self.emoji_set(Some(e), window, cx);
        }
    }

    /// `Backspace` with nothing typed: the title's emoji goes.
    pub(super) fn emoji_remove_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let empty = self
            .emoji_pick
            .as_ref()
            .is_some_and(|p| p.search.read(cx).value().is_empty());
        if empty {
            self.emoji_set(None, window, cx);
        } else {
            cx.propagate();
        }
    }

    /// `emoji` (or none) for the title the picker is of; the card's goes
    /// to Google, as its title does when it is left.
    fn emoji_set(
        &mut self,
        emoji: Option<&'static str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(of) = self.emoji_pick.as_ref().map(|p| p.of) else {
            return;
        };
        let (input, now) = match of {
            TitleOf::Draft => match &mut self.draft {
                Some(d) => (d.input.clone(), &mut d.emoji),
                None => return,
            },
            TitleOf::Card => match &mut self.panel {
                Some(p) => (p.title.clone(), &mut p.emoji),
                None => return,
            },
        };
        let had = std::mem::replace(now, emoji.map(str::to_owned));
        if had.is_none() {
            // One typed at the start of the text makes way for it.
            let text = input.read(cx).value().to_string();
            let rest = emoji::without(&text).to_owned();
            if rest != text {
                input.update(cx, |s, cx| s.set_value(rest, window, cx));
            }
        }
        if let Some(e) = emoji {
            self.emoji_recent.used(e);
            if let Some(library) = &self.library {
                library.want_emoji(self.emoji_recent.clone());
                self.save_settings(cx);
            }
        }
        self.close_emoji(window, cx);
        if of == TitleOf::Card {
            self.commit_field(Field::Title, window, cx);
        }
    }

    /// `Esc`: the picker closes; the keyboard goes back to the title of a
    /// new event, or to the card.
    pub(super) fn close_emoji(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(p) = self.emoji_pick.take() else {
            cx.propagate();
            return;
        };
        match p.of {
            TitleOf::Draft => self.draft_focus(DraftField::Title, window, cx),
            TitleOf::Card => {
                if let Some(p) = &self.panel {
                    window.focus(&p.focus.clone(), cx);
                }
            }
        }
        cx.notify();
    }
}

/// The title's field with its emoji in front.
pub fn title(
    view: &CalendarView,
    of: TitleOf,
    window: &Window,
    cx: &mut Context<CalendarView>,
) -> Option<Div> {
    let p = palette();
    let (input, emoji, editable) = match of {
        TitleOf::Draft => {
            let d = view.draft.as_ref()?;
            (&d.input, d.emoji.clone(), true)
        }
        TitleOf::Card => {
            let c = view.panel.as_ref()?;
            (&c.title, c.emoji.clone(), c.target.is_ok())
        }
    };
    let open = view.emoji_pick_of(of, window, cx).is_some();
    let button = div()
        .id("title-emoji")
        .debug_selector(|| "title-emoji".to_owned())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(style::CONTROL_PX))
        .rounded(px(style::RADIUS_PX))
        .when(open, |e| e.bg(p.selection))
        .child(match emoji {
            Some(e) => div()
                .font_weight(style::EMOJI_WEIGHT)
                .child(e)
                .into_any_element(),
            None => super::panel::icon("face-slightly-smiling", p.muted).into_any_element(),
        })
        .when(editable, |e| {
            e.cursor_pointer().hover(|e| e.bg(p.hover)).on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    w.prevent_default();
                    cx.stop_propagation();
                    v.toggle_emoji(of, w, cx);
                }),
            )
        });
    Some(
        div()
            .key_context("EventTitle")
            .text_size(px(style::TEXT_TITLE_PX))
            .font_weight(FontWeight::SEMIBOLD)
            .child(Input::new(input).pl_1().prefix(button)),
    )
}

/// The open picker of `of`, to draw under its title.
pub fn picker(
    view: &CalendarView,
    of: TitleOf,
    window: &Window,
    cx: &mut Context<CalendarView>,
) -> Option<Div> {
    let pick = view.emoji_pick_of(of, window, cx)?;
    let p = palette();
    let has = match of {
        TitleOf::Draft => view.draft.as_ref()?.emoji.is_some(),
        TitleOf::Card => view.panel.as_ref()?.emoji.is_some(),
    };
    let parts = div().flex().children(emoji::GROUPS.map(|(_, title, icon)| {
        div()
            .font_weight(style::EMOJI_WEIGHT)
            .id(title)
            .flex_1()
            .flex()
            .justify_center()
            .py(px(2.0))
            .rounded(px(style::RADIUS_PX))
            .cursor_pointer()
            .hover(|e| e.bg(p.hover))
            .child(icon)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |v, _, w, cx| {
                    w.prevent_default();
                    cx.stop_propagation();
                    v.emoji_part(title, w, cx);
                }),
            )
    }));
    let list = uniform_list(
        "emoji-list",
        pick.rows.len(),
        cx.processor(
            |v: &mut CalendarView, range: std::ops::Range<usize>, _, cx| {
                let p = palette();
                let Some(pick) = &v.emoji_pick else {
                    return Vec::new();
                };
                range
                    .filter_map(|r| pick.rows.get(r).map(|row| (r, row)))
                    .map(|(r, row)| {
                        let line = div().h(px(style::PICK_EMOJI_PX)).flex().items_center();
                        match row {
                            Row::Title(title) => line
                                .px_1()
                                .text_size(px(style::TEXT_SMALL_PX))
                                .text_color(p.muted)
                                .child(*title),
                            Row::Emoji(cells) => {
                                line.children(cells.iter().enumerate().map(|(c, &e)| {
                                    div()
                                        .id(("emoji", r * 64 + c))
                                        .debug_selector(move || format!("emoji-{r}-{c}"))
                                        .size(px(style::PICK_EMOJI_PX))
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .justify_center()
                                        .rounded(px(style::RADIUS_PX))
                                        .cursor_pointer()
                                        .text_size(px(style::TEXT_EMOJI_PX))
                                        .font_weight(style::EMOJI_WEIGHT)
                                        .line_height(px(style::EMOJI_LINE_PX))
                                        .when(pick.at == (r, c), |d| d.bg(p.selection))
                                        .child(e)
                                        .on_hover(cx.listener(move |v, over: &bool, _, cx| {
                                            if *over && let Some(p) = &mut v.emoji_pick {
                                                p.at = (r, c);
                                                cx.notify();
                                            }
                                        }))
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |v, _, w, cx| {
                                                w.prevent_default();
                                                cx.stop_propagation();
                                                v.emoji_set(Some(e), w, cx);
                                            }),
                                        )
                                }))
                            }
                        }
                    })
                    .collect::<Vec<_>>()
            },
        ),
    )
    .track_scroll(&pick.scroll)
    .h(px(style::EMOJI_LIST_PX));
    let chosen = emoji::emoji_at(&pick.rows, pick.at);
    Some(
        div()
            .debug_selector(|| "emoji-pick".to_owned())
            .key_context(EMOJI_CONTEXT)
            .p_2()
            .flex()
            .flex_col()
            .gap_1()
            .border_1()
            .border_color(p.border)
            .rounded(px(style::RADIUS_PX))
            // A press beside the emoji leaves the keyboard in the search.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|_, _, w, cx| {
                    w.prevent_default();
                    cx.stop_propagation();
                }),
            )
            .child(Input::new(&pick.search))
            .child(parts)
            .child(if pick.rows.is_empty() {
                div()
                    .h(px(style::EMOJI_LIST_PX))
                    .p_1()
                    .text_color(p.muted)
                    .child("No emoji is called that")
                    .into_any_element()
            } else {
                list.into_any_element()
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(px(style::TEXT_SMALL_PX))
                            .text_color(p.muted)
                            .children(chosen.map(emoji::name)),
                    )
                    .when(has, |e| {
                        e.child(widgets::button(
                            "emoji-remove",
                            "Remove",
                            "Backspace",
                            &p,
                            cx,
                            |v, w, cx| v.emoji_set(None, w, cx),
                        ))
                    }),
            ),
    )
}
