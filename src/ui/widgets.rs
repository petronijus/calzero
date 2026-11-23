//! Small pieces the dialogs share.

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::calendar::CalendarView;
use super::style::{self, Palette};

/// A press on a control is not a press on the toolbar's own surface: where
/// the toolbar doubles as the macOS titlebar it would start moving the
/// window (`calendar.rs`, `titlebar_drag`).
pub fn keep_out_of_titlebar_drag(_: &MouseDownEvent, _: &mut Window, cx: &mut App) {
    cx.stop_propagation();
}

/// A button that names its key: "Sign out  Del" (none when the label is
/// it). A click does what the key does.
pub fn button(
    id: impl Into<ElementId>,
    label: &'static str,
    key: &'static str,
    p: &Palette,
    cx: &mut Context<CalendarView>,
    on_click: impl Fn(&mut CalendarView, &mut Window, &mut Context<CalendarView>) + 'static,
) -> Stateful<Div> {
    let id = id.into();
    let selector = format!("{id}");
    div()
        .id(id)
        .debug_selector(move || selector)
        .flex()
        .flex_none()
        .items_center()
        .gap_1()
        .px_2()
        .h(px(22.0))
        .rounded(px(4.0))
        .border_1()
        .border_color(p.border)
        .text_size(px(11.0))
        .cursor_pointer()
        .hover(|e| e.bg(p.hover))
        .on_mouse_down(MouseButton::Left, keep_out_of_titlebar_drag)
        .on_click(cx.listener(move |v, e: &ClickEvent, window, cx| {
            cx.stop_propagation();
            // The second click of a double-click is not a press of this
            // button: a panel that opened under the pointer on the first
            // must not act on the second.
            if e.click_count() > 1 {
                return;
            }
            on_click(v, window, cx);
        }))
        .child(label)
        .when(!key.is_empty(), |e| {
            e.child(div().text_color(p.muted).child(key))
        })
}

/// A borderless square button with an icon, for the toolbar.
pub fn icon_button(
    id: &'static str,
    icon: &'static str,
    p: &Palette,
    cx: &mut Context<CalendarView>,
    on_click: impl Fn(&mut CalendarView, &mut Window, &mut Context<CalendarView>) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(24.0))
        .rounded(px(4.0))
        .cursor_pointer()
        .hover(|e| e.bg(p.hover))
        .on_mouse_down(MouseButton::Left, keep_out_of_titlebar_drag)
        .on_click(cx.listener(move |v, e: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if e.click_count() > 1 {
                return;
            }
            on_click(v, window, cx);
        }))
        .child(super::panel::icon(icon, p.muted))
}

/// A dialog's backdrop, over the whole window: the views underneath take
/// no clicks and dim, and a click anywhere keeps the keyboard in the
/// dialog (`focus`).
pub fn modal(focus: &FocusHandle, context: &'static str, cx: &mut Context<CalendarView>) -> Div {
    let refocus = focus.clone();
    div()
        .key_context(context)
        .track_focus(focus)
        .absolute()
        .inset_0()
        .pt(px(style::TOOLBAR_PX + 8.0))
        .flex()
        .justify_center()
        .items_start()
        .bg(hsla(0.0, 0.0, 0.0, 0.35))
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            // A field inside the dialog that took the press keeps it.
            cx.listener(move |_, _, window, cx| {
                if !window.default_prevented() {
                    window.focus(&refocus, cx);
                }
            }),
        )
}

/// A dialog's panel.
pub fn panel(p: &Palette) -> Div {
    style::raised(div(), p)
        .w(px(520.0))
        .p_3()
        .rounded(px(8.0))
        .flex()
        .flex_col()
        .gap_2()
}
