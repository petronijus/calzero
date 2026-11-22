//! The sidebar (`` ` ``): a mini month to jump to a day, and the calendar
//! list of each account, where calendars are shown or hidden, coloured,
//! reordered and one is made the default for new events. All of it is
//! calzero's own view; nothing here is sent to Google.
//!
//! Keyboard (when the list has focus, `Tab` from the grid): arrows or
//! `J`/`K` select, `Space` shows or hides, `C` cycles the colour,
//! `Shift+C` returns to Google's, `Enter` makes it the default,
//! `Alt+↑`/`Alt+↓` move it, `Del` takes someone else's calendar out of the
//! list (pressed twice), `Tab`/`Esc` go back to the grid. A person's
//! calendar shows their portrait; the bin on a row's hover removes it. An account's
//! name, and "Accounts…" under the list, open the accounts dialog (`A`).

use calzero::sync::schedule::AccountState;
use calzero::view::color::{CALENDAR_PALETTE, Rgb};
use calzero::view::period::{Period, ViewKind};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::ToSpan;
use jiff::civil::Date;

use super::LIST_CONTEXT;
use super::calendar::CalendarView;
use super::style::{self, Palette, palette};

const DAY_CELL_PX: f32 = 28.0;

pub fn render(
    view: &mut CalendarView,
    window: &mut Window,
    cx: &mut Context<CalendarView>,
) -> impl IntoElement {
    let p = palette();
    let list_focused = view.list_focus.is_focused(window);
    div()
        .id("sidebar")
        .key_context(LIST_CONTEXT)
        .track_focus(&view.list_focus)
        // The mouse does not take the keyboard into the list (only `Tab`
        // does): a click on a calendar or a day leaves the grid's keys
        // working. Runs before the focus transfer GPUI registers for
        // `track_focus` (bubble listeners run last-registered first).
        .on_mouse_down(MouseButton::Left, |_, window, _| window.prevent_default())
        .flex_none()
        .w(px(style::SIDEBAR_PX))
        .h_full()
        .overflow_y_scroll()
        .border_r_1()
        .border_color(p.border)
        .px_3()
        .py_2()
        .flex()
        .flex_col()
        .gap_3()
        .child(mini_month(view, &p, cx))
        .child(calendar_list(view, &p, list_focused, cx))
        .child(
            div()
                .id("accounts")
                .px_1()
                .h(px(24.0))
                .flex()
                .items_center()
                .rounded(px(4.0))
                .text_color(p.muted)
                .cursor_pointer()
                .hover(|e| e.bg(p.hover))
                .on_click(cx.listener(|v, _, w, cx| v.open_accounts(w, cx)))
                .child("Accounts… (A)"),
        )
}

