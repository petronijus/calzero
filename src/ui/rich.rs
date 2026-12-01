//! The description field: text with marks, edited as it looks. Bold,
//! italic, underline, strikethrough and links show as such; `Ctrl+B`,
//! `Ctrl+I`, `Ctrl+U` and `Ctrl+Shift+X` switch one on or off for the
//! selection (or for what is typed next), `Ctrl+K` gives the selection a
//! link (or edits the one at the cursor), `Alt+Enter` opens the link at
//! the cursor. A click on a link opens it while the field is only read
//! (not focused), a `Ctrl`-click while it is edited. The text and its marks are a
//! [`Rich`] (`calzero::view::description`), kept in step with every edit
//! the editor makes; the editor only shows them.

use std::ops::Range;

use calzero::view::description::{Mark, Rich, Span};
use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{
    Editor, EditorState, Input, InputEditsEvent, InputEvent, InputState, TextDecoration,
    TextDecorationCollection,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::style::{self, Palette, palette};

/// The key context around the field (its text, toolbar and link line).
pub const RICH_FIELD_CONTEXT: &str = "RichField";
/// The key context around its text alone: its marks' keys bind here, so
/// they do not reach the link line.
pub const RICH_TEXT_CONTEXT: &str = "RichText";
/// The key context of the link address under the text (`Ctrl+K`).
pub const RICH_LINK_CONTEXT: &str = "RichLink";

actions!(
    rich_field,
    [
        ToggleBold,
        ToggleItalic,
        ToggleUnderline,
        ToggleStrike,
        EditLink,
        OpenLink,
        CancelLink
    ]
);

/// The field's keys, for the app's keymap. They bind on its text field
/// (`> Input`): a key bound with no context counts as bound at the
/// innermost one, so `Ctrl+K` would otherwise stay the command menu's; at
/// the same depth the later binding wins, and these come last.
pub fn key_bindings() -> Vec<KeyBinding> {
    let field = Some("RichText > Input");
    let link = Some("RichLink > Input");
    vec![
        KeyBinding::new("ctrl-b", ToggleBold, field),
        KeyBinding::new("ctrl-i", ToggleItalic, field),
        KeyBinding::new("ctrl-u", ToggleUnderline, field),
        KeyBinding::new("ctrl-shift-x", ToggleStrike, field),
        // In text, `Ctrl+K` is a link everywhere; the command menu is a
        // press of `Esc` away.
        KeyBinding::new("ctrl-k", EditLink, field),
        KeyBinding::new("alt-enter", OpenLink, field),
        KeyBinding::new("escape", CancelLink, link),
        // In the link line `Ctrl+K` is no command menu either: what is
        // typed there stays.
        KeyBinding::new("ctrl-k", NoAction, link),
    ]
}

/// What the field tells the view it is in.
pub enum RichFieldEvent {
    /// The keyboard came into the text.
    Focused,
    /// The keyboard left the field (its text and its link line): what it
    /// holds is to be kept.
    Left,
}

impl EventEmitter<RichFieldEvent> for RichField {}

pub struct RichField {
    editor: Entity<EditorState>,
    rich: Rich,
    decorations: TextDecorationCollection,
    /// Marks switched on or off with nothing selected: what is typed next
    /// gets them.
    pending: Option<Vec<Mark>>,
    /// The link line under the text (`Ctrl+K`): the range it links.
    linking: Option<Range<usize>>,
    link: Entity<InputState>,
    /// The link a press landed on, opened when the button comes up on it.
    pressed: Option<(Range<usize>, String)>,
    /// The link under the mouse that a click would open: the pointer is a
    /// hand over it.
    hovered: Option<Range<usize>>,
    /// Its height in lines, as its text grows.
    rows: (usize, usize),
    _subscriptions: Vec<Subscription>,
}

impl RichField {
    pub fn new(placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .line_number(false)
                .folding(false)
                .indent_guides(false)
                .searchable(false)
                .soft_wrap(true)
                .placeholder(placeholder)
        });
        let decorations =
            editor.update(cx, |s, cx| s.create_decorations_collection(Vec::new(), cx));
        let link = cx.new(|cx| {
            InputState::new(window, cx).placeholder("The link's address, Enter; empty removes it")
        });
        let subscriptions = vec![
            cx.subscribe(&editor, |this, _, e: &InputEditsEvent, cx| {
                this.edited(e, cx)
            }),
            cx.subscribe_in(
                &editor,
                window,
                |this, _, e: &InputEvent, window, cx| match e {
                    InputEvent::Blur => this.blurred(window, cx),
                    InputEvent::Focus => {
                        // Back in the text: the link line, if open, is left
                        // as it was (its range no longer follows the text).
                        if this.linking.take().is_some() {
                            cx.notify();
                        }
                        cx.emit(RichFieldEvent::Focused);
                    }
                    _ => {}
                },
            ),
            cx.subscribe_in(
                &link,
                window,
                |this, _, e: &InputEvent, window, cx| match e {
                    InputEvent::PressEnter { .. } => this.apply_link(window, cx),
                    InputEvent::Blur => this.blurred(window, cx),
                    _ => {}
                },
            ),
            // The marks at the cursor show in the toolbar.
            cx.observe(&editor, |_, _, cx| cx.notify()),
        ];
        Self {
            editor,
            rich: Rich::default(),
            decorations,
            pending: None,
            linking: None,
            pressed: None,
            hovered: None,
            link,
            rows: (style::DESCRIPTION_ROWS_MIN, style::DESCRIPTION_ROWS_MAX),
            _subscriptions: subscriptions,
        }
    }

    /// Between `min` and `max` lines high.
    pub fn rows(mut self, min: usize, max: usize) -> Self {
        self.rows = (min, max);
        self
    }

    /// The text and marks it holds.
    pub fn rich(&self) -> &Rich {
        &self.rich
    }

    /// It shows `rich`, for an event loaded or changed by other than typing.
    pub fn set(&mut self, rich: Rich, window: &mut Window, cx: &mut Context<Self>) {
        let text = rich.text().to_owned();
        self.rich = rich;
        self.pending = None;
        self.linking = None;
        self.editor
            .update(cx, |s, cx| s.set_value(text, window, cx));
        self.redecorate(cx);
        cx.notify();
    }

    /// The keyboard is in the text or on its link line.
    pub fn is_focused(&self, window: &Window, cx: &App) -> bool {
        self.editor.focus_handle(cx).is_focused(window)
            || self.link.focus_handle(cx).is_focused(window)
    }

    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.editor.update(cx, |s, cx| s.focus(window, cx));
    }

    /// The editor's edits, done to the marks too.
    fn edited(&mut self, e: &InputEditsEvent, cx: &mut Context<Self>) {
        let marks = self.pending.clone();
        let mut typed = false;
        for (edit, after) in e.edits() {
            let after = after.to_string();
            if after == self.rich.text() {
                // Already so (the field was set to it).
                continue;
            }
            let old = self.rich.text();
            let (start, old_end, new_end) = (edit.start_byte, edit.old_end_byte, edit.new_end_byte);
            let fits = start <= old_end
                && old_end <= old.len()
                && start <= new_end
                && new_end <= after.len()
                && old.len() - (old_end - start) + (new_end - start) == after.len()
                && old.is_char_boundary(start)
                && old.is_char_boundary(old_end)
                && after.is_char_boundary(new_end)
                && old[..start] == after[..start]
                && old[old_end..] == after[new_end..];
            if fits {
                let new = after[start..new_end].to_owned();
                typed |= !new.is_empty();
                self.rich.edit(start..old_end, &new, marks.as_deref());
            } else {
                // Not the edit of the text it has: the change is found by
                // comparing.
                let cursor = self.editor.read(cx).cursor();
                self.rich.edit_to(&after, cursor, marks.as_deref());
                typed = true;
            }
        }
        if typed {
            // The marks switched before typing went with what was typed;
            // the text goes on with its own.
            self.pending = None;
        }
        self.redecorate(cx);
        cx.notify();
    }

    /// The keyboard left the text: unless it went to the link line (or
    /// came back from it), the field was left.
    fn blurred(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.entity().downgrade();
        // Focus moves after the blur: see where it went once it has.
        window.defer(cx, move |window, cx| {
            let _ = this.update(cx, |this, cx| {
                if this.is_focused(window, cx) {
                    return;
                }
                if this.linking.take().is_some() {
                    cx.notify();
                }
                cx.emit(RichFieldEvent::Left);
            });
        });
    }

    /// The marks at the cursor: those switched for typing, else the
    /// character's before it, else the selection's that all of it has.
    pub fn marks_at_cursor(&self, cx: &App) -> Vec<Mark> {
        let range = self.editor.read(cx).selected_range();
        if range.is_empty() {
            return self
                .pending
                .clone()
                .unwrap_or_else(|| self.rich.marks_before(range.start));
        }
        [
            Mark::Bold,
            Mark::Italic,
            Mark::Underline,
            Mark::Strike,
            Mark::Link(String::new()),
        ]
        .into_iter()
        .filter(|m| self.rich.has(range.clone(), m))
        .collect()
    }

    /// `mark` on or off: on the selection, else for what is typed next.
    pub fn toggle(&mut self, mark: Mark, cx: &mut Context<Self>) {
        let range = self.editor.read(cx).selected_range();
        if range.is_empty() {
            let mut marks = self
                .pending
                .clone()
                .unwrap_or_else(|| self.rich.marks_before(range.start));
            marks.retain(|m| !matches!(m, Mark::Link(_)));
            if marks.iter().any(|m| m.same_kind(&mark)) {
                marks.retain(|m| !m.same_kind(&mark));
            } else {
                marks.push(mark);
            }
            self.pending = Some(marks);
        } else {
            self.rich.toggle(range, mark);
            self.redecorate(cx);
        }
        cx.notify();
    }

    /// `Ctrl+K`: the link line for the selection, or for the link at the
    /// cursor (its address to change); with neither, the address typed goes
    /// in as text at the cursor.
    pub fn edit_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let range = self.editor.read(cx).selected_range();
        let (range, url) = if range.is_empty() {
            match self.rich.link_at(range.start) {
                Some((r, url)) => (r, url),
                None => (range, String::new()),
            }
        } else {
            let url = self
                .rich
                .spans()
                .iter()
                .find_map(|s| match &s.mark {
                    Mark::Link(u) if s.range.start < range.end && s.range.end > range.start => {
                        Some(u.clone())
                    }
                    _ => None,
                })
                .unwrap_or_default();
            (range, url)
        };
        self.linking = Some(range);
        self.link.update(cx, |s, cx| {
            s.set_value(url, window, cx);
            s.focus(window, cx);
            let end = s.value().len();
            s.set_selected_range(0..end, cx);
        });
        cx.notify();
    }

    /// The link line's `Enter`: the range links to the address (none:
    /// its link goes), and the keyboard goes back to the text.
    fn apply_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(range) = self.linking.take() else {
            return;
        };
        let url = self.link.read(cx).value().trim().to_owned();
        if range.is_empty() {
            if !url.is_empty() {
                // Nothing to link: the address itself, which Google links.
                self.editor.update(cx, |s, cx| {
                    s.set_selected_range(range.clone(), cx);
                    s.replace(&url, window, cx);
                });
            }
        } else if url.is_empty() {
            self.rich.remove(range, &Mark::Link(String::new()));
        } else {
            self.rich.add(range, Mark::Link(url));
        }
        self.redecorate(cx);
        self.focus(window, cx);
        cx.notify();
    }

    fn cancel_link(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.linking.take().is_some() {
            self.focus(window, cx);
            cx.notify();
        }
    }

    /// `Alt+Enter`: the link at the cursor opens in the browser, when it
    /// is a web or mail address (an invitation's link could name a file or
    /// a program).
    pub fn open_link(&mut self, cx: &mut Context<Self>) {
        let at = self.editor.read(cx).cursor();
        if let Some((_, url)) = self.rich.link_at(at).filter(|(_, u)| opens(u)) {
            super::links::open(&url, cx);
        }
    }

    /// The link drawn under `position` (window coordinates): its range
    /// and address. Character by character, so a link wrapped over two
    /// rows is hit only where its text is.
    fn link_under(&self, position: Point<Pixels>, cx: &App) -> Option<(Range<usize>, String)> {
        let editor = self.editor.read(cx);
        let text = self.rich.text();
        self.rich.links().into_iter().find(|(range, _)| {
            text[range.clone()].char_indices().any(|(i, c)| {
                let at = range.start + i;
                editor
                    .range_to_bounds(&(at..at + c.len_utf8()))
                    .is_some_and(|b| b.contains(&position))
            })
        })
    }

    /// Whether the pointer shows a hand (over a link a click opens).
    #[cfg(test)]
    pub fn hand(&self) -> bool {
        self.hovered.is_some()
    }

    /// Where `range` of the text is drawn, for tests to click on.
    #[cfg(test)]
    pub fn bounds_of(&self, range: Range<usize>, cx: &App) -> Option<Bounds<Pixels>> {
        self.editor.read(cx).range_to_bounds(&range)
    }

    /// The link under `position` that a click opens: while the field is
    /// only read, or with `Ctrl`; a web or mail address.
    fn opening_link(
        &self,
        position: Point<Pixels>,
        control: bool,
        window: &Window,
        cx: &App,
    ) -> Option<(Range<usize>, String)> {
        if !control && self.is_focused(window, cx) {
            return None;
        }
        self.link_under(position, cx).filter(|(_, u)| opens(u))
    }

    /// The pointer moved or `Ctrl` changed: the hand over a link that
    /// would open.
    fn hover(
        &mut self,
        position: Point<Pixels>,
        control: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let hovered = self
            .opening_link(position, control, window, cx)
            .map(|(range, _)| range);
        if hovered != self.hovered {
            self.hovered = hovered;
            cx.notify();
        }
    }

    /// A press on a link that opens. The editor leaves it alone (no
    /// cursor, no focus), as a link does.
    fn press(&mut self, e: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.pressed = None;
        if e.button != MouseButton::Left || e.click_count != 1 {
            return;
        }
        if let Some(link) = self.opening_link(e.position, e.modifiers.control, window, cx) {
            window.prevent_default();
            self.pressed = Some(link);
        }
    }

    /// The button up on the link it went down on opens it.
    fn release(&mut self, e: &MouseUpEvent, cx: &mut Context<Self>) {
        if let Some((range, url)) = self.pressed.take()
            && self
                .link_under(e.position, cx)
                .is_some_and(|(r, _)| r == range)
        {
            super::links::open(&url, cx);
        }
    }

    /// The editor draws the marks as they are now.
    fn redecorate(&mut self, cx: &mut Context<Self>) {
        let p = palette();
        self.decorations.set(decorations(&self.rich, &p), cx);
    }
}

