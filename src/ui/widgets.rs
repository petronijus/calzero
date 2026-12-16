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
        .h(px(style::CONTROL_PX))
        .rounded(px(style::RADIUS_PX))
        .border_1()
        .border_color(p.border)
        .text_size(px(style::TEXT_SMALL_PX))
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

/// A calendar's or an event's colour in a list.
pub fn dot(color: Hsla) -> Div {
    div()
        .flex_none()
        .size(px(style::DOT_PX))
        .rounded_full()
        .bg(color)
}

/// The title of a dialog or a side panel.
pub fn heading(title: impl Into<SharedString>) -> Div {
    div()
        .flex_none()
        .text_size(px(style::TEXT_HEADING_PX))
        .font_weight(FontWeight::SEMIBOLD)
        .child(title.into())
}

/// The borderless square every icon button is, `hover` under the mouse:
/// what a press does is the caller's.
pub fn icon_square(icon: &str, hover: Hsla, p: &Palette) -> Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(style::CONTROL_PX))
        .rounded(px(style::RADIUS_PX))
        .cursor_pointer()
        .hover(move |e| e.bg(hover))
        .child(super::panel::icon(icon, p.muted))
}

/// A borderless square button with an icon, for the toolbar.
pub fn icon_button(
    id: &'static str,
    icon: &'static str,
    p: &Palette,
    cx: &mut Context<CalendarView>,
    on_click: impl Fn(&mut CalendarView, &mut Window, &mut Context<CalendarView>) + 'static,
) -> Stateful<Div> {
    icon_square(icon, p.hover, p)
        .id(id)
        .debug_selector(move || id.to_owned())
        .on_mouse_down(MouseButton::Left, keep_out_of_titlebar_drag)
        .on_click(cx.listener(move |v, e: &ClickEvent, window, cx| {
            cx.stop_propagation();
            if e.click_count() > 1 {
                return;
            }
            on_click(v, window, cx);
        }))
}

/// A dialog's backdrop, over the whole window: the views underneath take
/// no clicks and dim, and a click beside the dialog (`dialog`) does
/// `close`.
pub fn modal(
    focus: &FocusHandle,
    context: &'static str,
    cx: &mut Context<CalendarView>,
    close: impl Fn(&mut CalendarView, &mut Window, &mut Context<CalendarView>) + 'static,
) -> Div {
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
        .on_mouse_down(MouseButton::Left, press_beside(cx, close))
}

/// A press on a backdrop: `close`, but not for the second press of a
/// double-click, whose first one opened what the backdrop is under.
pub fn press_beside(
    cx: &mut Context<CalendarView>,
    close: impl Fn(&mut CalendarView, &mut Window, &mut Context<CalendarView>) + 'static,
) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    cx.listener(move |v, e: &MouseDownEvent, window, cx| {
        // The keyboard goes where `close` puts it, not to what is under
        // the press.
        window.prevent_default();
        cx.stop_propagation();
        if e.click_count == 1 {
            close(v, window, cx);
        }
    })
}

/// A dialog's panel in its backdrop: a press on it keeps the keyboard in
/// the dialog (`focus`) and is not one beside it.
pub fn dialog(p: &Palette, focus: &FocusHandle) -> Div {
    let refocus = focus.clone();
    panel(p).on_mouse_down(MouseButton::Left, move |_, window, cx| {
        // A field inside the dialog that took the press keeps it.
        if !window.default_prevented() {
            window.focus(&refocus, cx);
            window.prevent_default();
        }
        cx.stop_propagation();
    })
}

/// A dialog's width.
pub const DIALOG_PX: f32 = 520.0;

/// A dialog's panel.
pub fn panel(p: &Palette) -> Div {
    style::raised(div(), p)
        .w(px(DIALOG_PX))
        .p_3()
        .rounded(px(style::RADIUS_RAISED_PX))
        .flex()
        .flex_col()
        .gap_2()
}