fn mini_month(view: &CalendarView, p: &Palette, cx: &mut Context<CalendarView>) -> Div {
    let month = view.mini_month.unwrap_or(match view.period.kind() {
        ViewKind::Month => view.period.start(),
        _ => view.period.start().first_of_month(),
    });
    let grid = Period::containing(ViewKind::Month, month, view.period.week_start());
    let (first, end) = (view.period.first_day(), view.period.end_day());
    let in_view = |d: Date| first <= d && d < end && view.period.hidden().shows(d);
    let header = div()
        .flex()
        .items_center()
        .child(
            div()
                .flex_1()
                .font_weight(FontWeight::SEMIBOLD)
                .child(month.strftime("%B %Y").to_string()),
        )
        .child(arrow(
            "mini-prev",
            "‹",
            p,
            cx.listener(move |v, _, _, cx| {
                v.mini_month = month.checked_sub(1.month()).ok();
                cx.notify();
            }),
        ))
        .child(arrow(
            "mini-next",
            "›",
            p,
            cx.listener(move |v, _, _, cx| {
                v.mini_month = month.checked_add(1.month()).ok();
                cx.notify();
            }),
        ));
    let weekdays = div().flex().children(
        grid.weeks()
            .first()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .map(|d| {
                // Each column takes a seventh of the sidebar, so the week
                // spans its whole width and Sunday sits under the `›`.
                div()
                    .flex_1()
                    .text_center()
                    .text_size(px(10.0))
                    .text_color(p.muted)
                    .child(
                        d.strftime("%a")
                            .to_string()
                            .chars()
                            .take(2)
                            .collect::<String>(),
                    )
            }),
    );
    let weeks = grid.weeks().into_iter().enumerate().map(|(w, week)| {
        div()
            .flex()
            .children(week.into_iter().enumerate().map(|(i, d)| {
                let today = d == view.today;
                let shown = in_view(d);
                let day = div()
                    .id(("mini-day", w * 7 + i))
                    .w(px(DAY_CELL_PX))
                    .h(px(24.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(px(12.0))
                    .text_size(px(11.0))
                    .cursor_pointer()
                    .text_color(if grid.contains(d) {
                        p.foreground
                    } else {
                        p.muted
                    })
                    .when(shown, |e| e.bg(p.selection))
                    .when(today, |e| e.bg(p.today).text_color(gpui_kit::white()))
                    .hover(|e| e.bg(p.hover))
                    .on_click(cx.listener(move |v, _, _, cx| v.go_to_day(d, cx)))
                    .child(d.day().to_string());
                // The day keeps its round shape, centred in a column as
                // wide as its weekday's above.
                div().flex_1().flex().justify_center().child(day)
            }))
    });
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(header)
        .child(weekdays)
        .children(weeks)
}

fn arrow(
    id: &'static str,
    label: &'static str,
    p: &Palette,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .w(px(22.0))
        .text_center()
        .rounded(px(4.0))
        .cursor_pointer()
        .text_color(p.muted)
        .hover(|e| e.bg(p.hover))
        .on_click(on_click)
        .child(label)
}

fn calendar_list(
    view: &CalendarView,
    p: &Palette,
    list_focused: bool,
    cx: &mut Context<CalendarView>,
) -> Div {
    let mut list = div().flex().flex_col();
    let mut account: Option<&str> = None;
    for (i, row) in view.snapshot.rows.iter().enumerate() {
        if account != Some(row.account.as_str()) {
            account = Some(row.account.as_str());
            let needs_sign_in = matches!(
                view.status.accounts.get(&row.account),
                Some(AccountState::NeedsSignIn)
            );
            list = list.child(
                div()
                    .id(("account", i))
                    .pt_2()
                    .pb_1()
                    .flex()
                    .gap_1()
                    .text_size(px(11.0))
                    .text_color(p.muted)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .cursor_pointer()
                    .on_click(cx.listener(|v, _, w, cx| v.open_accounts(w, cx)))
                    .child(row.account.clone())
                    .when(needs_sign_in, |e| {
                        e.child(div().text_color(p.warning).child("· sign in again"))
                    }),
            );
        }
        let key = row.key;
        let selected = list_focused && view.selected_calendar == Some(key);
        let color = style::color(row.color, p.fallback_event);
        let swatch = div()
            .id(("swatch", i))
            .flex_none()
            .size(px(14.0))
            .rounded(px(3.0))
            .border_2()
            .border_color(color)
            .when(row.shown, |e| e.bg(color))
            .cursor_pointer()
            .on_click(cx.listener(move |v, _, _, cx| {
                v.toggle_calendar_shown(key, cx);
                cx.stop_propagation();
            }));
        let group = SharedString::from(format!("calendar-row-{i}"));
        let eye = div()
            .id(("calendar-eye", i))
            .flex_none()
            .invisible()
            .group_hover(group.clone(), |e| e.visible())
            .cursor_pointer()
            .rounded(px(4.0))
            .hover(|e| e.bg(p.selection))
            .on_click(cx.listener(move |v, _, _, cx| {
                v.toggle_calendar_shown(key, cx);
                cx.stop_propagation();
            }))
            .child(super::panel::icon(
                if row.shown { "eye" } else { "eye-off" },
                p.muted,
            ));
        // Someone else's calendar leaves the list from its row: the bin
        // shows on hover, the first click (or `Del`) asks, the second
        // sends; while it asks it stays, in the warning colour.
        let confirming = row.can_unpin && view.confirm_unpin == Some(key);
        let remove = row.can_unpin.then(|| {
            div()
                .id(("calendar-bin", i))
                .debug_selector(move || format!("calendar-bin-{i}"))
                .flex_none()
                .flex()
                .items_center()
                .gap_1()
                .when(!confirming, |e| {
                    e.invisible().group_hover(group.clone(), |e| e.visible())
                })
                .cursor_pointer()
                .rounded(px(4.0))
                .hover(|e| e.bg(p.selection))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.selection.clear();
                    v.unpin_calendar(key, cx);
                    cx.stop_propagation();
                }))
                .when(confirming, |e| {
                    e.child(
                        div()
                            .text_size(px(10.0))
                            .text_color(p.warning)
                            .child("Remove?"),
                    )
                })
                .child(super::panel::icon(
                    "trash",
                    if confirming { p.warning } else { p.muted },
                ))
        });
        let known = row
            .person
            .as_deref()
            .and_then(|email| view.people.faces.known.get(email));
        let face = row.person.as_deref().map(|email| {
            super::panel::portrait(
                known.and_then(|f| f.name.as_deref()),
                email,
                known.and_then(|f| f.photo.as_deref()),
                16.0,
            )
        });
        // A person's calendar is titled with their address unless renamed:
        // their name reads better.
        let name = match (row.person.as_deref(), known.and_then(|f| f.name.clone())) {
            (Some(email), Some(person)) if row.name.eq_ignore_ascii_case(email) => person,
            _ => row.name.clone(),
        };
        let item = div()
            .id(("calendar", i))
            .debug_selector(move || format!("calendar-row-{i}"))
            .group(group)
            .flex()
            .items_center()
            .gap_2()
            .px_1()
            .h(px(24.0))
            .rounded(px(4.0))
            .cursor_pointer()
            .when(selected, |e| e.bg(p.selection))
            .hover(|e| e.bg(p.hover))
            .on_click(cx.listener(move |v, _, _, cx| {
                v.confirm_unpin = None;
                // The keyboard stays in the grid: a `Del` meant for this
                // calendar must not delete the events selected there.
                v.selection.clear();
                v.selected_calendar = Some(key);
                v.palette_open = if v.palette_open == Some(key) {
                    None
                } else {
                    Some(key)
                };
                cx.notify();
            }))
            .child(swatch)
            .children(face)
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_color(if row.shown { p.foreground } else { p.muted })
                    .child(name),
            )
            .when(row.is_default, |e| {
                e.child(
                    div()
                        .text_size(px(10.0))
                        .text_color(p.muted)
                        .child("default"),
                )
            })
            .when(!confirming, |e| e.child(eye))
            .children(remove);
        list = list.child(item);
        if view.palette_open == Some(key) {
            // `Some(confirming)` for someone else's calendar, which can leave
            // the list: the first click on "Remove" asks, the second sends.
            let remove = row.can_unpin.then_some(view.confirm_unpin == Some(key));
            list = list.child(palette_row(
                i,
                key,
                row.color_override.is_some(),
                remove,
                p,
                cx,
            ));
        }
    }
    div()
        .flex()
        .flex_col()
        .child(div().font_weight(FontWeight::SEMIBOLD).child("Calendars"))
        .child(list)
}