/// Whether a link may open: http, https or mail.
fn opens(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    ["http://", "https://", "mailto:"]
        .iter()
        .any(|scheme| lower.starts_with(scheme))
}

/// The marks as the editor's text styles: one style a stretch, the marks
/// over it combined.
fn decorations(rich: &Rich, p: &Palette) -> Vec<TextDecoration> {
    // The marks, with every link as it opens: a web address in the text
    // looks like the link it is.
    let spans: Vec<Span> = rich
        .spans()
        .iter()
        .filter(|s| !matches!(s.mark, Mark::Link(_)))
        .cloned()
        .chain(rich.links().into_iter().map(|(range, url)| Span {
            range,
            mark: Mark::Link(url),
        }))
        .collect();
    let mut cuts: Vec<usize> = spans
        .iter()
        .flat_map(|s| [s.range.start, s.range.end])
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .filter_map(|w| {
            let range = w[0]..w[1];
            let mut style = HighlightStyle::default();
            let mut any = false;
            for s in spans
                .iter()
                .filter(|s| s.range.start <= range.start && s.range.end >= range.end)
            {
                any = true;
                match s.mark {
                    Mark::Bold => style.font_weight = Some(FontWeight::BOLD),
                    Mark::Italic => style.font_style = Some(FontStyle::Italic),
                    Mark::Underline => {
                        style.underline = Some(UnderlineStyle {
                            thickness: px(1.0),
                            ..Default::default()
                        })
                    }
                    Mark::Strike => {
                        style.strikethrough = Some(StrikethroughStyle {
                            thickness: px(1.0),
                            ..Default::default()
                        })
                    }
                    Mark::Link(_) => {
                        style.color = Some(p.link);
                        style.underline = Some(UnderlineStyle {
                            thickness: px(1.0),
                            color: Some(p.link),
                            ..Default::default()
                        });
                    }
                }
            }
            any.then(|| TextDecoration::new(range, style))
        })
        .collect()
}

impl Render for RichField {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = palette();
        let editor = self.editor.read(cx);
        let focused = self.is_focused(window, cx);
        // Its height follows its lines (wrapped), between a few and a
        // screenful, as the textarea it replaces did.
        let rows = editor
            .display_map()
            .wrap_row_count()
            .clamp(self.rows.0, self.rows.1);
        let line = editor
            .line_height()
            .unwrap_or(window.rem_size() * style::DESCRIPTION_LEADING_REMS);
        let height = line * rows as f32 + px(2.0 * style::DESCRIPTION_PAD_PX);
        let at_cursor = self.marks_at_cursor(cx);
        let link_here = self.rich.link_at(editor.cursor());
        div()
            .key_context(RICH_FIELD_CONTEXT)
            .flex()
            .flex_col()
            .gap_1()
            .on_action(cx.listener(|this, _: &ToggleBold, _, cx| this.toggle(Mark::Bold, cx)))
            .on_action(cx.listener(|this, _: &ToggleItalic, _, cx| this.toggle(Mark::Italic, cx)))
            .on_action(
                cx.listener(|this, _: &ToggleUnderline, _, cx| this.toggle(Mark::Underline, cx)),
            )
            .on_action(cx.listener(|this, _: &ToggleStrike, _, cx| this.toggle(Mark::Strike, cx)))
            .on_action(cx.listener(|this, _: &EditLink, window, cx| this.edit_link(window, cx)))
            .on_action(cx.listener(|this, _: &OpenLink, _, cx| this.open_link(cx)))
            .on_action(cx.listener(|this, _: &CancelLink, window, cx| this.cancel_link(window, cx)))
            .child(
                div()
                    .id("description-field")
                    .debug_selector(|| "description-field".to_owned())
                    // Before the editor sees the press: a link's press is
                    // not a cursor's.
                    .capture_any_mouse_down(
                        cx.listener(|this, e, window, cx| this.press(e, window, cx)),
                    )
                    .on_mouse_up(
                        MouseButton::Left,
                        cx.listener(|this, e, _, cx| this.release(e, cx)),
                    )
                    .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, window, cx| {
                        this.hover(e.position, e.modifiers.control, window, cx)
                    }))
                    .on_modifiers_changed(cx.listener(
                        |this, e: &ModifiersChangedEvent, window, cx| {
                            let at = window.mouse_position();
                            this.hover(at, e.modifiers.control, window, cx)
                        },
                    ))
                    .on_hover(cx.listener(|this, over: &bool, _, cx| {
                        if !over && this.hovered.take().is_some() {
                            cx.notify();
                        }
                    }))
                    .relative()
                    .key_context(RICH_TEXT_CONTEXT)
                    .child(
                        Editor::new(&self.editor)
                            .font_family(cx.theme().font_family.clone())
                            // The text of the card's other fields.
                            .text_sm()
                            .line_height(rems(style::DESCRIPTION_LEADING_REMS))
                            .h(height),
                    )
                    // Over the editor, which shows a text cursor: a hand
                    // over a link a click opens.
                    .child({
                        let hand = self.hovered.is_some();
                        canvas(
                            |bounds, window, _| {
                                window.insert_hitbox(bounds, HitboxBehavior::Normal)
                            },
                            move |_, hitbox, window, _| {
                                if hand {
                                    window.set_cursor_style(CursorStyle::PointingHand, &hitbox);
                                }
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full()
                    }),
            )
            .when(focused || self.linking.is_some(), |e| {
                e.child(self.toolbar(
                    &at_cursor,
                    link_here.as_ref().map(|(_, u)| u.as_str()),
                    &p,
                    cx,
                ))
            })
            .when(self.linking.is_some(), |e| {
                e.child(
                    div()
                        .key_context(RICH_LINK_CONTEXT)
                        .debug_selector(|| "description-link".to_owned())
                        .child(Input::new(&self.link)),
                )
            })
    }
}