/// The colour choices for one calendar: Google's palette, and its own
/// colour back when it has an override.
fn palette_row(
    i: usize,
    key: calzero::store::CalendarKey,
    overridden: bool,
    remove: Option<bool>,
    p: &Palette,
    cx: &mut Context<CalendarView>,
) -> Div {
    div()
        .flex()
        .flex_wrap()
        .gap_1()
        .pl(px(22.0))
        .py_1()
        .children(CALENDAR_PALETTE.iter().enumerate().map(|(j, hex)| {
            let color = style::color(Rgb::parse(hex), p.fallback_event);
            div()
                .id(("palette", i * 100 + j))
                .size(px(16.0))
                .rounded(px(8.0))
                .bg(color)
                .cursor_pointer()
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.set_calendar_color(key, Some((*hex).to_owned()), cx);
                }))
        }))
        .when(overridden, |e| {
            e.child(
                div()
                    .id(("palette-reset", i))
                    .px_1()
                    .text_size(px(10.0))
                    .text_color(p.muted)
                    .cursor_pointer()
                    .hover(|e| e.text_color(p.foreground))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.set_calendar_color(key, None, cx);
                    }))
                    .child("Google's colour"),
            )
        })
        .when_some(remove, |e, confirming| {
            e.child(
                div()
                    .id(("calendar-remove", i))
                    .w_full()
                    .text_size(px(11.0))
                    .text_color(if confirming { p.warning } else { p.muted })
                    .cursor_pointer()
                    .hover(|e| e.text_color(p.foreground))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.unpin_calendar(key, cx);
                        cx.stop_propagation();
                    }))
                    .child(if confirming {
                        "Click again to remove from your list"
                    } else {
                        "Remove from list"
                    }),
            )
        })
}