impl RichField {
    /// The marks' buttons, lit when the cursor's text has them, and the
    /// address of the link under the cursor.
    fn toolbar(
        &self,
        on: &[Mark],
        link: Option<&str>,
        p: &Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let button = |id: &'static str, icon: &'static str, mark: Mark, cx: &mut Context<Self>| {
            let lit = on.iter().any(|m| m.same_kind(&mark));
            super::widgets::icon_square(icon, p.hover, p)
                .id(id)
                .debug_selector(move || id.to_owned())
                .when(lit, |e| e.bg(p.selection))
                // A press keeps the keyboard (and the selection) in the text.
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    if matches!(mark, Mark::Link(_)) {
                        this.edit_link(window, cx);
                    } else {
                        this.toggle(mark.clone(), cx);
                    }
                }))
        };
        div()
            .flex()
            .items_center()
            .gap_1()
            .child(button("description-bold", "bold", Mark::Bold, cx))
            .child(button("description-italic", "italic", Mark::Italic, cx))
            .child(button(
                "description-underline",
                "underline",
                Mark::Underline,
                cx,
            ))
            .child(button(
                "description-strike",
                "strikethrough",
                Mark::Strike,
                cx,
            ))
            .child(button(
                "description-link-button",
                "link",
                Mark::Link(String::new()),
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(style::TEXT_HINT_PX))
                    .text_color(p.faint)
                    .child(match link {
                        Some(url) if opens(url) => {
                            format!("{url}  ·  Ctrl+click or Alt+Enter opens")
                        }
                        Some(url) => format!("{url}  ·  not a web address, not opened"),
                        None => "Ctrl+B · I · U · Shift+X · K link".to_owned(),
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::ops::Range;

    use super::{Mark, Rich, Span, decorations, palette};
    use gpui_kit::Hsla;

    #[test]
    fn a_web_address_in_the_text_looks_like_a_link() {
        let p = palette();
        let rich = Rich::new(
            "see https://example.com and the doc",
            vec![
                Span {
                    range: 0..3,
                    mark: Mark::Bold,
                },
                Span {
                    range: 32..35,
                    mark: Mark::Link("https://example.com/doc".into()),
                },
            ],
        );
        let drawn: Vec<(Range<usize>, Option<Hsla>, bool)> = decorations(&rich, &p)
            .into_iter()
            .map(|d| (d.range, d.style.color, d.style.font_weight.is_some()))
            .collect();
        assert_eq!(
            drawn,
            [
                (0..3, None, true),
                (4..23, Some(p.link), false),
                (32..35, Some(p.link), false),
            ]
        );
    }
}
